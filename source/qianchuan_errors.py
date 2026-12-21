"""Merchant-facing diagnostics for the signed-in Chengfang workflows."""
import re
from html import unescape


STAGES = {
    'catalog':'读取在售商品', 'accounts':'读取本款可选抖音号', 'lookup':'核对商品及抖音号的现有计划',
    'product_view':'读取商品视图', 'background':'连接专用浏览器', 'draft':'核对计划草稿',
    'publish':'发布计划', 'receipt':'核对发布回执', 'pause':'核对暂停结果', 'roi':'核对计划 ROI',
    'repair':'核对原计划补号', 'import':'读取商品或计划表', 'naming':'生成计划名称',
}
READ_STAGES = {'catalog','accounts','lookup','product_view','background','import','naming'}
ID = re.compile(r'[1-9][0-9]{5,19}')
SESSION_CODES = {'login_required','login_verification','shop_selection','account_selection',
                 'permission_required','page_loading','account_mismatch','session_busy'}
PICKER_RECOVERY = {
    'product_unavailable':'查看本款商品在当前投放户的不可选原因，恢复可投后重试本款。',
    'product_no_match':'核对本款的商品 ID 和投放户，可在条件变更后单独重试。',
    'product_search_unverified':'工具尚未核实选品结果。可重试未完成的商品，已读成功的款会保留。',
    'picker_service_error':'千川选品服务暂时无法返回结果。待官方页面恢复后继续未完成的商品。',
    'author_picker_unverified':'已定位本款商品，抖音号列表尚未读全。可单独重试本款。',
}
READ_RECOVERY = {
    'browser_timeout':'专用浏览器尚未返回结果。已提交的计划只核对回执，未提交的商品会有限重试。',
    'navigation_timeout':'官方页面加载超时。保留当前批次和账号，稍候重试未提交的商品。',
    'navigation_failed':'官方页面暂时加载失败。核对网络后继续未完成的商品。',
    'draft_read_unverified':'本款草稿的控件或回读字段尚未齐全，将有限重试；不会跳过发布前核对。',
    'material_read_unverified':'本款当前抖音号的视频库仍在加载，将有限重试；不会把未读完的列表当作没有视频。',
}
HARD_RECOVERY = {
    'browser_closed':'重新打开工具箱专用窗口，核对原广告账户后手动继续；已有提交记录先核对回执。',
    'material_scope_unverified':'核对视频库仍属于本款商品和所选抖音号，关闭无关面板后手动继续。',
    'draft_identity_mismatch':'核对草稿中的完整商品 ID，返回原商品的草稿后重新预览。',
    'author_grant_required':'在千川核对该抖音号对本款商品的投放授权，授权可用后仅重试本款。',
}

_SECRET_KEY = (r'(?:app[ _-]?secret|client[ _-]?secret|access[ _-]?token|refresh[ _-]?token|'
               r'auth(?:orization)?[ _-]?code|api[ _-]?key|token|password|passwd|secret|credentials?|'
               r'应用密钥|授权令牌|访问令牌|刷新令牌|密码|验证码)')
_SECRET_VALUE = r'''(?:"(?:\\.|[^"\\])*"|'(?:\\.|[^'\\])*'|[^\s,;，；。}\]]+)'''


API_RECOVERY = {
    'auth': ('访问凭证未通过校验。', '核对当前授权状态，凭证失效时在工具箱重新走官方授权。'),
    'permission': ('平台拒绝了该接口的操作权限。', '在开放平台核对应用权限点和当前投放户的授权范围。'),
    'forbidden': ('平台拒绝访问，原因尚未明确。', '核对应用与接口权限、IP 白名单及平台访问限制。'),
    'rate_limit': ('平台限制了请求频率。', '等待平台限流结束后重试。'),
    'quota': ('平台返回额度限制。', '在开放平台核对应用额度及恢复时间。'),
    'invalid_input': ('平台拒绝了请求参数。', '核对必填项、格式及所选范围后重试。'),
    'service': ('平台服务暂未完成请求。', '稍后重试，持续异常时检查平台服务状态。'),
    'platform': ('平台未完成此次请求。', '按错误码核对官方文档中的接口条件。'),
}


