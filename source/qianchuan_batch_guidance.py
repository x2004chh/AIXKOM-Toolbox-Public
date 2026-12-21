"""Evidence-based explanations for saved batch rows; no browser, database or mutations.

row_guidance(row, diagnostic=None, state=None) accepts a DB row or status() row.
The optional diagnostic is the saved diagnostic(error, ...) result. state is the
current batch status, including activity/last_stop_item_id and optional last_run.
Four text fields are ready to display. category/retry_kind/evidence_level are
stable machine values; they explain existing decisions and never authorize work.
"""
import re
from collections.abc import Mapping

from qianchuan_errors import diagnostic as classify_error, public_reason


_PENDING = {'sending','submitted','unknown','published_pause_pending'}
_READ_CODES = {'browser_timeout','navigation_timeout','navigation_failed','page_loading',
               'draft_read_unverified','material_read_unverified','author_picker_unverified',
               'product_search_unverified','incomplete_read','connection'}
_SESSION = {
    'login_required':('官方登录已失效或需要完成登录。','打开原账号的专用窗口完成登录，再继续未完成商品。'),
    'login_verification':('工具尚未核实登录是否已进入商家业务页面。','进入原广告账户的千川商品页，再点「重新核对状态」。'),
    'account_mismatch':('当前广告账户与本批指定账户不一致。','切回本批指定广告账户，核对身份后手动继续。'),
    'account_selection':('尚未选定本批使用的广告账户。','在千川选择本批指定的广告账户，再核对状态。'),
    'shop_selection':('尚未核实目标店铺。','在抖店选择原店铺并进入商品管理，再核对状态。'),
    'permission_required':('当前账号没有该操作所需的权限。','在官方后台核实目标广告账户及对应操作权限，权限可用后再继续。'),
    'browser_closed':('专用浏览器已关闭，当前操作无法继续。','重新打开专用窗口并核对原账户，再继续未完成商品。'),
    'session_busy':('另一个任务或工具箱正在使用同一登录会话。','等待该任务结束，或正常退出占用会话的旧窗口，再继续。'),
    'picker_service_error':('官方选品服务返回错误，尚未取得可用结果。','待官方选品服务恢复后，核对原账户并手动继续。'),
    'material_scope_unverified':('读取素材期间，商品、抖音号或页面归属未能继续核实。','核对当前商品、所选抖音号和素材面板，回到原商品后手动继续。'),
    'draft_identity_mismatch':('草稿商品与本次要求的商品不一致。','按完整商品 ID 返回本款草稿，重新核对后再继续。'),
}
_READ_CAUSES = {
    'author_picker_unverified':'所选抖音号名单或分页尚未读全。',
    'product_search_unverified':'商品搜索结果、唯一商品行或勾选状态尚未核实。',
    'material_read_unverified':'已定位本款和所选抖音号，但视频库仍在加载或尚未读到末尾。',
    'draft_read_unverified':'草稿控件或回读字段尚未齐全。',
    'browser_timeout':'专用浏览器没有在等待期限内返回结果。',
    'navigation_timeout':'官方页面没有在等待期限内完成加载。',
    'navigation_failed':'官方页面导航失败。',
    'page_loading':'官方页面仍在加载或跳转。',
    'connection':'页面读取遇到连接问题。',
    'incomplete_read':'上一轮未能核实列表或分页的完整内容。',
}
_GENERIC = {'','当前步骤未取得可核实的结果。','未能完成本款草稿。','未能核对官方草稿。',
            '官方页面状态待核对。','请核对当前页面及账户后，重新读取。'}


def _mapping(value):
    if isinstance(value,Mapping):
        return dict(value)
    if hasattr(value,'keys'):
        return {key:value[key] for key in value.keys()}
    return {}


def _yes(value):
    return value is True or type(value) is int and value==1


def _code(value):
    return value if isinstance(value,str) and re.fullmatch(r'[a-z][a-z0-9_]{0,63}',value) else ''


def _reason(row,detail):
    values=(row.get('raw_message'),row.get('message'),detail.get('reason'))
    for value in values:
        reason=public_reason(value,fallback='')
        if reason and reason not in _GENERIC:
            return reason
    return ''


def _original(reason):
    value=re.sub(r'^(?:自动重试已达\s*3\s*轮，本款已跳过。|当前页未读全，将自动重试。|'
                 r'连续\s*5\s*款未能读取共用的千川页面，本批暂停。|本批暂停。|千川[：:])+','',reason)
    return '' if value in _GENERIC else value


