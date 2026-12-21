"""Identity-checked pagination and selection for the official homepage-video picker."""
import re
import time
from urllib.parse import urlsplit
from qianchuan_step_progress import report_step


ID = r'[1-9][0-9]{5,19}'
VIDEO = re.compile(r'(?:视频|作品)\s*ID\s*[:：]\s*('+ID+r')(?=\s|$|[，,；;])',re.I)
PRODUCT = re.compile(r'(?:挂车)?商品\s*ID\s*[:：]\s*('+ID+r')(?=\s|$|[，,；;])',re.I)
AUTHOR = re.compile(r'(?:抖音号(?:\s*ID)?|作者\s*ID)\s*[:：]\s*([^\s，,；;]+)',re.I)
CAP = 500
PLAN_CAP = 3000


def _labels(text):
    # A post caption can quote IDs. Only exact metadata labels, alone or
    # arranged together in a single table cell, count as identity evidence.
    labels=[]
    for line in text.splitlines():
        rest=line.strip()
        for field in (VIDEO,PRODUCT,AUTHOR):
            rest=field.sub('',rest)
        if not rest.strip(' \t,，;；'):
            labels.append(line)
    return '\n'.join(labels)


def ids_in(text,links=()):
    result=set(VIDEO.findall(_labels(text)))
    for link in links:
        u=urlsplit(link or '')
        if u.scheme=='https' and u.netloc in ('www.douyin.com','douyin.com') and (m:=re.fullmatch(r'/video/('+ID+r')/?',u.path)):
            result.add(m[1])
    return result


def _single(values,label):
    if len(values)!=1:
        raise ValueError('素材行无法唯一核对'+label+'。')
    return next(iter(values))


def row_info(text,links,product,author,bound_product,bound_author):
    videos=ids_in(text,links)
    text=_labels(text)
    pid=_single(set(PRODUCT.findall(text)) or ({product} if bound_product else set()),'商品 ID')
    aid=_single(set(AUTHOR.findall(text)) or ({author} if bound_author else set()),'抖音号 ID')
    if aid!=author:
        raise ValueError('素材列表中的抖音号与请求不一致。')
    return _single(videos,'作品 ID'), pid==product


def read_all(picker,expected=None,choose=False):
    """Scan all pages once, or select identities from a preceding complete scan.

    Page rows contain (id, matches, enabled, selected). Each selectable identity
    must be witnessed again at the point of action and after the toggle.
    """
    if choose and expected is None:
        raise ValueError('勾选前必须已经完整核对可选作品。')
    seen,matching,pages=set(),set(),[]
    selected_seen=set()
    reporter=getattr(picker,'report',None)
    actor=dict(account_id=getattr(picker,'aid',''),account_name=getattr(picker,'account_name',''))
    page=picker.sample()
    if page['previous'] is True:
        raise ValueError('请从素材列表第一页开始。')
    total=page['total']
    if total < 1 or choose and len(expected)>CAP:
        raise ValueError('视频数量或账号素材上限不符。')
    while True:
        rows=page['rows']
        here=tuple(v for v,match,enabled,selected in rows)
        if (page['total']!=total or not rows or len(set(here))!=len(here) or
                seen.intersection(here) or len(seen)+len(rows)>total):
            raise ValueError('素材分页记录重复、缺失或总数发生变化。')
        seen.update(here)
        pages.append(here)
        if not choose:
            report_step(reporter,'reading_videos',**actor,loaded=len(seen),total=total,page=len(pages))
        for vid,match,enabled,selected in rows:
            if selected and (not match or not enabled):
                raise ValueError('选择器中已有本次范围之外的作品。')
            if not match or not enabled:
                continue
            matching.add(vid)
            if len(matching)>CAP:
                raise ValueError('同一商品与抖音号匹配的作品超过平台 500 条上限。')
            if choose:
                if vid not in expected:
                    raise ValueError('素材库已变化，取消本次勾选。')
                if not selected:
                    report_step(reporter,'selecting_video',**actor,current=len(matching),total=len(expected),
                                selected=len(selected_seen),page=len(pages))
                    picker.choose(vid,here)
                selected_seen.add(vid)
                report_step(reporter,'selecting_video',**actor,current=len(matching),total=len(expected),
                            selected=len(selected_seen),page=len(pages))
        if len(seen)==total:
            if page['next'] is True:
                raise ValueError('表尾总数与下一页状态不一致。')
            break
        if not page['next']:
            raise ValueError('缺少后续素材页或未能证明完整性。')
        report_step(reporter,'reading_videos' if not choose else 'selecting_video',**actor,
                    label='翻到下一页素材',loaded=len(seen),page=len(pages)+1)
        picker.move('下一页',here)
        page=picker.sample()
    if expected is not None and matching!=set(expected):
        raise ValueError('当前可选视频 ID 集合与之前核对的名单不同。')
    for prior in reversed(pages[:-1]):
        report_step(reporter,'verifying_videos',**actor,label='恢复素材列表并核对原顺序')
        picker.move('上一页',tuple(v for v,*_ in picker.sample()['rows']))
        if tuple(v for v,*_ in picker.sample()['rows'])!=prior:
            raise ValueError('回到第一页时素材顺序已变化。')
    return sorted(matching)


