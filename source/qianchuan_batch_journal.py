"""Display-only local execution evidence. Never used to authorize a future write."""
import re
from qianchuan_batch_archive import read, write, validate
from qianchuan_errors import diagnostic


def begin(db, batch, owner, item_ids, scope, accept_conflicts, clock):
    validate(db, batch, owner)
    value = read(db, batch, owner)
    token = value.get('run_token')
    if not token:
        raise ValueError('本批执行标记尚未建立，请重新读取进度。')
    record = dict(run_id=token, account_id=owner, item_ids=list(item_ids), scope=scope,
                  accept_delivery_conflicts=accept_conflicts is True, started_at=clock(), finished_at=None)
    old = value.get('last_run')
    history = value.get('run_history', [])
    if isinstance(old, dict) and old.get('run_id') != token:
        history = [*history, old][-5:]
    value.update(last_run=record, run_history=history)
    write(db, batch, owner, value)


def attempt(db, batch, owner, item_id, clock):
    value = read(db, batch, owner)
    run = value.get('last_run', {})
    if run.get('run_id') != value.get('run_token') or item_id not in run.get('item_ids', []):
        return
    attempts = value.setdefault('item_attempts', {})
    old = attempts.get(item_id, {})
    count = old.get('attempt_count', 0) if old.get('run_id') == run['run_id'] else 0
    attempts[item_id] = dict(run_id=run['run_id'], item_id=item_id, scope=run['scope'],
        accept_delivery_conflicts=run['accept_delivery_conflicts'], started_at=clock(),
        attempt_count=count + 1, stage='preparing', diagnostic=None)
    write(db, batch, owner, value)


def outcome(db, batch, owner, item_id, status, message, clock, *, error=None, error_stage='draft'):
    value = read(db, batch, owner)
    current = value.get('item_attempts', {}).get(item_id)
    # Reconciliation after restart may update a previous attempt, but cannot invent consent.
    if not current:
        return
    safe_message = diagnostic(message, error_stage)['reason']
    if current.get('stage') == status and current.get('message') == safe_message and error is None:
        return
    current.update(stage=status, updated_at=clock())
    if status in ('published', 'paused', 'ready'):
        current['diagnostic'] = None
    elif error is not None:
        info = diagnostic(error, error_stage)
        code = str(info.get('code') or '')
        current['diagnostic'] = {k: info.get(k) for k in
            ('stage', 'reason', 'recovery', 'retryable', 'next_action', 'write_state', 'reported_code', 'evidence_level')}
        current['diagnostic']['code'] = code if re.fullmatch(r'[a-z0-9_]{1,80}', code) else ''
    current['message'] = safe_message
    write(db, batch, owner, value)


def finish(db, batch, owner, clock):
    value = read(db, batch, owner)
    run = value.get('last_run')
    if run and run.get('run_id') == value.get('run_token'):
        run['finished_at'] = clock()
        run['ended_by'] = 'merchant_pause' if value.get('archived') else 'returned'
        write(db, batch, owner, value)


def submission_event(db, batch, owner, item_id, code, clock):
    if code not in {'primary_dispatched', 'conflict_detected', 'conflict_confirmed', 'conflict_cancelled',
                    'confirmation_unverified', 'receipt_timeout', 'receipt_navigation', 'receipt_multiple', 'receipt_verified'}:
        return
    value = read(db, batch, owner)
    current = value.get('item_attempts', {}).get(item_id)
    if not current or current.get('run_id') != value.get('run_token'):
        return
    events = current.setdefault('submission_events', [])
    if not events or events[-1]['code'] != code:
        current['submission_events'] = [*events, dict(code=code, at=clock())][-12:]
        write(db, batch, owner, value)


def attach(value, rows):
    """Only already-persisted facts are returned; no code path can read them as consent."""
    run = value.get('last_run')
    runs = [*(value.get('run_history') or []), *([run] if isinstance(run, dict) else [])]
    by_id = {record.get('run_id'): record for record in runs if isinstance(record, dict)}
    for row in rows:
        stored = value.get('item_attempts', {}).get(row['item_id'])
        if not isinstance(stored, dict):
            continue
        row['last_attempt'] = dict(stored)
        previous = by_id.get(stored.get('run_id'))
        if previous and row['item_id'] in previous.get('item_ids', []):
            row['attempt_run'] = previous
        info = stored.get('diagnostic')
        if isinstance(info, dict) and stored.get('stage') == row['status']:
            row['recorded_diagnostic'] = info
    return run if isinstance(run, dict) else None

def draft_products(db, batch, owner):
    """Read local evidence without restoring archives or acquiring a submission claim."""
    from qianchuan_batch_archive import running
    from qianchuan_creation_claims import api_conflicts, workbench_conflicts

    import json
    config = json.loads(validate(db, batch, owner)['config'])
    state = read(db, batch, owner)
    if state.get('archived') or state.get('pause_requested'):
        raise ValueError('该任务已存档或已停止，请查看存档后重新建草稿。')
    if running(state):
        raise ValueError('该任务正在被占用，请等执行结束后刷新。')
    rows = db.execute("""SELECT i.product,i.name,i.stage,i.plan,n.official_id,n.submitted,
        g.handles, g.targets, r.name AS receipt FROM qc_workbench_batch_items i
        LEFT JOIN qc_workbench_item_groups g ON g.tracking=i.name
        LEFT JOIN qc_workbench_plan_names n ON n.tracking=i.name
        LEFT JOIN qc_workbench_receipts r ON r.name=i.name WHERE i.batch=?""", (batch,)).fetchall()
    if not rows:
        raise ValueError('任务没有商品，请重新选择商品。')
    for row in rows:
        if row['plan'] or row['official_id'] or row['stage'] in ('published','paused','published_pause_pending'):
            raise ValueError('该任务已发布，不能恢复为草稿，请查看发布回执。')
        if row['stage'] in ('cancelled','void','skipped'):
            raise ValueError('该任务已作废或跳过，请重新建立草稿。')
        selected = (json.loads(row['handles'] or '[]') or json.loads(row['targets'] or '[]')
                    or config.get('product_accounts',{}).get(row['product']) or config.get('account_ids',[]))
        if (row['stage'] not in ('ready','needs_draft') or row['submitted'] is not None
                or row['receipt'] or api_conflicts(db,owner,row['product'],selected,verified_prior_ids=set())
                or workbench_conflicts(db,owner,row['product'],selected,exclude_item=row['name'])):
            raise ValueError('该任务已有占用或状态待核实，请刷新批次并核对回执。')
    return {row['product'] for row in rows}