def _out(category,cause,effect,solution,retry_kind,retry_policy,evidence):
    return dict(category=category,cause=public_reason(cause),effect=public_reason(effect),
                solution=public_reason(solution),retry_kind=retry_kind,retry_policy=public_reason(retry_policy),
                evidence_level=evidence)


def _matched_attempt(row,state):
    attempt=_mapping(row.get('last_attempt'))
    run=_mapping(row.get('attempt_run')) or _mapping(state.get('last_run'))
    item=row.get('item_id') or row.get('name')
    items=run.get('item_ids')
    if (not isinstance(item,str) or not item or not isinstance(items,(list,tuple)) or item not in items
            or not isinstance(attempt.get('run_id'),str) or not attempt['run_id']
            or attempt.get('run_id')!=run.get('run_id') or attempt.get('item_id',item)!=item):
        return {},{}
    return attempt,run


def _conflict_choice(row,state):
    attempt,run=_matched_attempt(row,state)
    first,second=attempt.get('accept_delivery_conflicts'),run.get('accept_delivery_conflicts')
    return first if type(first) is bool and type(second) is bool and first is second else None


def _submission_events(row,state):
    attempt,_=_matched_attempt(row,state)
    events=attempt.get('submission_events')
    allowed={'primary_dispatched','conflict_detected','conflict_confirmed','conflict_cancelled',
             'confirmation_unverified','receipt_timeout','receipt_navigation','receipt_multiple','receipt_verified'}
    if not isinstance(events,list):
        return []
    codes=[event.get('code') for event in events if isinstance(event,dict) and isinstance(event.get('code'),str) and event['code'] in allowed]
    # Keep observations from the most recent dispatch; an earlier attempt's dialog
    # must not explain the latest submission simply because both used the same run.
    starts=[i for i,code in enumerate(codes) if code=='primary_dispatched']
    return codes[starts[-1]:] if starts else codes


def _legacy_category(reason):
    # These identify what an old record actually says, never the live platform state.
    if re.search(r'投放即生效|已开启托管授权|没有已核实可用的所选号|授权状态.{0,12}(?:未核实|待核实)',reason):
        return 'author_unverified'
    if re.search(r'没有选中账号的投放授权|要求申请新授权|授权已(?:过期|失效)|当前抖音号.{0,10}未授权',reason):
        return 'author_unavailable'
    if re.search(r'锁定为(?:开启|关闭).{0,12}(?:本次)?要求(?:开启|关闭)|不支持.{0,12}(?:AIGC|动态创意|智能优惠券|佣金)',reason):
        return 'setting_unsupported'
    if re.search(r'商品(?:已下架|为非卖品|已删除)|本商品不可投放',reason) and not re.search(r'是否|未确认|无法确认|尚未确认',reason):
        return 'product_unavailable'
    if '投放互斥' in reason:
        return 'delivery_conflict'
    if re.search(r'主页素材来源、筛选、分页或空态未核实|主页素材未核实',reason):
        return 'material_unverified'
    if re.search(r'本次范围之外的作品|超过\s*500\s*条素材|(?:素材|作品|视频).{0,30}(?:范围之外|不一致|不符|重复|超过.{0,10}(?:500|上限))',reason):
        return 'material_mismatch'
    if re.search(r'当前页未读全，将自动重试|自动重试已达\s*3\s*轮|连续\s*5\s*款未能读取共用',reason):
        return 'read_unverified'
    if re.search(r'被用户|用户(?:主动)?暂停|已按(?:你的|用户)要求暂停|手动暂停',reason):
        return 'user_paused'
    return ''