# 改编自 suimi8/douyin-console@4402d76 console/llm_router.py，已获作者授权
def classify_api_error(code=None, status=None, *, unavailable=False):
    if status in (408, 504):
        return 'service'
    if code == 40100 or status == 429:
        return 'rate_limit'
    if unavailable or code == 50000 or (status is not None and 500 <= status < 600):
        return 'service'
    if code in (40102, 40104) or status == 401:
        return 'auth'
    if code == 40002:
        return 'permission'
    if status == 402:
        return 'quota'
    if code == 40001 or status in (400, 422):
        return 'invalid_input'
    if status == 403:
        return 'forbidden'
    return 'platform'


def public_reason(value, *, limit=350, fallback='当前步骤未取得可核实的结果。'):
    """Keep useful merchant-facing context without exposing credentials or local paths."""
    raw=unescape(str(value or '')).strip()
    raw=re.split(r'\bTraceback\b',raw,maxsplit=1)[0]
    raw=re.sub(r'(?i)["\']?\b(?:authorization|set-cookie|cookie)["\']?\s*[:=：][^\r\n]*','[认证信息已隐藏]',raw)
    raw=re.sub(r'(?i)\bBearer\s+[^\s,;，；]+','[认证信息已隐藏]',raw)
    raw=re.sub(r'(?i)["\']?'+_SECRET_KEY+r'["\']?\s*[:=：]\s*'+_SECRET_VALUE,
               '[敏感信息已隐藏]',raw)
    raw=re.sub(r'https?://[^\s<>"\']+','[链接已隐藏]',raw,flags=re.I)
    raw=re.sub(r'(?i)(?:"[a-z]:[\\/][^"]*"|\'[a-z]:[\\/][^\']*\'|[a-z]:[\\/][^\s<>"\']+)',
               '[本机路径已隐藏]',raw)
    raw=re.sub(r'\\\\[^\s<>"\']+','[本机路径已隐藏]',raw)
    raw=re.sub(r'\beyJ[A-Za-z0-9_-]+\.[A-Za-z0-9_-]+\.[A-Za-z0-9_-]+\b','[令牌已隐藏]',raw)
    raw=re.sub(r'(?<![0-9a-fA-F])[0-9a-fA-F]{32,}(?![0-9a-fA-F])','[敏感信息已隐藏]',raw)
    raw=' '.join(re.sub(r'[\x00-\x1f\x7f]',' ',raw).split())
    # A redaction label alone is not an error explanation.
    explanation=re.sub(r'\[(?:认证信息|敏感信息|链接|本机路径|令牌)已隐藏\]','',raw)
    if not explanation or not re.search(r'[\u3400-\u9fff]',explanation):
        return fallback
    return raw[:limit]


class ProductDraftIssue(ValueError):
    """The fresh, unsubmitted form failed for this product. Other rows can proceed."""


def _public_reason(error):
    return public_reason(error)


def _session_context(error,stage,data):
    observed=getattr(error,'kind','')
    if observed in ('catalog','shop','qianchuan'):
        return 'catalog' if observed=='shop' else observed
    if stage=='catalog':
        return 'catalog'
    if stage=='background' and data.get('kind') in ('shop','catalog'):
        return 'catalog'
    return 'qianchuan'


