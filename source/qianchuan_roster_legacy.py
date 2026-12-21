"""Read a locally attested legacy selection for the exact original product and handle group."""
import json
import math
import re
import time
from collections import defaultdict
from pathlib import Path

from qianchuan_account_lookup import ID
from qianchuan_roster_cache import EVIDENCE_TTL
from qianchuan_workbench_form import _HANDLE


RECEIPT_FILE='qianchuan-legacy-selections-v1.json'
READY_MESSAGE='已核实本款所选抖音号均无计划，等待确认发布。'
ORIGINS={'saved_selection','official_selection'}


def _group(raw):
    if not isinstance(raw,(list,tuple)) or not 0<len(raw)<=30:
        return ()
    if any(not isinstance(h,str) or not _HANDLE.fullmatch(h) or '...' in h or '…' in h for h in raw):
        return ()
    return tuple(sorted(raw)) if len({h.casefold() for h in raw})==len(raw) else ()


def _receipts(db):
    # No API or ordinary preview can create this sidecar. A local migration records the receipts
    # only after checking their historical provenance. The application reads it without renewing it.
    location=next((r[2] for r in db.execute('PRAGMA database_list') if r[1]=='main'),None)
    if not location:
        return []
    try:
        with Path(location).with_name(RECEIPT_FILE).open('rb') as source:
            raw=source.read(4_000_001)
            if len(raw)>4_000_000:
                return []
            data=json.loads(raw)
    except (OSError,ValueError,UnicodeError):
        return []
    return data['receipts'] if isinstance(data,dict) and data.get('version')==1 and isinstance(data.get('receipts'),list) else []


def _live_rows(db,owner,batch):
    meta=db.execute('SELECT account,started,config FROM qc_workbench_batches WHERE batch=?',(batch,)).fetchone()
    if not meta or meta[0]!=owner or meta[1]!=1:
        return {},()
    try:
        config=json.loads(meta[2])
    except (TypeError,ValueError):
        return {},()
    mapping=config.get('product_accounts') if isinstance(config,dict) else None
    if (not isinstance(mapping,dict) or 'roster_storage' in config or config.get('independent_account_ids') or config.get('expected_account_id')!=owner
            or config.get('verify_new_products') is not True):
        return {},()
    # A legacy attestation describes the entire saved product row. A newer plan group,
    # even when it is the only remaining row for that product, cannot stand in for it.
    has_groups=db.execute("SELECT 1 FROM sqlite_master WHERE type='table' AND name='qc_workbench_item_groups'").fetchone()
    if has_groups and db.execute("""SELECT 1 FROM qc_workbench_batch_items i JOIN qc_workbench_item_groups g
                ON g.tracking=i.name WHERE i.batch=? LIMIT 1""",(batch,)).fetchone():
        return {},()
    if db.execute("""SELECT 1 FROM qc_workbench_batch_items WHERE batch=?
                GROUP BY product HAVING COUNT(*)>1 LIMIT 1""",(batch,)).fetchone():
        return {},()
    records=db.execute("""SELECT i.product,i.name FROM qc_workbench_batch_items i
        JOIN qc_workbench_batches b ON b.batch=i.batch
        LEFT JOIN qc_workbench_plan_names n ON n.tracking=i.name
        WHERE i.batch=? AND i.account=? AND i.stage='ready' AND i.message=? AND i.plan=''
        AND n.submitted IS NULL AND COALESCE(n.official_id,'')='' AND NOT EXISTS
            (SELECT 1 FROM qc_workbench_receipts r WHERE r.name=i.name)
        AND NOT EXISTS (SELECT 1 FROM qc_workbench_batch_items newer JOIN qc_workbench_batches nb ON nb.batch=newer.batch
            WHERE newer.account=i.account AND newer.product=i.product AND newer.batch!=b.batch AND nb.created>=b.created AND
            (newer.plan!='' OR newer.stage IN ('product_unavailable','product_no_match','sending','submitted',
                'unknown','published','published_pause_pending','paused') OR
                (newer.stage='skipped' AND newer.message LIKE '已核实本款所选号不可用。%') OR EXISTS
                (SELECT 1 FROM qc_workbench_plan_names sn WHERE sn.tracking=newer.name AND
                    (sn.submitted IS NOT NULL OR COALESCE(sn.official_id,'')!='')) OR EXISTS
                (SELECT 1 FROM qc_workbench_receipts sr WHERE sr.name=newer.name)))""",(batch,owner,READY_MESSAGE))
    return {pid:(tracking,_group(mapping.get(pid))) for pid,tracking in records},_group(config.get('account_ids'))