class NativeVideoPicker:
    def __init__(self,form,pid,aid,account_verified):
        self.form,self.pid,self.aid,self.account_verified=form,pid,aid,account_verified

    def _parts(self):
        f=self.form
        f._guard()
        f._main(self.pid)
        if not f._video_scope():
            raise ValueError('当前视频来源、筛选或排序发生变化。')
        seq=f._after('我的视频')
        marker=[i for i,(k,v,n) in enumerate(seq) if k==f.u.UIA_TextControlTypeId and re.fullmatch(r'已选择\s*\d+\s*[:：]',v)]
        if len(marker)!=1:
            raise ValueError('未找到当前视频选择器的勾选计数。')
        return seq[:marker[0]]

    def _details(self,row):
        f=self.form
        text='\n'.join(f._names(row,'Text')+f._names(row,'DataItem')+[row.CurrentName or ''])
        links=[f._value(el) for el in f._nodes(row,'Hyperlink')]
        return text,links

    def _page(self):
        f=self.form
        seq=self._parts()
        counts=[int(m[1].replace(',','')) for k,v,n in seq if k==f.u.UIA_TextControlTypeId and
                (m:=re.fullmatch(r'共\s*([\d,]+)\s*(?:条记录|个视频|条视频)',v))]
        total=_single(counts,'选择器总数')
        text_nodes={v for k,v,n in seq if k==f.u.UIA_TextControlTypeId}
        bound_product=any(re.fullmatch(r'当前(?:挂车)?商品\s*ID\s*[:：]\s*'+re.escape(self.pid),v) for v in text_nodes)
        bound_author=self.account_verified or any(re.fullmatch(r'当前抖音号(?:\s*ID)?\s*[:：]\s*'+re.escape(self.aid),v) for v in text_nodes)
        records={}
        for kind,name,check in seq:
            if kind!=f.u.UIA_CheckBoxControlTypeId or name in ('过滤不良素材','只看双佣金生效素材','全选'):
                continue
            # Only the smallest accessible row/card containing one checkbox and
            # one unique post ID can authorize interaction with that checkbox.
            ancestor=check
            for level in range(7):
                ancestor=f.api.RawViewWalker.GetParentElement(ancestor)
                if not ancestor or ancestor.CurrentControlType==f.u.UIA_DocumentControlTypeId:
                    break
                children=f._nodes(ancestor,'CheckBox')
                if len(children)>1:
                    break
                if len(children)!=1 or not f.api.CompareElements(children[0],check):
                    continue
                text,links=self._details(ancestor)
                if not ids_in(text,links):
                    continue
                try:
                    vid,match=row_info(text,links,self.pid,self.aid,bound_product,bound_author)
                except ValueError:
                    continue
                if vid in records:
                    raise ValueError('当前页作品 ID 重复，无法逐条勾选。')
                p=f._pattern(check,'Toggle')
                if not p or p.CurrentToggleState not in (0,1):
                    raise ValueError('作品勾选状态不可读取。')
                records[vid]=(match,bool(check.CurrentIsEnabled),bool(p.CurrentToggleState),check)
                break
        nav={}
        for label in ('上一页','下一页'):
            matches=[n for k,v,n in seq if v==label and k in (f.u.UIA_ButtonControlTypeId,f.u.UIA_ListItemControlTypeId)]
            if len(matches)>1:
                raise ValueError('素材分页控件不唯一。')
            nav[label]=matches[0] if matches else None
        return total,records,nav

    def sample(self):
        total,rows,nav=self._page()
        return dict(total=total,rows=[(v,*values[:3]) for v,values in rows.items()],
                    previous=bool(nav['上一页'].CurrentIsEnabled) if nav['上一页'] else None,
                    next=bool(nav['下一页'].CurrentIsEnabled) if nav['下一页'] else None)

    def move(self,label,previous):
        _,rows,nav=self._page()
        if tuple(rows)!=previous or not nav[label] or not nav[label].CurrentIsEnabled:
            raise ValueError('翻页前素材列表或分页控件已变化。')
        self.form._invoke(nav[label])
        stop=time.monotonic()+5
        while time.monotonic()<stop:
            keys=tuple(self._page()[1])
            if keys and keys!=previous:
                return
            time.sleep(.12)
        raise ValueError('素材页码未更新。')

    def choose(self,vid,expected_page):
        _,rows,_=self._page()
        if tuple(rows)!=expected_page or vid not in rows or rows[vid][:3]!=(True,True,False):
            raise ValueError('勾选前作品身份、权限或选中状态已变化。')
        self.form._pattern(rows[vid][3],'Toggle').Toggle()
        stop=time.monotonic()+4
        while time.monotonic()<stop:
            _,rows,_=self._page()
            if tuple(rows)!=expected_page or vid not in rows:
                raise ValueError('勾选后作品行身份无法核对。')
            if rows[vid][:3]==(True,True,True):
                return
            time.sleep(.12)
        raise ValueError('作品行未回显为已选。')