def _session_code(error,kind,stage):
    reported=getattr(error,'code','')
    if reported=='account_selection' and kind=='catalog':
        return 'shop_selection'
    if reported in SESSION_CODES:
        return reported
    # Older receipts and integrations carry text only. Match an actual condition,
    # so words such as “已登录” inside a permission or network error can't mask it.
    text=str(error or '')
    if re.search(r'无权限|没有.{0,12}权限|未授权访问|权限不足|无权访问|暂无.{0,12}权限',text):
        return 'permission_required'
    if re.search(r'(?:广告账户|广告主|当前店铺|所选店铺).{0,20}(?:不一致|不符|改变|变更|不同|切换)|同一广告账户',text):
        return 'account_mismatch'
    if stage=='background':
        if re.search(r'任务结束后|另一项任务|另一份工具箱|正在核对|正在读取',text):
            return 'session_busy'
        if re.search(r'尚未加载|正在加载|加载中|尚未就绪',text):
            return 'page_loading'
        if re.search(r'请选择.{0,6}(?:目标)?店铺|选择店铺后',text):
            return 'shop_selection'
        if kind=='qianchuan' and re.search(r'请选择.{0,8}广告账户|选择广告账户|选择目标广告账户',text):
            return 'account_selection'
        if re.search(r'未能验证|无法验证|尚未验证|未能核实|无法核实|无法判断|未返回商家业务页面',text):
            return 'login_verification'
    if re.search(r'(?:重新|需要|等待|尚未|未完成|完成(?:官方|专用)?|请先|请在.{0,10}完成)(?:登录|登陆)|'
                 r'(?:登录|登陆|会话)(?:已|已经)?(?:失效|过期)|请先在工具箱完成.{0,8}专用登录|'
                 r'请先登录|请先在专用窗口完成官方登录|验证码',text):
        return 'login_required'
    return ''


def _session_recovery(code,kind):
    shop=kind=='catalog'
    label='抖店' if shop else '千川'
    place='目标店铺的商品管理' if shop else '目标广告账户的乘方商品页'
    messages={
        'login_required':f'在工具箱的{label}专用窗口完成官方登录，再验证{place}。',
        'login_verification':f'请核对专用窗口是否已进入{place}，页面加载后再点登录验证。',
        'shop_selection':'在抖店专用窗口选择要读取的店铺，进入商品管理后再验证。',
        'account_selection':'在千川专用窗口选择目标广告账户，进入「乘方 → 商品」后再验证。',
        'permission_required':('请切换到有该店铺商品管理权限的账号，再读取在售商品。' if shop else
                               '请确认当前千川账号有目标广告账户的操作权限，再继续。'),
        'page_loading':f'请稍候，待{place}加载完成后再验证。',
        'account_mismatch':('请在抖店专用窗口确认所选店铺，再重新读取。' if shop else
                            '请在千川专用窗口切换到本次使用的广告账户，再验证。'),
        'session_busy':'等待当前专用窗口任务结束后，再继续这一步。',
    }
    return messages[code]