def legacy_roster(database,owner,product_ids,account_ids,*,now=None):
    """Return saved combinations only. Roster completeness and per-handle mall eligibility are never implied."""
    if not isinstance(owner,str) or not ID.fullmatch(owner) or not isinstance(product_ids,(list,tuple)):
        return {}
    handles=_group(account_ids)
    requested={p for p in product_ids if isinstance(p,str) and ID.fullmatch(p)}
    if not handles or not requested:
        return {}
    at=time.time() if now is None else now
    if type(at) not in (int,float) or not math.isfinite(at):
        return {}
    batches={}
    candidates=defaultdict(list)
    with database() as db:
        if not db.in_transaction:
            db.execute('BEGIN')
        dated=set()
        for receipt in _receipts(db):
            if (not isinstance(receipt,dict) or receipt.get('owner')!=owner or
                    not isinstance(receipt.get('origin'),str) or receipt['origin'] not in ORIGINS):
                continue
            stamp=receipt.get('evidence_at')
            if type(stamp) not in (int,float) or not math.isfinite(stamp) or stamp<=0:
                continue
            batch=receipt.get('batch_id')
            products=receipt.get('products')
            group=_group(receipt.get('handles'))
            if not isinstance(batch,str) or not re.fullmatch('[0-9a-f]{32}',batch) or not group or not isinstance(products,dict):
                continue
            if batch not in batches:
                batches[batch]=_live_rows(db,owner,batch)
            rows,original=batches[batch]
            if group!=original:
                continue
            for pid in requested.intersection(products):
                tracking=products[pid]
                if isinstance(tracking,str) and tracking and rows.get(pid)==(tracking,group):
                    dated.add((batch,pid))
                    if stamp<=at<stamp+EVIDENCE_TTL:
                        candidates[pid].append((stamp,group,receipt['origin']))
        # Earlier versions kept the saved handle group but no timestamp for the subsequent
        # read-only recheck. The batch creation time is a conservative limit on reusing that
        # local selection. This fallback is never classified as an official eligibility receipt.
        recent=db.execute("""SELECT batch,created FROM qc_workbench_batches WHERE account=? AND started=1
                             AND created>? AND created<=? ORDER BY created DESC""",(owner,at-EVIDENCE_TTL,at))
        for batch,created in recent:
            if batch not in batches:
                batches[batch]=_live_rows(db,owner,batch)
            rows,original=batches[batch]
            for pid in requested.intersection(rows):
                if original and rows[pid][1]==original and (batch,pid) not in dated:
                    candidates[pid].append((created,original,'saved_selection'))
    found={}
    for pid,records in candidates.items():
        stamp=max(r[0] for r in records)
        latest=[r for r in records if r[0]==stamp]
        if any(r[1]!=handles for r in latest):
            continue
        origin='official_selection' if any(r[2]=='official_selection' for r in latest) else 'saved_selection'
        message=('已沿用原批次当时从千川读取的选号组合。' if origin=='official_selection' else
                 '已沿用上次批次保存的选号组合。')
        found[pid]=dict(product_id=pid,account_id=owner,source='legacy_batch',cache_source='legacy',evidence_scope='selection',
                        evidence_handles=list(account_ids),status='complete',selection_ready=True,selection_reason='',
                        accounts_complete=False,roster_complete=False,legacy_origin=origin,evidence_at=stamp,
                        expires_at=stamp+EVIDENCE_TTL,message=message,
                        accounts=[dict(id=h,name=h,eligible=True if origin=='official_selection' else None,mall=None)
                                  for h in account_ids])
    return found
