"""Append one authorized Douyin handle and its product videos to an existing plan.

prepare stages changes only. confirm accepts a service-owned proof and calls
before_invoke immediately before the single save attempt. For a lost receipt,
inspect_saved reopens the same plan from the official plan list to read it back.
"""
import copy
import re
import sys
import threading
from contextlib import contextmanager
from urllib.parse import parse_qs, urlsplit

from doudian_workbench import _UI, _workbench_handles
from qianchuan_workbench_form import DraftWindow, _AUTHOR_HEADER, _PID, _one, _wait
from qianchuan_workbench_roi import _LogWindow
from qianchuan_workbench_video import CAP, PLAN_CAP

_LOCK = threading.Lock()
_KEYS = ('advertiser_id','plan_id','product_id','source_account_id','target_account_id')
_HELP = '请在抖店工作台「千川乘方 → 商品 → 计划视图」显示目标计划，或打开该计划的「编辑」页面。'
_EDITOR_TITLES = {'编辑商品乘方','编辑商品乘方计划','修改商品乘方计划','商品乘方计划编辑'}
_EMPTY = {'videos':[],'images':[],'posts':[],'titles':[]}
_PLAN_STATES = {'投放中':'active','计划投放中':'active','已暂停':'paused','计划暂停':'paused','暂停中':'paused','计划已暂停':'paused'}


def _identity(payload):
    if not isinstance(payload,dict):
        raise ValueError('现有计划补号请求无效。')
    raw = dict(payload)
    if not raw.get('advertiser_id'):
        raw['advertiser_id']=raw.get('account_id') or raw.get('expected_account_id')
    result = {k:str(raw.get(k) or '') for k in _KEYS}
    if any(not _PID.fullmatch(result[k]) for k in _KEYS[:3]):
        raise ValueError('请提供广告账户、计划和商品的完整 ID。')
    if (any(not re.fullmatch(r'[\w.\-]{1,80}',result[k]) for k in _KEYS[3:]) or
            result['source_account_id']==result['target_account_id']):
        raise ValueError('原抖音号与待补抖音号须为两个不同的完整抖音号。')
    return result


def _edit_url(url, ident):
    parsed=urlsplit(url or '')
    if parsed.scheme!='https' or parsed.netloc!='qianchuan.jinritemai.com':
        return False
    if parsed.path.rstrip('/') not in ('/overall-prom','/edit-ad/overall-product',
                                        '/overall-product/edit','/create-ad/overall-product'):
        return False
    query=parse_qs(parsed.query,keep_blank_values=True)
    frag=parse_qs(parsed.fragment.lstrip('?'),keep_blank_values=True)
    def values(names):
        return [s for q in (query,frag) for n in names for s in q.get(n,[])]
    for mapping in (query,frag):
        if any(re.search(r'copy|clone|draft|template',k,re.I) for k in mapping):
            return False
        if any(v.lower() in ('copy','clone','create','new','duplicate','draft') for vv in mapping.values() for v in vv):
            return False
    return (values(('aavid','advertiser_id'))==[ident['advertiser_id']] and
            values(('adId','ad_id','planId','plan_id'))==[ident['plan_id']])


def _editor_labels(doc_name,words,buttons,plan):
    labels={w.replace(' ','') for w in words}
    named=bool(_EDITOR_TITLES.intersection(set(words)|{doc_name})) or (
        '商品乘方' in words and ('编辑计划' in words or doc_name=='编辑计划'))
    observed={re.split('[:：]',v)[-1] for v in labels if re.fullmatch(r'计划ID[:：]\d+',v,re.I)}
    for i,word in enumerate(words[:-1]):
        if word.replace(' ','').rstrip('：:').lower()=='计划id' and _PID.fullmatch(words[i+1]):
            observed.add(words[i+1])
    excluded={'恢复上次草稿','检测到未提交的草稿','编辑ROI目标','复制商品乘方计划','新建商品乘方'}
    return (named and observed=={plan} and buttons.count('保存修改')==1 and
            not set(buttons).intersection({'发布计划','创建计划','复制计划并创建'}) and
            not excluded.intersection(set(words)|{doc_name}))


