"""Display-only observations of work already being performed; never drives a write."""
import inspect
import math
import time


MAX_STEP_HISTORY = 80
STEP_PHASES = frozenset({
    'preparing_draft', 'opening_product', 'searching_product', 'selecting_product',
    'reading_accounts', 'selecting_accounts', 'adding_account', 'confirming_accounts', 'verifying_accounts',
    'setting_option', 'filling_field', 'filling_settings', 'opening_materials', 'opening_videos', 'reading_videos',
    'selecting_video', 'confirming_videos', 'verifying_videos', 'closing_materials',
    'verifying_draft', 'checking_product', 'submitting', 'confirming_conflict',
    'checking_receipt', 'pausing_plan', 'checking_pause',
})
_TEXT = frozenset({'label', 'value', 'account_id', 'account_name'})
_COUNTS = frozenset({'current', 'total', 'loaded', 'selected', 'page'})
_PLATFORM_PHASES = frozenset({'submitting', 'confirming_conflict', 'checking_receipt', 'pausing_plan'})
_PAGE_PHASES = (STEP_PHASES - _PLATFORM_PHASES) | {'checking_plans'}


# 改编自 suimi8/douyin-console@4402d76 web/src/lib/useWaitSeconds.ts，已获作者授权
def with_wait_progress(batch, *, clock=time.time):
    """Calculate fresh wait time on each desktop status poll."""
    activity = batch.get('activity') or {}
    phase = activity.get('phase')
    item = activity.get('item_id')
    rows = batch.get('rows', ())
    receipt = {'wait_state': 'receipt_obtained', 'wait_seconds': 0}
    received = {row['item_id'] for row in rows if row.get('item_id') and row.get('plan_id')
                and row.get('status') in ('published','published_pause_pending','paused')}
    if item in received:
        state, seconds = 'receipt_obtained', 0
    elif phase in _PLATFORM_PHASES or phase in _PAGE_PHASES:
        phases = _PLATFORM_PHASES if phase in _PLATFORM_PHASES else _PAGE_PHASES
        state = 'waiting_platform' if phase in _PLATFORM_PHASES else 'waiting_page'
        started = activity['started_at'] if phase == 'checking_plans' else activity['updated_at']
        for step in reversed(activity.get('steps', ())):
            if step['phase'] not in phases:
                break
            started = step['at']
        seconds = max(0, int(clock() - started))
    else:
        state, seconds = 'idle', 0
    fields = {'wait_state': state, 'wait_seconds': seconds}
    info = {**batch, **fields, 'activity': {**activity, **fields} if activity else batch.get('activity')}
    if received:
        info['rows'] = [{**row, **receipt} if row.get('item_id') in received else row for row in rows]
    return info


def clean_detail(detail):
    if not isinstance(detail, dict):
        return {}
    result = {}
    for key, value in detail.items():
        if key in _COUNTS and type(value) is int and 0 <= value <= 10_000_000:
            result[key] = value
        elif key == 'value' and type(value) is bool:
            result[key] = value
        elif key == 'value' and type(value) in (int, float) and math.isfinite(value):
            result[key] = str(value)
        elif key in _TEXT and isinstance(value, str):
            result[key] = ''.join(c for c in value if ord(c) >= 32).strip()[:200]
    return result


def report_step(callback, phase, **detail):
    if not callable(callback) or phase not in STEP_PHASES:
        return
    values = clean_detail(detail)
    # Determine compatibility before dispatch. A callback raising TypeError must
    # never be called twice, and a display failure cannot interrupt merchant work.
    try:
        signature = inspect.signature(callback)
        signature.bind(phase, values)
        accepts_detail = True
    except (TypeError, ValueError):
        accepts_detail = False
    try:
        if accepts_detail:
            callback(phase, values)
        else:
            callback(phase)
    except Exception:
        pass