def row_guidance(row,diagnostic=None,state=None):
    """Explain one saved outcome without inferring success, authorization or retries.

    Optional per-row inputs: raw_message, product_outcome, error_code,
    recorded_diagnostic/last_diagnostic, has_submission_evidence, blocked_by_receipt,
    merchant_excluded, auto_retry_exhausted, auto_retry_scheduled, retry_round,
    last_attempt and attempt_run. A retry is described as running only when activity exists and
    explicitly includes this row (item_id/retry_item_ids or auto_retry_scheduled).
    last_attempt and attempt_run (or state.last_run) must agree on run/item/boolean conflict choice.
    """
    row,state=_mapping(row),_mapping(state)
    detail=_mapping(diagnostic) if diagnostic is not None else _mapping(row.get('recorded_diagnostic') or row.get('last_diagnostic') or row.get('diagnostic'))
    status=row.get('status') or row.get('stage') or ''
    status=status if isinstance(status,str) else ''
    item=row.get('item_id') or row.get('name')
    reported=_code(detail.get('reported_code')) or _code(row.get('error_code'))
    code=reported or _code(detail.get('code'))
    if not code and item and item==state.get('last_stop_item_id'):
        code=_code(state.get('stop_code'))
    reason=_reason(row,detail)
    original=_original(reason) or _original(public_reason(detail.get('reason'),fallback=''))
    merchant_pause=_yes(state.get('user_paused')) or state.get('stop_reason')=='merchant_pause' and (
        _yes(state.get('archived')) or _yes(state.get('paused')) or _yes(state.get('pause_requested')))
    if not code and reason:
        inferred=classify_error(reason,'draft')['code']
        if inferred in _SESSION:
            code=inferred
    evidence='structured' if reported or detail.get('evidence_level')=='structured' else 'recorded' if reason else 'unknown'
    plan=row.get('plan_id') or row.get('plan') or row.get('official_id')
    valid_plan=isinstance(plan,str) and re.fullmatch(r'[1-9][0-9]{5,19}',plan)
    if status in ('published','paused') and valid_plan:
        paused=status=='paused'
        return _out('paused' if paused else 'published','计划已建立，并已核实暂停。' if paused else '计划已建立，官方计划 ID 已核实。',
                    '本款已完成；不会再次创建。','需要恢复投放时，在官方后台核对后操作。' if paused else '无需处理，可查看计划投放结果。',
                    'none','无需重试','structured')
    submission=(_yes(row.get('has_submission_evidence')) or status in _PENDING or status in ('published','paused')
                or bool(plan) or row.get('submitted') is not None or _yes(row.get('has_receipt'))
                or detail.get('write_state') in ('unknown','confirmed'))
    if submission:
        pause=status=='published_pause_pending' or code=='pause_unconfirmed'
        cause='计划已建立，但要求暂停后的官方状态尚未核实。' if pause else '本款已有提交记录，尚未取得可核实的官方发布回执。'
        events=_submission_events(row,state)
        observed={
            'primary_dispatched':'已点击正式发布，尚未核实对应的官方计划 ID。',
            'conflict_detected':'官方出现投放互斥确认，最终发布结果尚未核实。',
            'conflict_confirmed':'已确认投放互斥，但尚未核实对应的官方计划 ID。',
            'conflict_cancelled':'本次曾取消互斥确认，但仍留有待核实提交记录，需要先核对官方结果。',
            'confirmation_unverified':'发布后的确认页面未能核实，尚未确认本款是否建立成功。',
            'receipt_timeout':'发布后等待官方回执超时，尚未核实对应的计划 ID。',
            'receipt_navigation':'发布后页面发生跳转，尚未核实对应的官方计划 ID。',
            'receipt_multiple':'发布后发现多个可能的计划 ID，尚未唯一确认本款对应的计划。',
            'receipt_verified':'已观察到发布回执，本款保存的结果仍需完成最终核实。',
        }
        event=next((event for event in reversed(events) if event in observed),'')
        if not pause:
            if event:
                cause=observed[event]
                if event in ('receipt_timeout','receipt_navigation','receipt_multiple') and 'conflict_confirmed' in events:
                    cause='已确认投放互斥。'+cause
            elif re.search(r'唯一|未匹配|多条|不一致',original):
                cause='本款已有提交记录，但回读未能唯一匹配到对应的官方计划。'
        if original and original not in _GENERIC and not event:
            cause+=' 相关记录：'+original
        recovery=(_SESSION[code][1]+' 然后核对本款回执。') if code in _SESSION else '点击「核对回执」，确认对应官方计划及其当前状态。'
        return _out('pause_pending' if pause else 'receipt_pending',cause,
                    '已保留提交记录；不重复创建本商品计划，也不重复切换暂停开关。' if pause else
                    '已保留本款提交记录，并暂缓同商品再次发布。',recovery,
                    'receipt_only','仅核对回执，不重新提交','structured')
    if _yes(row.get('blocked_by_receipt')):
        return _out('held_by_receipt','同商品另一个任务的提交结果尚未核实。','已暂缓本款，避免同一商品重复建立计划。',
                    '先核对同商品已有提交的回执，再决定是否继续本款。','receipt_only','先核对已有回执，暂不重新提交','structured')
    if _yes(row.get('merchant_excluded')) or reason.startswith('本商品已加入排除清单'):
        return _out('excluded','本商品在排除清单中。','本次不会为它建立新计划。','确需投放时，先在商品清单取消排除，再重新查漏。',
                    'none','取消排除后再处理','structured' if _yes(row.get('merchant_excluded')) else 'recorded')
    outcome=row.get('product_outcome')
    category=outcome if outcome in ('product_unavailable','product_no_match') else (status if status in ('product_unavailable','product_no_match','delivery_conflict') else '')
    if not category:
        category=('read_unverified' if code in _READ_CODES else 'session' if code in _SESSION else
                  'author_unavailable' if code=='author_grant_required' else code if code in
                  ('product_unavailable','product_no_match','delivery_conflict','setting_unsupported','material_mismatch') else '')
    category=category or _legacy_category(reason)
    if category=='delivery_conflict':
        choice=_conflict_choice(row,state)
        events=_submission_events(row,state)
        cancelled=events and next((e for e in reversed(events) if e in ('conflict_confirmed','conflict_cancelled')),'')=='conflict_cancelled'
        if choice is True:
            cause='本次已记录允许处理投放互斥，但后续官方互斥确认实际被取消。' if cancelled else '本次已记录允许处理投放互斥，但官方互斥确认尚未完成。'
        elif choice is False:
            cause='本次记录为不自动处理投放互斥，官方要求单独确认冲突。'
        else:
            cause=('历史记录显示互斥确认曾取消。' if '取消' in reason else '历史记录显示官方要求确认投放互斥。')+'未保存当时的开关记录，不能确认当次选择。'
        return _out(category,cause,'本款保留为互斥待处理，尚未确认发布。',
                    '查看冲突计划和订单的影响，再按本批「互斥也直接发布」设置处理本款，或保留已有投放并跳过。',
                    'manual_review','互斥确认完成后仍需核对发布回执','structured' if choice is not None else 'recorded')
    if category=='session':
        cause,solution=_SESSION[code]
        return _out(category,'上次核对：'+(original or cause),'本款已保留，未自动继续操作。',solution,
                    'manual_continue','恢复原会话并核实后手动继续',evidence)
    if category=='read_unverified':
        activity=_mapping(state.get('activity'))
        retry_ids=activity.get('retry_item_ids')
        scheduled=status=='needs_draft' and not merchant_pause and bool(activity) and (_yes(row.get('auto_retry_scheduled')) or
            bool(item and item==activity.get('item_id') and activity.get('phase') in ('deferred','retry_wait')) or
            isinstance(retry_ids,(list,tuple)) and item in retry_ids)
        exhausted=_yes(row.get('auto_retry_exhausted')) or reason.startswith('自动重试已达 3 轮')
        shared_stop=reason.startswith('连续 5 款未能读取共用的千川页面')
        if merchant_pause:
            effect=('已收到暂停请求，正在收尾当前操作；本款读取未完成，已保留。' if _yes(state.get('pause_requested')) else
                    '本批已按你的操作暂停，本款读取未完成，已保留等待恢复。')
        elif exhausted:
            effect='上次已完成 3 轮自动重试并跳过本款。'
        elif shared_stop:
            effect='上次因连续 5 款读取共用页面失败而暂停，当前运行会重新核对。' if activity else '连续 5 款读取共用页面失败，整批已暂停。'
        elif scheduled:
            effect='已将本款保留在当前运行的有限重试队列中。'
        elif 'activity' in state and not activity:
            effect='本款读取未完成，已保留待处理；当前没有运行中的自动重试。'
        else:
            effect='本款读取未完成，已保留；现有记录不能证明正在自动重试。'
        cause=original or _READ_CAUSES.get(code,'上一轮没有读全提交前需要核实的页面内容。')
        return _out(category,'上次核对：'+cause,effect,
                    '待官方页面恢复后，选择「仅重试失败商品」重新处理本款。' if exhausted or status=='product_failed' else
                    '恢复本批后，仅对本次确认范围内且尚未提交的商品继续读取；已提交款只核对回执。',
                    'manual_continue' if merchant_pause else 'auto_limited' if scheduled and not exhausted and not shared_stop else 'manual_retry',
                    '当前批次内有限重试，最多追加 3 轮' if scheduled and not exhausted and not shared_stop else '恢复或手动重试后再处理，不会无限重跑',evidence)
    if category in ('product_unavailable','product_no_match'):
        unavailable=category=='product_unavailable'
        return _out(category,'上次核对：'+(original or ('官方明确返回本商品不可投放。' if unavailable else '完整商品范围未找到该商品。')),
                    '已跳过本款，没有继续创建计划。',
                    '先在抖店恢复商品的可售、可投状态，再仅重试本款。' if unavailable else '核对完整商品 ID、所属店铺和投放账户，确认商品存在后仅重试本款。',
                    'manual_after_fix','商品条件修正后再重试',evidence if reason else 'structured')
    if category=='author_unavailable':
        return _out(category,'上次核对：'+(original or '所选抖音号缺少本款商品的有效投放授权。'),
                    '本款已保留或跳过，未使用未确认的授权继续创建。',
                    '在千川核实该抖音号对本商品的授权；授权有效后仅重试本款，或改选有授权的抖音号。',
                    'manual_after_fix','授权可用后再重试',evidence)
    if category=='author_unverified':
        return _out(category,'上次未能核实该抖音号的有效授权；“投放即生效/已开启托管授权”的文案本身不能证明未授权。',
                    '本款已保留或跳过，未继续创建。','用当前版本仅重试本款，重新核对该号自己的勾选框和授权状态。',
                    'manual_retry','重新核实授权状态，不自动申请新授权','recorded')
    if category=='setting_unsupported':
        return _out(category,'上次核对：'+(original or '本批要求的设置与官方允许值不一致。'),
                    '本款设置核对未通过，没有继续提交。',
                    '将提示中的设置改为官方允许值，或选用支持所需设置的投放账号，再仅重试本款。',
                    'manual_after_fix','设置一致后再重试',evidence)
    if category=='material_mismatch':
        return _out(category,'上次核对：'+(original or '素材归属、选中内容或数量与本款要求不一致。'),'素材范围或数量校验未通过，本款没有继续提交。',
                    '核对本商品、所选抖音号和已选作品，修正不属于本次范围的素材或超限数量，再仅重试本款。',
                    'manual_after_fix','素材范围和数量一致后再重试',evidence)
    if category=='material_unverified':
        return _out(category,'旧记录只说主页素材的来源、筛选、分页或空态未核实，没有记录具体是哪一项。',
                    '本款素材核对未通过，已保留或跳过。','用当前版本仅重读本款视频列表，取得具体原因后再处理。',
                    'manual_review','先重新核实本款，不能把未读全当作没有视频','unknown')
    user_pause=category=='user_paused' or code in ('user_paused','user_cancelled','paused_by_user') or (
        status in ('ready','needs_draft') and not category and merchant_pause)
    if user_pause:
        if _yes(state.get('pause_requested')):
            return _out('user_pausing','本批已收到你的暂停请求。','正在收尾当前操作，其余尚未处理商品不会继续发布。',
                        '等待暂停完成；需要继续时恢复本批，已有提交记录先核对回执。','manual_continue','暂停完成后由你决定是否继续','structured')
        return _out('user_paused','本批已按你的操作暂停。','已保留完成结果和未完成商品，当前不会继续创建。',
                    '准备好后继续本批；有提交记录的款先核对回执。','manual_continue','由你继续后再处理','structured' if code or merchant_pause else 'recorded')
    if status=='skipped' and reason.startswith(('所选抖音号都已在','本次所选抖音号均无需')):
        return _out('already_covered','上次核对时，所选抖音号已有计划覆盖。','已跳过重复创建。','需要更新现有计划时，进入原计划处理。',
                    'none','无需重复创建','recorded')
    if status=='ready' and not code:
        return _out('ready','本款在待处理队列中。','尚未开始本款发布。','确认本批商品范围和设置后继续；进度会逐款更新。',
                    'manual_continue','按本批确认范围继续','structured')
    return _out('unknown','现有记录不足以确定具体原因。'+(' 上次只记录：'+original if original else ''),
                '本款已跳过，详细根因尚未保留。' if status=='product_failed' else '本款仍待核对；不能据此确认已发布或可直接重试。',
                '查看本款诊断详情；若旧记录仍无细节，在核对无提交记录后，仅重新检查本款。',
                'manual_review','先核实原因，不自动重发','unknown')