def _changes(before,ident,available):
    pid,src,dst=(ident[k] for k in ('product_id','source_account_id','target_account_id'))
    if (not isinstance(before,dict) or before.get('state') not in ('active','paused') or
            not before.get('settings') or pid not in before.get('products',{})):
        raise ValueError('未能核对原计划的投放状态、设置或指定商品。')
    actors=before['products'][pid]
    if src not in actors:
        raise ValueError('指定原抖音号未在该商品的现有计划中核实。')
    if (not isinstance(available,list) or len(set(available))!=len(available) or
            any(not isinstance(v,str) or not _PID.fullmatch(v) for v in available)):
        raise ValueError('目标号的主页作品身份或总数不完整。')
    expected=copy.deepcopy(before)
    item=expected['products'][pid].setdefault(dst,copy.deepcopy(_EMPTY))
    old=set(item['videos'])
    added=sorted(set(available)-old)
    item['videos']=sorted(old.union(added))
    if len(item['videos'])+len(item['images'])+len(item['posts'])>CAP:
        raise ValueError('追加后的单商品账号素材超过 500 条。')
    total=sum(len(row[k]) for rows in expected['products'].values() for row in rows.values()
              for k in ('videos','images','posts'))
    if total>PLAN_CAP:
        raise ValueError('追加后计划素材超过 3000 条。')
    return expected,added


def _reply(status,message,confirmed=False):
    return {'status':status,'message':message,'confirmed':confirmed}


