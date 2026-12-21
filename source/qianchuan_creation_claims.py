"""Compare the two local submission ledgers using public Douyin handles, never nicknames."""
import json
import re


_HANDLE=re.compile(r'[A-Za-z0-9_.-]{1,80}')
_UNRESOLVED='原提交记录的抖音号待核实'


def _handles(raw):
    if not isinstance(raw,list) or not raw or any(not isinstance(h,str) or not _HANDLE.fullmatch(h)
                                                 or '...' in h for h in raw):
        return {}
    unique={h.casefold():h for h in raw}
    return unique if len(unique)==len(raw) else {}


def verified_api_handles(roster,actors):
    """The candidate list must already be complete for the exact product/account."""
    by_id={}
    occurrences={}
    for row in roster:
        uid,handle=row.get('id'),row.get('show_id')
        by_id.setdefault(uid,[]).append(handle)
        if isinstance(handle,str):
            key=handle.casefold()
            occurrences[key]=occurrences.get(key,0)+1
    result=[]
    for uid in actors:
        row=by_id.get(uid,[])
        if len(row)!=1 or not _handles(row) or occurrences[row[0].casefold()]!=1:
            return []
        result.append(row[0])
    return result if _handles(result) else []


def _decoded(text,default):
    try:
        return json.loads(text)
    except (ValueError,TypeError):
        return default


def _overlap(wanted,previous):
    known=_handles(previous)
    if not wanted or not known:
        return [_UNRESOLVED]
    return [handle for key,handle in wanted.items() if key in known]


def workbench_conflicts(db,account,product,selected,*,exclude_item=None):
    wanted=_handles(selected)
    rows=db.execute("""SELECT b.config,g.handles,g.targets FROM qc_workbench_batch_items i
        JOIN qc_workbench_batches b ON i.batch=b.batch LEFT JOIN qc_workbench_plan_names n ON n.tracking=i.name
        LEFT JOIN qc_workbench_item_groups g ON g.tracking=i.name
        WHERE i.account=? AND i.product=? AND (? IS NULL OR i.name!=?) AND (i.plan!='' OR n.submitted IS NOT NULL
        OR COALESCE(n.official_id,'')!='' OR EXISTS(SELECT 1 FROM qc_workbench_receipts r WHERE r.name=i.name)
        OR i.stage IN ('sending','submitted','unknown','published','published_pause_pending','paused'))""",
        (account,product,exclude_item,exclude_item))
    conflicts=set()
    for raw,handles,targets in rows:
        if handles is None:
            cfg=_decoded(raw,{})
            per_product=cfg.get('product_accounts') or {}
            previous=per_product.get(product) or cfg.get('account_ids')
        else:
            previous=_decoded(handles,[]) or _decoded(targets,[])
        conflicts.update(_overlap(wanted,previous))
    # A manual draft can register a "waiting" pause rule before the merchant actually
    # submits it. Only a plan ID or a submission record can turn it into a claim.
    loose=db.execute("""SELECT r.authors FROM qc_workbench_receipts r
        LEFT JOIN qc_workbench_plan_names n ON n.tracking=r.name WHERE r.account=? AND r.product=?
        AND NOT EXISTS(SELECT 1 FROM qc_workbench_batch_items i WHERE i.name=r.name)
        AND (COALESCE(r.plan,'')!='' OR COALESCE(n.official_id,'')!='' OR n.submitted IS NOT NULL)""",(account,product))
    for rec in loose:
        conflicts.update(_overlap(wanted,_decoded(rec[0],[])))
    return sorted(conflicts)


def unresolved_products(db,account):
    """Quarantine an entire product while either local ledger has an unsettled write."""
    web=db.execute("""SELECT DISTINCT i.product FROM qc_workbench_batch_items i
        LEFT JOIN qc_workbench_plan_names n ON n.tracking=i.name WHERE i.account=?
        AND i.stage NOT IN ('published','paused') AND (i.stage IN ('sending','submitted','unknown','published_pause_pending')
            OR i.plan!='' OR n.submitted IS NOT NULL OR COALESCE(n.official_id,'')!=''
            OR EXISTS(SELECT 1 FROM qc_workbench_receipts r WHERE r.name=i.name))""",(account,))
    result={r[0] for r in web}
    loose=db.execute("""SELECT r.product FROM qc_workbench_receipts r
        LEFT JOIN qc_workbench_plan_names n ON n.tracking=r.name WHERE r.account=? AND r.stage!='paused'
        AND NOT EXISTS(SELECT 1 FROM qc_workbench_batch_items i WHERE i.name=r.name)
        AND (COALESCE(r.plan,'')!='' OR COALESCE(n.official_id,'')!='' OR n.submitted IS NOT NULL)""",(account,))
    result.update(r[0] for r in loose)
    for table in ('qc_creations','qc_api_plan_groups'):
        result.update(r[0] for r in db.execute(
            f"SELECT product FROM {table} WHERE account=? AND stage NOT IN ('created','paused')",(account,)))
    return result