def diagnostic(error, stage, payload=None, *, write_state='none'):
    data = payload if isinstance(payload,dict) else {}
    if write_state not in ('none','unknown','confirmed'):
        raise ValueError('无法核实当前写入阶段。')
    if write_state=='none' and getattr(error, 'write_state', None) == 'unknown':
        write_state='unknown'
    raw = str(error or '')
    reason = _public_reason(error)
    kind=_session_context(error,stage,data)
    reported=getattr(error,'code','')
    reported=reported if isinstance(reported,str) and re.fullmatch(r'[a-z][a-z0-9_]{0,63}',reported) else ''
    session_code=_session_code(error,kind,stage) if write_state=='none' else ''
    api_category=getattr(error,'category',None)
    def ident(name):
        v = data.get(name)
        return v if isinstance(v,str) and ID.fullmatch(v) else ''

    if write_state != 'none':
        next_action, retry = 'reconcile',False
        if stage=='pause':
            code = 'pause_unconfirmed'
            recovery = '在工具箱刷新暂停回执，核对这条计划的实际投放状态。'
        elif stage=='roi':
            code = 'roi_unconfirmed'
            recovery = '核对这条计划当前 ROI 和官方操作日志，再刷新回执。'
        elif stage=='repair':
            code = 'save_unconfirmed'
            recovery = '核对原计划中的目标抖音号和素材，再读取保存回执。'
        else:
            code = 'receipt_unconfirmed'
            recovery = '在工具箱选择「核对回执」，按当前广告账户、商品和计划 ID 回读。'
    elif api_category in API_RECOVERY and api_category!='platform':
        code=api_category
        retry=code in ('service','rate_limit')
        next_action='retry_read' if retry and stage in READ_STAGES else 'check_workbench'
        recovery=API_RECOVERY[code][1]
    elif reported in HARD_RECOVERY:
        code,next_action,retry=reported,'check_workbench',False
        recovery=HARD_RECOVERY[code]
    elif getattr(error,'code','') in READ_RECOVERY:
        code=error.code
        next_action,retry=('retry_read' if stage in READ_STAGES else 'resume_batch' if stage=='draft' else 'check_workbench'),True
        recovery=READ_RECOVERY[code]
    elif stage in ('accounts','draft') and getattr(error,'code','') in PICKER_RECOVERY:
        code=error.code
        next_action,retry=('retry_read' if stage=='accounts' else 'resume_batch'),True
        recovery=PICKER_RECOVERY[code]
    elif session_code:
        code,next_action,retry=session_code,'check_workbench',True
        recovery=_session_recovery(code,kind)
    elif re.search(r'被用户|被接管|已切换、关闭|已取消|尚未读取',raw):
        code,next_action,retry='interrupted','retry_read' if stage in READ_STAGES else 'check_workbench',True
        recovery='准备好后继续未完成的商品，已完成行会保留。'
    elif re.search(r'完整|分页|未读全|截断|不完整|缺少完整|条数|尚未核实',raw) and stage in READ_STAGES:
        code,next_action,retry='incomplete_read','retry_read',True
        recovery='核对当前账户、列表筛选和分页总数，重读这款商品。'
    elif isinstance(error,(TimeoutError,ConnectionError)) or re.search(r'网络|连接中断|连接超时|timed out',raw,re.I):
        code,next_action,retry='connection','retry_read' if stage in READ_STAGES else 'check_workbench',True
        recovery='确认官方页面已加载，再继续当前步骤。'
    elif re.search(r'控件|缺少|按钮|未找到|选择器|搜索框|未提供|未能识别|未识别|无法识别|不可用|未能定位',raw):
        code,retry='official_control',True
        if stage in ('catalog','lookup','product_view'):
            next_action='retry_read'
            recovery='在工具箱重读当前范围。若页面仍缺少控件，可导入包含完整商品 ID 的商品表或计划明细。'
        elif stage in ('draft','publish'):
            next_action='resume_batch'
            recovery='在工具箱查看这款商品的草稿，核对所选号和设置后重新预览。'
        elif stage in READ_STAGES:
            next_action='retry_read'
            recovery='确认工具箱专用登录仍有效，重读未完成商品。'
        else:
            next_action='check_workbench'
            recovery='在工具箱重新核对这条计划的当前状态和专用登录。'
    elif stage=='draft':
        code,next_action,retry='draft_unverified','resume_batch',True
        recovery='核对这款的商品、抖音号、设置和草稿，再继续未发布商品。'
    elif stage in ('naming','import'):
        code,next_action,retry='invalid_input','check_settings',True
        recovery='修正提示中的输入，再重新预览。'
    else:
        code,next_action,retry='read_failed' if stage in READ_STAGES else 'needs_review','retry_read' if stage in READ_STAGES else 'check_workbench',True
        recovery='核对当前页面及账户后，重新读取。' if stage in READ_STAGES else '查看当前官方状态，核对设置后继续。'
    return {'code':code,'kind':kind,'stage':STAGES.get(stage,'核对千川操作'),'product_id':ident('product_id'),
            'plan_id':ident('plan_id'),'reason':reason,'recovery':recovery,'retryable':retry,
            'next_action':next_action,'write_state':write_state,'reported_code':reported,
            'evidence_level':'structured' if reported else 'recorded' if reason!='当前步骤未取得可核实的结果。' else 'unknown'}


def failure_response(error, stage, payload=None, *, write_state='none'):
    detail=diagnostic(error,stage,payload,write_state=write_state)
    return {'ok':False, 'error':detail['reason'], 'diagnostic':detail}