class ExistingEditor:
    def __init__(self, native_factory):
        self.native_factory=native_factory

    def has_open_editor(self,request):
        ident=_identity(request)
        try:
            native=self.native_factory(ident,'current')
            return native._main(ident['product_id']) is not None
        except (ValueError,RuntimeError,OSError):
            return False

    def is_same_preview(self,request,proof):
        try:
            ident=_identity(request)
            if (not isinstance(proof,dict) or proof.get('ready') is not True or
                    any(proof.get(k)!=ident[k] for k in _KEYS)):
                return False
            native=self.native_factory(ident,'current')
            return native.signature()==proof.get('editor') and native._main(ident['product_id']) is not None
        except (ValueError,RuntimeError,OSError):
            return False

    def prepare(self,request):
        ident=_identity(request)
        proof=dict(ident,ready=False,no_changes=False,already_present=False,added_video_ids=[],video_count=None)
        try:
            native=self.native_factory(ident,'enter')
            if not native.clean_origin():
                raise ValueError('已打开的计划编辑页可能含其他未保存修改。请先完成或退出该页，再从计划列表核对。')
            document=native.signature()
            before=native.snapshot()
            pid,src,dst=(ident[k] for k in ('product_id','source_account_id','target_account_id'))
            if before.get('state') not in ('active','paused') or src not in before.get('products',{}).get(pid,{}):
                raise ValueError('当前计划投放状态或该商品的原抖音号与请求不同。')
            actors=before['products'][pid]
            present=dst in actors
            proof.update(before=before,already_present=present,editor=document)
            if not present:
                native.append_author(pid,dst,set(actors))
            # Re-read immediately after linking an account: native defaults must
            # not change other products, accounts, materials, ROI, budget or dates.
            post_link,_=_changes(before,ident,[])
            if native.snapshot()!=post_link:
                raise ValueError('补号后页面自动改变了其它计划设置，不能保存。')
            available=native.target_library(pid,dst)
            expected,added=_changes(before,ident,available)
            proof.update(after=expected,available_video_ids=sorted(available),video_count=len(available),
                         added_video_ids=added,no_changes=present and not added)
            if added:
                native.append_videos(pid,dst,available,expected['products'][pid][dst]['videos'])
            if native.signature()!=document or native.snapshot()!=expected:
                raise ValueError('编辑页再次回读时，商品、各号素材或计划原设置与预览不一致。')
            if proof['no_changes']:
                proof['message']='该计划已包含目标抖音号及全部可选同商品主页视频。'
            else:
                proof.update(ready=True,message='已核对未保存的修改。'+
                             ('目标号没有可选同商品视频，只追加抖音号。' if not available else f'本次追加 {len(added)} 个作品。'))
        except (ValueError,RuntimeError,OSError) as err:
            proof.update(ready=False,no_changes=False,message=str(err)+' 请检查未保存的编辑页。')
        return proof

    def _proof(self,request,proof):
        ident=_identity(request)
        if not isinstance(proof,dict) or any(ident[k]!=proof.get(k) for k in _KEYS):
            raise ValueError('补号请求与原预览身份不一致。')
        expected,added=_changes(proof.get('before'),ident,proof.get('available_video_ids'))
        orig=proof['before']['products'][ident['product_id']]
        present=ident['target_account_id'] in orig
        if (expected!=proof.get('after') or added!=proof.get('added_video_ids') or
                proof.get('already_present') is not present or proof.get('video_count')!=len(proof['available_video_ids']) or
                proof.get('no_changes') is not (present and not added)):
            raise ValueError('原预览的追加范围或作品证据不一致。')
        return ident,expected

    def confirm(self,request,proof,before_invoke):
        try:
            ident,expected=self._proof(request,proof)
            if proof['no_changes']:
                return self.inspect_saved(request,proof)
            if proof.get('ready') is not True or not callable(before_invoke):
                raise ValueError('当前预览不能保存，请重新核对。')
            native=self.native_factory(ident,'current')
            if native.signature()!=proof['editor'] or native.snapshot()!=expected:
                raise ValueError('未保存编辑页已切换，或当前数据与预览不符。')
            if sorted(native.target_library(ident['product_id'],ident['target_account_id']))!=proof['available_video_ids']:
                raise ValueError('目标号现在可选的作品 ID 已变化，请重新准备。')
            if native.signature()!=proof['editor'] or native.snapshot()!=expected:
                raise ValueError('保存前最终回读与原预览不符。')
            control=native.save_button()
        except (ValueError,RuntimeError,OSError,KeyError) as err:
            return _reply('changed',str(err))
        # If persistence fails, no save is attempted. After Invoke starts,
        # any error is an uncertain delivery and must never trigger a retry.
        before_invoke()
        try:
            native.save(control)
        except Exception:
            return _reply('review','已尝试保存，后台回执未明确，请从计划列表重新核对。')
        return self.inspect_saved(request,proof)

    def inspect_saved(self,request,proof):
        try:
            ident,expected=self._proof(request,proof)
            native=self.native_factory(ident,'fresh_read')
            if native.snapshot()==expected:
                return _reply('already_present' if proof['no_changes'] else 'saved',
                              '已从正式计划列表重新打开该计划，核对了原设置、账号和逐条作品 ID。',True)
            return _reply('review','重新打开的正式计划与目标快照不一致，保存结果待核对。')
        except (ValueError,RuntimeError,OSError,KeyError) as err:
            return _reply('review',str(err))