def remember_api_scope(db,account,product,actors,name,handles,plan=''):
    """Bind the observed public handles to this exact create reservation or official ID."""
    db.execute("""INSERT OR REPLACE INTO qc_api_creation_scopes(account,product,actors,name,plan,handles)
                  VALUES(?,?,?,?,?,?)""",(account,product,actors,name,plan,json.dumps(handles)))
    if plan:
        db.execute("DELETE FROM qc_api_creation_scopes WHERE account=? AND product=? AND actors=? AND name=? AND plan=''",
                   (account,product,actors,name))


def api_conflicts(db,account,product,selected,*,verified_prior_ids=None):
    wanted=_handles(selected)
    rows=db.execute("""SELECT c.plan,c.stage,s.handles FROM (
        SELECT account,product,'' AS actors,name,plan,stage FROM qc_creations WHERE account=? AND product=?
        UNION ALL SELECT account,product,actors,name,plan,stage FROM qc_api_plan_groups WHERE account=? AND product=?
        ) c LEFT JOIN qc_api_creation_scopes s ON s.account=c.account AND s.product=c.product
        AND s.actors=c.actors AND s.name=c.name AND s.plan=COALESCE(c.plan,'')""",(account,product,account,product))
    conflicts=set()
    for plan,stage,raw in rows:
        handles=_decoded(raw,[])
        if not _handles(handles) and plan and stage in ('created','paused','pause_pending'):
            # Older settled records lack the UID/handle mapping. Let the official final
            # product search prove that this plan belongs exclusively to other accounts.
            if verified_prior_ids is None or plan in verified_prior_ids:
                continue
        conflicts.update(_overlap(wanted,handles))
    return sorted(conflicts)


# 改编自 suimi8/douyin-console@4402d76 console/im_limits.py，已获作者授权
# Occupancy lives in the existing submission ledgers. Only a positive official ID
# confirms it, and only a definitive rejection may release it. No time-based expiry.
def reserve_api_creation(db,account,row,name,item,grouped,handles):
    pid,actors=row['id'],row['accounts']
    if db.execute('SELECT 1 FROM qc_excluded_products WHERE id=?',(pid,)).fetchone():
        return '该商品已加入排除清单'
    if pid in unresolved_products(db,account):
        return '同商品已有待核实的提交回执，请先核对，其他商品可继续处理'
    if workbench_conflicts(db,account,pid,handles):
        return '网页登录刚登记了同款相关抖音号的发布，请先核对该批回执'
    existing=db.execute('SELECT actors FROM qc_api_plan_groups WHERE account=? AND product=?',(account,pid))
    if any(not grouped or not set(actors).isdisjoint(json.loads(r['actors'])) for r in existing):
        return '该商品已有相关抖音号的提交记录，请核对回执'
    prior_plan=item.get('verified_other_plan')
    stage='pending_named' if row.get('plan_name') else 'pending'
    pause=row['action']=='pause'
    if grouped:
        legacy=db.execute('SELECT plan,stage FROM qc_creations WHERE account=? AND product=?',(account,pid)).fetchone()
        if legacy and (legacy['stage'] not in ('created','paused') or legacy['plan']!=prior_plan):
            return '本款另有创建记录，请核对上次回执'
        db.execute('INSERT INTO qc_api_plan_groups VALUES (?,?,?,?,NULL,?,?)',
                   (account,pid,json.dumps(sorted(actors)),name,stage,pause))
        remember_api_scope(db,account,pid,json.dumps(sorted(actors)),name,handles)
        return ''
    if prior_plan:
        where="account=? AND product=? AND plan=? AND stage IN ('created','paused')"
        key=account,pid,prior_plan
        db.execute('INSERT OR IGNORE INTO qc_creation_history SELECT * FROM qc_creations WHERE '+where,key)
        db.execute('DELETE FROM qc_creations WHERE '+where,key)
    inserted=db.execute('INSERT OR IGNORE INTO qc_creations VALUES (?,?,?,NULL,?,?)',
                        (account,pid,name,stage,pause)).rowcount
    if inserted:
        remember_api_scope(db,account,pid,'',name,handles)
    return '' if inserted else '该商品的创建记录已存在，请刷新'