class _NativeEditor(_UI):
    # Reuse read-only accessors and bounded picker operations only. This class
    # does not inherit creation, publication, pause or bidder mutation methods.
    _seq=DraftWindow._seq
    _words=DraftWindow._words
    _after=DraftWindow._after
    _field=DraftWindow._field
    _read_fields=DraftWindow._read_fields
    _read_accounts=DraftWindow._read_accounts
    _check=DraftWindow._check
    _option_control=DraftWindow._option_control
    _adjacent_option=DraftWindow._adjacent_option
    _optional_value=DraftWindow._optional_value
    _timing=DraftWindow._timing
    _material_account=DraftWindow._material_account
    _video_scope=DraftWindow._video_scope
    _video_probe=DraftWindow._video_probe
    _exit_materials=DraftWindow._exit_materials
    _cancel_materials=DraftWindow._cancel_materials

    def __init__(self,ident,mode):
        self.ident,self.mode=ident,mode
        self.focused_product=ident['product_id']
        super().__init__()

    def _editor(self,doc):
        if not _edit_url(self._value(doc),self.ident):
            return False
        words=[v.strip() for v in self._names(doc,'Text')]
        if _editor_labels(doc.CurrentName,words,self._names(doc,'Button'),self.ident['plan_id']):
            return True
        for label in ('计划信息','当前计划信息'):
            groups=self._nodes(doc,'Group',label)
            if len(groups)!=1:
                continue
            scoped=[v.strip() for v in self._names(groups[0],'Text')]
            # A bare ID label is acceptable only in the plan information group.
            for i,v in enumerate(scoped):
                if m:=re.fullmatch(r'ID\s*[:：]\s*([1-9]\d{5,19})',v,re.I):
                    words.append('计划ID：'+m[1])
                elif v.replace(' ','') in ('ID：','ID:') and i+1<len(scoped) and _PID.fullmatch(scoped[i+1]):
                    words.append('计划ID：'+scoped[i+1])
        return _editor_labels(doc.CurrentName,words,self._names(doc,'Button'),self.ident['plan_id'])

    def _open_matches(self):
        matches=[]
        for handle in _workbench_handles():
            for doc in self._nodes(self.api.ElementFromHandle(handle),'Document'):
                if self._editor(doc):
                    matches.append((handle,doc))
        return matches

    def _document(self):
        self.opened_from_list=False
        found=self._open_matches()
        if found:
            if self.mode=='fresh_read':
                raise ValueError('仍有编辑页处于打开状态。请先回到计划列表，再读取持久结果。')
            self.handle,doc=_one(found,'原计划编辑页')
            return doc
        if self.mode=='current':
            raise ValueError('预览时的原计划编辑页没有打开。'+_HELP)
        listing=_LogWindow(self.ident['plan_id'])
        q=listing._query(listing.doc)
        if (q.get('aavid')!=[self.ident['advertiser_id']] or q.get('adId') or
                set(listing._names(listing.doc,'Button')) & {'保存修改','恢复草稿','确定','确认修改'}):
            raise ValueError('请返回指定广告账户的普通计划列表。')
        row=self._listed_row(listing)
        row_words={v.strip() for v in listing._names(row,'Text')}
        if len(row_words.intersection(_PLAN_STATES))!=1:
            raise ValueError('计划行未能唯一核对为投放中或已暂停。')
        ops=[]
        for cell in listing._nodes(row,'DataItem'):
            if not {'编辑','日志','删除'}<=set(listing._names(cell,'Text')):
                continue
            ops.extend(listing._nodes(cell,'Text','编辑'))
        buttons=listing._nodes(row,'Button','编辑计划')
        if len(buttons)==1:
            listing._invoke(buttons[0])
        elif not buttons:
            listing._click_text(_one(ops,'该计划行的编辑入口'))
        else:
            raise ValueError('该计划行编辑入口不唯一。')
        found=_wait(self._open_matches,'未识别该计划独立的商品乘方编辑页。'+_HELP,8)
        self.handle,doc=_one(found,'从指定计划行打开的编辑页')
        self.opened_from_list=True
        return doc

    def _listed_row(self,listing):
        plan=self.ident['plan_id']
        if listing._nodes(listing.doc,'Text','ID：'+plan):
            return listing._row()
        field=listing._search_field()
        if field is None:
            raise ValueError('目标计划不在当前页，且官方计划 ID 搜索框不可用。')
        listing.search_before=listing._value(field) or ''
        listing.last_query=plan
        try:
            if not listing._search(field,plan):
                raise ValueError('工作台未接受精确计划 ID 搜索。')
            _wait(lambda:listing._nodes(listing.doc,'Text','ID：'+plan),'当前账户未查询到指定计划 ID。')
            return listing._row()
        except Exception:
            listing.restore_search()
            raise

    def clean_origin(self):
        self._guard()
        words=set(self._words())
        if {'有未保存的修改','检测到未保存修改','未保存','草稿已恢复'}.intersection(words):
            return False
        node=_one(self._nodes(self.doc,'Button','保存修改'),'原计划保存修改按钮')
        return bool(self.opened_from_list or not node.CurrentIsEnabled or
                    {'当前没有未保存的修改','无未保存修改'}.intersection(words))

    def _guard(self):
        if not self._editor(self.doc):
            raise ValueError('当前编辑页的广告账户、计划 ID 或编辑模式已变更。')

    def signature(self):
        self._guard()
        rid=self.doc.GetRuntimeId()
        if not rid:
            raise ValueError('无法绑定本次编辑页面实例。')
        return [int(self.handle),int(self.doc.CurrentProcessId),*[int(x) for x in rid]]

    def _product_rows(self):
        self._guard()
        result={}
        for cell in self._nodes(self.doc,'DataItem'):
            m=re.search(r'(?:\s|^)ID\s*[:：]\s*([1-9]\d{5,19})(?=\s|$)',cell.CurrentName or '')
            if not m:
                continue
            row=self.api.ControlViewWalker.GetParentElement(cell)
            cells=self._nodes(row,'DataItem') if row else []
            if not cells or not self.api.CompareElements(cells[0],cell) or not self._nodes(row,'Button','添加自选素材'):
                continue
            if m[1] in result:
                raise ValueError('计划内的商品表出现重复 ID。')
            result[m[1]]=row
        totals=[int(m[1]) for v in self._words() if (m:=re.fullmatch(r'已添加：(\d+)/30',v))]
        # The primary product count precedes any nested modal title counts.
        if not totals or not result or len(result)!=totals[0]:
            raise ValueError('原计划商品表未完整显示，不能核对跨商品影响。')
        return result

    def _main(self,pid):
        rows=self._product_rows()
        if pid not in rows:
            raise ValueError('当前编辑计划未包含指定商品。')
        self.focused_product=pid
        return rows[pid]

    def _pick_button(self,label,prefix=None):
        if label=='添加自选素材' and prefix is None:
            row=self._main(self.focused_product)
            return self._invoke(_one(self._nodes(row,'Button',label),'本商品的自选素材按钮'))
        if label not in ('取消','确定','添加视频') or not prefix:
            raise ValueError('编辑操作不在目标素材或账号选择器范围内。')
        return DraftWindow._pick_button(self,label,prefix)

    def _account_picker(self,pid):
        row=self._main(pid)
        if _AUTHOR_HEADER not in self._words():
            actions=[e for e in self._nodes(row,'Button') if e.CurrentName in
                     ('管理抖音号','管理手动添加抖音号','手动添加抖音号','添加抖音号')]
            self._invoke(_one(actions,'目标商品的抖音号管理按钮'))
            _wait(lambda:_AUTHOR_HEADER in self._words(),'未打开原计划的商品账号面板。')
        return self._read_accounts(pid)

    def _close_authors(self,confirm=False):
        self._pick_button('确定' if confirm else '取消','当前商品已选：')
        _wait(lambda:_AUTHOR_HEADER not in self._words(),'未从账号面板返回原计划编辑页。')

    def _roster(self,pid):
        entries,complete=self._account_picker(pid)
        self._close_authors()
        if not complete:
            raise ValueError('原计划账号列表、授权行或已选总数未完整核对。')
        return [r for r,e in entries if r['selected']]

    def _assets(self):
        seq=self._after('添加自选素材')
        words=[v for k,v,n in seq if k==self.u.UIA_TextControlTypeId]
        if '素材' not in words or '标题' not in words or '素材预览' not in words:
            raise ValueError('现有商品素材面板的分区不明确。')
        begin,end=words.index('素材'),words.index('标题')
        body=words[begin+1:end]
        result={}
        for field,label,tag in [('videos','视频','(?:作品|视频)'),('images','图片','图片'),('posts','图文','图文')]:
            count=[int(m[1]) for v in body if (m:=re.fullmatch(label+r'\s*\((\d+)\)',v))]
            if not count and field!='videos':
                result[field]=[]
                continue
            count=_one(count,'原有'+label+'数')
            ids={m[1] for v in body if (m:=re.fullmatch(tag+r'\s*ID\s*[:：]\s*([1-9]\d{5,19})',v,re.I))}
            if field=='videos':
                from qianchuan_workbench_video import ids_in
                first=next(i for i,(k,v,n) in enumerate(seq) if k==self.u.UIA_TextControlTypeId and v=='标题')
                ids|=ids_in('\n'.join(body),[self._value(el) for k,v,el in seq[:first] if k==self.u.UIA_HyperlinkControlTypeId])
            if len(ids)!=count:
                raise ValueError('原有'+label+'无法按每个素材的完整 ID 核对。')
            result[field]=sorted(ids)
        title_words=words[end+1:words.index('素材预览')]
        matched=[int(m[1]) for v in title_words if (m:=re.fullmatch(r'已添加：(\d+)/30',v))]
        titles=[m[1] for v in title_words if (m:=re.fullmatch(r'(?:标题文案|素材标题)[:：]\s*(.+)',v))]
        if len(titles)!=_one(matched,'原有标题数'):
            raise ValueError('原计划的素材标题无法逐条核实。')
        result['titles']=sorted(titles)
        totals=[int(m[1]) for v in body if (m:=re.fullmatch(r'已添加：(\d+)',v))]
        if sum(len(result[k]) for k in ('videos','images','posts'))!=_one(totals,'本账号自选素材总数'):
            raise ValueError('当前账号的素材分项与总数不一致。')
        return result

    def _material_ids(self):
        return self._assets()['videos']

    def _settings(self):
        fields=self._read_fields()
        if not fields.get('plan_name') or any(not re.fullmatch(r'[0-9]+(?:\.[0-9]+)?',fields[k]) for k in ('budget','roi')):
            raise ValueError('原计划的名称、预算或 ROI 无法完整读取。')
        mode=self._timing()
        if mode not in ('long','range'):
            raise ValueError('投放日期模式无法核实。')
        if mode=='range':
            dates=[self._field('Edit',label)[1].CurrentValue for label in ('请选择开始日期','请选择结束日期')]
            if any(not re.fullmatch(r'\d{4}[-/]\d\d[-/]\d\d(?:\s+\d\d:\d\d(?::\d\d)?)?',v or '') for v in dates):
                raise ValueError('自定义投放日期没有完整显示。')
        else:
            dates=[]
        flags={}
        for el in self._nodes(self.doc,'CheckBox'):
            if not el.CurrentName:
                continue
            if el.CurrentName in flags:
                raise ValueError('计划设置中的同名开关不唯一。')
            flags[el.CurrentName]=self._check(el.CurrentName)
        if not {'联盟合作达人自动投','含达人佣金出价','开启智能防停投'}<=flags.keys():
            raise ValueError('无法读取原计划的联投、含佣及预算追加开关。')
        # Preserve the read-only text of ancillary creative/marketing benefits,
        # including AIGC/coupon switches which Chromium may expose only as Text.
        sections={}
        for label in ('素材创意','增值权益'):
            group=_one(self._nodes(self.doc,'Group',label),'原计划'+label+'设置')
            sections[label]=[s.strip() for s in self._names(group,'Text') if s.strip()]
        benefits={key:self._optional_value(key) for key in ('smart_coupon','aigc_creative')}
        return dict(fields,timing=mode,dates=dates,switches=flags,sections=sections,benefits=benefits)

    def _state(self):
        words=self._words()
        states=set()
        for i,word in enumerate(words):
            match=re.fullmatch(r'(?:计划状态|投放状态)\s*[:：]\s*(.+)',word)
            if match and match[1] in _PLAN_STATES: states.add(_PLAN_STATES[match[1]])
            if word.rstrip('：:') in ('计划状态','投放状态') and i+1<len(words) and words[i+1] in _PLAN_STATES:
                states.add(_PLAN_STATES[words[i+1]])
        return _one(list(states),'正式计划的投放状态')

    def snapshot(self):
        self._guard()
        if {_AUTHOR_HEADER,'添加自选素材','我的视频'}.intersection(self._words()):
            raise ValueError('编辑页有未结束的账号或素材选择框，请先回到主表单。')
        settings=self._settings()
        state=self._state()
        products={}
        for pid in self._product_rows():
            actors=self._roster(pid)
            materials={}
            for actor in actors:
                self._material_account(pid,actor,actors,library=False)
                try:
                    if not self._active_verified:
                        raise ValueError('当前素材标签未明确回显抖音号，不能证明原计划各账号素材不变。')
                    materials[actor['id']]=self._assets()
                finally:
                    self._exit_materials()
            row=self._main(pid)
            totals=[(int(m[1]),int(m[2])) for v in self._names(row,'DataItem')
                    if (m:=re.fullmatch(r'共\s*(\d+)\s*条自选素材\s*(\d+)\s*条标题\s*添加自选素材',v.strip()))]
            total,titles=_one(totals,'原计划商品主表的素材总数')
            if (total!=sum(len(a[k]) for a in materials.values() for k in ('videos','posts','images')) or
                    titles!=sum(len(a['titles']) for a in materials.values())):
                raise ValueError('账号分项与现有计划商品主表中的素材总数不一致。')
            products[pid]=materials
        if self._settings()!=settings or self._state()!=state or set(self._product_rows())!=set(products):
            raise ValueError('读取现有计划期间，商品或设置发生变化。')
        return dict(settings=settings,state=state,products=products)

    def append_author(self,pid,target,previous):
        entries,complete=self._account_picker(pid)
        try:
            if not complete or {a['id'] for a,e in entries if a['selected']}!=previous:
                raise ValueError('勾选前原抖音号名单发生变化。')
            info,cell=_one([(a,e) for a,e in entries if a['id']==target and a['eligible'] and not a['selected']],
                           '本商品已经授权的目标抖音号')
            self._invoke(cell)
            def reflected():
                rows,complete=self._read_accounts(pid)
                return complete and {a['id'] for a,e in rows if a['selected']}==previous|{target}
            _wait(reflected,'未回读到新增账号及完整原账号名单。')
            self._close_authors(True)
        except Exception:
            if _AUTHOR_HEADER in self._words(): self._close_authors()
            raise

    def _target_picker(self,pid,target):
        actors=self._roster(pid)
        actor=_one([a for a in actors if a['id']==target and a['eligible']],'本商品目标授权号')
        self._material_account(pid,actor,actors)
        return actor

    def target_library(self,pid,target):
        try:
            actor=self._target_picker(pid,target)
            observed=self._video_probe(actor,False)
            self._exit_materials()
            return observed['video_ids']
        except Exception:
            self._cancel_materials()
            raise

    def append_videos(self,pid,target,available,expected):
        try:
            actor=self._target_picker(pid,target)
            self._video_probe(actor,True,expected=available)
            if self._material_ids()!=expected:
                raise ValueError('新增后原有及新增作品 ID 的并集未能在目标号素材面板中回读。')
            self._exit_materials(confirm=True)
        except Exception:
            self._cancel_materials()
            raise

    def save_button(self):
        self._guard()
        if {_AUTHOR_HEADER,'添加自选素材','我的视频'}.intersection(self._words()):
            raise ValueError('当前仍有未确认选择器。')
        node=_one(self._nodes(self.doc,'Button','保存修改'),'现有计划保存修改入口')
        if not node.CurrentIsEnabled or not self._pattern(node,'Invoke'):
            raise ValueError('该计划的保存修改按钮尚不可用。')
        return node

    def save(self,node):
        if not self.api.CompareElements(self.save_button(),node):
            raise ValueError('储存前编辑控件发生变化。')
        self._invoke(node)


@contextmanager
def open_existing_editor(request):
    identity=_identity(request)
    if sys.platform!='win32':
        raise ValueError('补充现有计划抖音号需要 Windows 抖店工作台。')
    if not _LOCK.acquire(blocking=False):
        raise ValueError('正在核对另一项现有计划，请稍后重试。')
    try:
        from qianchuan_owned_surface import owned_page
        from qianchuan_web_repair import existing_editor
        page=owned_page()
        if page is None:
            raise ValueError('补号需要工具箱自己的千川后台会话，请完成专用登录。')
        yield existing_editor(page)
    finally:
        _LOCK.release()


def inspect_saved(request,proof):
    """Authenticate a server-backed reopening from the normal list. Never saves."""
    with open_existing_editor(request) as session:
        return session.inspect_saved(request,proof)