def _api_key(account,product,name,actors):
    if actors:
        return 'qc_api_plan_groups','account=? AND product=? AND name=? AND actors=?',(account,product,name,actors)
    return 'qc_creations','account=? AND product=? AND name=?',(account,product,name)


def confirm_api_creation(db,account,product,name,plan,actors='',*,from_inventory=False):
    if not isinstance(plan,str) or not re.fullmatch(r'[1-9][0-9]{0,19}',plan):
        return False
    table,where,key=_api_key(account,product,name,actors)
    # A reusable merchant name alone cannot identify an asynchronously created plan.
    stages="stage='pending'" if from_inventory else "stage IN ('pending','pending_named')"
    updated=db.execute(f"""UPDATE {table} SET plan=?,stage=CASE WHEN pause=1 THEN 'pause_pending' ELSE 'created' END
                         WHERE {where} AND plan IS NULL AND {stages}""",(plan,*key)).rowcount
    if updated:
        scope=db.execute("""SELECT handles FROM qc_api_creation_scopes
                            WHERE account=? AND product=? AND actors=? AND name=? AND plan=''""",
                         (account,product,actors,name)).fetchone()
        if scope:
            remember_api_scope(db,account,product,actors,name,_decoded(scope[0],[]),plan)
        return True
    return db.execute(f"SELECT 1 FROM {table} WHERE {where} AND plan=?",(*key,plan)).fetchone() is not None


def release_api_creation(db,account,product,name,actors='',prior_plan=None):
    table,where,key=_api_key(account,product,name,actors)
    released=db.execute(f"""DELETE FROM {table} WHERE {where} AND plan IS NULL
                             AND stage IN ('pending','pending_named')""",key).rowcount
    if released:
        db.execute("""DELETE FROM qc_api_creation_scopes WHERE account=? AND product=? AND actors=? AND name=? AND plan=''""",
                   (account,product,actors,name))
        if not actors and prior_plan:
            db.execute("""INSERT OR IGNORE INTO qc_creations SELECT * FROM qc_creation_history
                          WHERE account=? AND product=? AND plan=?""",(account,product,prior_plan))
    return bool(released)


def reserve_workbench_creation(db,batch,tracking,stage):
    claimed=db.execute("""UPDATE qc_workbench_batch_items SET stage='sending',message='正在等待平台回执。'
        WHERE batch=? AND name=? AND stage=? AND plan=''
        AND NOT EXISTS (SELECT 1 FROM qc_workbench_receipts r WHERE r.name=qc_workbench_batch_items.name)
        AND NOT EXISTS (SELECT 1 FROM qc_workbench_plan_names n WHERE n.tracking=qc_workbench_batch_items.name
            AND (n.submitted IS NOT NULL OR COALESCE(n.official_id,'')!=''))""",
        (batch,tracking,stage)).rowcount
    return bool(claimed)


def confirm_workbench_creation(db,tracking,plan):
    """Bind only the reserved attempt, without replacing a competing official ID."""
    updated=db.execute("""UPDATE qc_workbench_plan_names SET official_id=? WHERE tracking=?
                         AND submitted IS NOT NULL AND COALESCE(official_id,'') IN ('',?)""",
                       (plan,tracking,plan)).rowcount
    return updated==1


def release_workbench_creation(db,batch,tracking,attempted,message):
    """Release this attempt after its own final confirmation was proved unaccepted."""
    row=db.execute("""SELECT i.stage,i.plan,n.submitted,n.official_id,r.stage AS pause_stage,r.plan AS pause_plan
        FROM qc_workbench_batch_items i LEFT JOIN qc_workbench_plan_names n ON n.tracking=i.name
        LEFT JOIN qc_workbench_receipts r ON r.name=i.name WHERE i.batch=? AND i.name=?""",
        (batch,tracking)).fetchone()
    if (not row or row['stage'] not in ('sending','submitted') or row['plan'] or row['official_id']
            or row['submitted']!=attempted or row['pause_plan'] or row['pause_stage'] not in (None,'waiting')):
        return False
    db.execute("DELETE FROM qc_workbench_receipts WHERE name=? AND stage='waiting' AND COALESCE(plan,'')=''",(tracking,))
    db.execute('UPDATE qc_workbench_plan_names SET submitted=NULL WHERE tracking=?',(tracking,))
    db.execute('DELETE FROM qc_workbench_preflight WHERE tracking=?',(tracking,))
    db.execute("UPDATE qc_workbench_batch_items SET stage='delivery_conflict',message=? WHERE batch=? AND name=?",
               (message,batch,tracking))
    return True
