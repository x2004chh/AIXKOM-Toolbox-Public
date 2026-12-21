"""Match merchant-visible plan receipts and pause only the identified plan in its own row."""
import json
import re
import time
import uuid
from contextlib import contextmanager

from qianchuan_dedicated import PLANS, _qc
from qianchuan_web_accounts import LAYER_ACTIVE_JS
from qianchuan_web_repair import DOMEditor
from qianchuan_web_plans import TABLES_JS, _View, IncompleteProductResult, UnverifiedPlanScope, read_plan_relations
from qianchuan_workbench_receipt import _creation_time, _new_named_row, _preflight_matches


_ROWS=r"""a=>{
  const url=new URL(location.href),q=url.searchParams,h=new URLSearchParams(url.hash.slice(2));
  const identity=/^(?:aavid|advertiser_?id|ad_?id|plan_?id|promotion_?id)$/i;
  if(url.origin!=='https://qianchuan.jinritemai.com'||url.pathname.replace(/\/$/,'')!=='/overall-prom'||
     q.getAll('aavid').length!==1||q.get('aavid')!==a.account||
     [...q.keys()].some(k=>k!=='aavid'&&identity.test(k))||
     url.hash&&(!url.hash.startsWith('#?')||h.getAll('overallPromViewTab').join(',')!=='plan'||[...h.keys()].some(k=>identity.test(k))))
    throw Error('回执页的账户或计划视图已变。');
  const visible=e=>e.getClientRects().length&&!e.closest('[hidden],[aria-hidden=true],[inert]')&&getComputedStyle(e).visibility!=='hidden';
  const all=(r,s)=>Array.from(r.querySelectorAll(s)).filter(visible);
  const text=e=>(e.innerText||'').trim().replace(/\s+/g,' ');
  const name=e=>(e.getAttribute('aria-label')||e.title||text(e)).trim();
  const unique=xs=>[...new Set(xs)];
  const layerSelector='.aurora-qc-modal,.ovui-modal,.ant-modal,[role=dialog],dialog[open],[aria-modal=true]';
  const nativeLayer='.aurora-qc-modal,.ovui-modal,.ant-modal';
  const layers=()=>unique([...document.querySelectorAll(layerSelector)].map(el=>
    el.closest(nativeLayer)||el.querySelector(nativeLayer)||el.closest('[role=dialog],dialog[open]')||el));
  const activeLayer="""+LAYER_ACTIVE_JS+r""";
  const active=layers().filter(el=>visible(el)&&activeLayer(el));
  const checkingPause=['pause_result','confirm_pause','recheck_pause'].includes(a.op);
  if(active.length&&!checkingPause)throw Error('专用回执页有尚待核对的弹窗。');
  const selected=(wanted,peer)=>{
    const matched=all(document,'[role=tablist]').filter(g=>all(g,'[role=tab]').some(t=>text(t)===peer)&&
      all(g,'[role=tab]').some(t=>text(t)===wanted&&t.getAttribute('aria-selected')==='true'));
    return matched.length===1;
  };
  if(!selected('商品','直播')||!selected('计划视图','商品视图'))throw Error('回执页尚未选中商品及计划视图。');
  if(a.pid&&h.has('searchValue')&&(h.getAll('searchValue').join(',')!==a.pid||h.getAll('searchOption').join(',')!=='3'))
    throw Error('回执页的商品筛选已改变。');
  if(a.op==='read_restart'){
    const claim=window[Symbol.for('aixkom.merchant.pause')];
    const products=['product_id','product_ids','productId','productIds'].flatMap(key=>[...q.getAll(key),...h.getAll(key)]).filter(Boolean);
    if(!a.pid || products.some(id=>id!==a.pid) || claim&&!claim.completed)
      throw Error('回执页的商品或暂停动作仍待核对，未重新打开页面。');
    if(all(document,'input[type=password],input[autocomplete=one-time-code],[role=alertdialog]').length||
       all(document,'[role=alert],.ovui-message--error,.aurora-qc-message-notice-error,.oc-msg-error').some(n=>
         !n.closest('table,[role=table]')&&/登录|网络异常|网络错误|服务繁忙|请求频繁|无权限/.test(text(n))))
      throw Error('回执页出现登录、服务异常或其他确认提示，未重新打开页面。');
    return true;
  }
""" + TABLES_JS + r"""
  const heading=['计划','计划名称','计划信息','计划名称/ID'],status=['投放状态','计划状态','状态'];
  const plans=tables(document).filter(t=>t.headers.some(k=>heading.includes(k))&&t.headers.some(k=>status.includes(k)));
  if(!plans.length&&a.op==='read'&&a.direct_probe===true)return [];
  if(plans.length!==1)throw Error('未能识别唯一的官方计划及投放状态表。');
  const table=plans[0],ii=table.headers.findIndex(k=>heading.includes(k)),si=table.headers.findIndex(k=>status.includes(k));
  const eligible=e=>!e.disabled&&e.getAttribute('aria-disabled')!=='true';
  const hits=[];
  for(const {r,c} of table.rows){
    if(c.length!==table.headers.length)continue;
    const cell=c[ii],stateCell=c[si];
    const ident=text(cell).match(/^(.+?)\s+(?:计划\s*)?ID\s*[:：]\s*([1-9]\d{5,19})(?=\s|$)/i);
    if(!ident||ident[1]!==a.name||(a.id&&a.id!==ident[2]))continue;
    const rowWords=unique([r,...all(r,'span,a,p,div,button,td,[role=cell],[role=gridcell]')].flatMap(n=>(n.innerText||'').split(/\n+/).map(s=>s.trim()).filter(Boolean)));
    const words=unique((stateCell.innerText||'').split(/\s+/).filter(Boolean));
    const explicit=all(r,'button,[role=button]').filter(e=>eligible(e)&&name(e)==='暂停计划');
    // The native delivery switch sits next to the plan's name. Other row switches can govern unrelated features.
    const deliverySwitches=unique([...all(stateCell,'[role=switch]'),...all(cell,'[class^="switchWrap-"] [role=switch],[class*=" switchWrap-"] [role=switch]')]);
    const switches=deliverySwitches.filter(e=>eligible(e)&&e.getAttribute('aria-checked')==='true');
    const controls=explicit.length?explicit:switches;
    const switchOff=deliverySwitches.length===1&&deliverySwitches[0].getAttribute('aria-checked')==='false';
    const paused=words.some(w=>['已暂停','计划暂停','计划已暂停','已关闭','计划已关闭','暂停投放','投放关闭'].includes(w));
    const live=words.some(w=>['投放中','投放开启'].includes(w))||
      !paused&&controls.length===1&&words.some(w=>['待投放','审核中','计划审核中','新建审核中','修改审核中'].includes(w));
    const state=live===paused||paused&&deliverySwitches.length&&!switchOff?'unknown':live?'active':'paused';
    const protectedWords=rowWords.filter(w=>/^(?:已选主页视频|所选抖音号\s*ID|商品\s*ID|(?:计划)?创建时间)\s*[：:]/.test(w)).sort();
    hits.push({id:ident[2],state,words:rowWords,control:controls.length===1,button:controls[0],node:r,protectedWords,
      hasSwitch:!!deliverySwitches.length,switchOff,
      signature:JSON.stringify([ident[1],ident[2],state,words,protectedWords,explicit.length?'button':'switch'])});
  }
  const key=Symbol.for('aixkom.merchant.pause');
  const hit=hits.length===1&&hits[0];
  const publicRow=({button,node,protectedWords,hasSwitch,switchOff,...rest})=>rest;
  const filter=JSON.stringify([h.getAll('searchOption'),h.getAll('searchValue')]);
  if(a.op==='pause'){
    if(!hit||!a.id||hit.id!==a.id||hit.state!=='active'||!hit.control||hit.signature!==a.signature||
       !a.token||!a.product||!a.actors?.length||window[key]&&!window[key].completed)
      throw Error('暂停前计划、投放状态、素材或投放开关已改变。');
    window[key]={token:a.token,account:a.account,id:a.id,name:a.name,product:a.product,actors:JSON.stringify(a.actors),
      doc:document,filter,row:hit.node,hasSwitch:hit.hasSwitch,fields:JSON.stringify(hit.protectedWords),before:new Set(layers()),confirmed:false,panel:null};
    hit.button.click();return true;
  }
  if(checkingPause){
    const claim=window[key];
    if(a.op==='recheck_pause'&&!claim?.completed)return null;
    if(!claim||claim.token!==a.token||claim.id!==a.id||claim.account!==a.account||claim.name!==a.name||
       claim.doc!==document||claim.filter!==filter||claim.product!==a.product||claim.actors!==JSON.stringify(a.actors))
      throw Error('此页面没有本次暂停动作的确认记录。');
    if(!hit||claim.fields!==JSON.stringify(hit.protectedWords))throw Error('暂停期间，原计划行或其素材与账号信息已变化。');
    const panel=active.length===1&&active[0],normal=s=>s.replace(/\s/g,'');
    const warning='确定关闭乘方投放吗？关闭后，该抖音号下同商品的其他推商品计划投放需手动恢复（包括：全域投放、标准投放），小店随心推订单终止后不可恢复再想想';
    const ended=hit.state==='paused'&&(!claim.hasSwitch||hit.switchOff);
    const exiting=panel&&panel===claim.panel&&claim.confirmed&&[...panel.classList].some(c=>/-(?:leave|leave-(?:start|active|to))$/.test(c))&&
      [warning,warning+'确定'].includes(normal(text(panel)));
    if(a.op==='recheck_pause'){
      if(active.length&&!exiting)throw Error('回读暂停状态时出现了其他弹窗，请核对官方页面。');
      return ended?publicRow(hit):null;
    }
    if(!active.length||exiting){
      if(ended){
        claim.pausedAt??=performance.now();
        if(performance.now()-claim.pausedAt>=400){claim.completed=true;return {state:'paused'}}
      }else{claim.pausedAt=null}
      return {state:'waiting'};
    }
    claim.pausedAt=null;
    const options=panel&&all(panel,'button,[role=button]');
    if(!panel||claim.before.has(panel)||claim.panel&&claim.panel!==panel||claim.row!==hit.node)
      throw Error('已请求暂停，当前弹窗或计划行与本次操作不符，请核对官方页面。');
    claim.panel=panel;
    if(claim.confirmed)return {state:'waiting'};
    if(!text(panel))return {state:'waiting'};
    if(normal(text(panel))!==warning+'确定'||options.length!==2||text(options[0])!=='再想想'||text(options[1])!=='确定')
      throw Error('已请求暂停，当前弹窗或计划行与本次操作不符，请核对官方页面。');
    if(!eligible(options[1])||hit.state==='unknown')
      return {state:'waiting'};
    // Hidden WebView2 can retain the appear-prep class for the entire transaction.
    // Require the same complete, enabled official button on consecutive observations.
    if(claim.button!==options[1]){
      claim.button=options[1];return {state:'waiting'};
    }
    if(a.op==='confirm_pause'){
      claim.confirmed=true;options[1].click();return {state:'confirmed'};
    }
    return {state:'confirm'};
  }
  return hits.map(publicRow);
}"""


def _authors(rec):
    ids=rec.get('authors') or []
    return json.loads(ids) if isinstance(ids,str) else ids


class ReceiptView:
    def __init__(self,page,account):
        self.page=page
        self.account=account
        self.entry=_qc(PLANS,account)
        self.view=_View(page,'计划视图',account,lookup=True)
        self.snapshot=None
        self.focused=''
        self.last_pause=None
        self.view.select()

    def _restart_read(self,pid):
        if self.page.evaluate(_ROWS,dict(op='read_restart',account=self.account,pid=pid)) is not True:
            raise ValueError('回执页没有回显本次读取的投放户及商品，未重新打开。')
        self.page.navigate(self.entry)
        self.snapshot=None
        self.view.target=''
        self.last_pause=None

    def _focus(self,pid,*,retry_read):
        if self.focused!=pid or self.snapshot is None:
            if self.focused:
                if not retry_read:
                    raise ValueError('暂停前的回执页尚未核实本款商品，请先只读核对回执。')
                self._restart_read(self.focused)
            self.snapshot=None
            self.focused=pid
            for attempt in range(2):
                try:
                    snap=read_plan_relations(self.page,product_ids=[pid],expected_account_id=self.account,single_product_only=True)
                    break
                except (UnverifiedPlanScope,IncompleteProductResult) as exc:
                    if isinstance(exc,IncompleteProductResult) and (exc.account_id!=self.account or exc.product_id!=pid):
                        raise ValueError('回执查询未能核实同一投放户和商品，未重新打开。') from exc
                    if not retry_read or attempt or not callable(getattr(self.page,'navigate',None)):
                        raise
                    self._restart_read(pid)
            if (snap.get('lookup')!='product_filter' or snap.get('filter_product_ids')!=[pid] or
                    snap.get('advertiser_id')!=self.account or not snap.get('scope_verified')):
                raise ValueError('千川尚未核实本款商品的回执查询范围。')
            self.snapshot=snap
            self.view.target=pid
        if not self.view.call('filter',pid=pid).get('applied'):
            raise ValueError('计划回执页的商品筛选已改变，请重新核对。')

    def _rows(self,rec,op='read',**data):
        return self.page.evaluate(_ROWS,dict(op=op,account=self.account,name=rec['name'],pid=self.focused,**data))

    def _match_row(self,rec,row,plans):
        plan=plans.get(row['id'])
        if not plan or rec['product'] not in plan.get('products',[]):
            return None
        words=set(row['words'])
        if plan.get('products_complete') and plan.get('products')==[rec['product']]:
            words.add('商品ID：'+rec['product'])
        roster=None
        if plan.get('relations_complete'):
            accounts=[r['account'].get('handle') for r in plan['relations'] if r['product_id']==rec['product']]
            if accounts and all(accounts) and len(accounts)==len(set(accounts)):
                roster=sorted(accounts)
                if not any(re.match(r'所选抖音号\s*ID\s*[:：]',s) for s in words):
                    words.add('所选抖音号ID：'+','.join(roster))
        expected=sorted(_authors(rec))
        declared=[sorted(re.split(r'[、，,\s]+',m[1])) for s in words if (m:=re.fullmatch(r'所选抖音号\s*ID\s*[:：]\s*(.+)',s))]
        product_labels={m[1] for s in words if (m:=re.fullmatch(r'商品\s*ID\s*[:：]\s*([1-9]\d{5,19})',s))}
        same_roster=plan.get('products')==[rec['product']] and roster==expected and all(ids==expected for ids in declared)
        if _new_named_row(rec,row['id'],words):
            return dict(row,submission_verified=True,same_roster=same_roster)
        # Platform timestamps have one-second precision. The clean pre-submit search can
        # resolve a creation in the submission second, never a conflicting older timestamp.
        has_stamp=any(re.match(r'(?:计划)?创建时间\s*[:：]',w) for w in words)
        if (rec.get('named') and not rec.get('plan') and self.snapshot.get('complete') and
                same_roster and product_labels=={rec['product']} and _preflight_matches(rec,time.time(),row['id'],plans) and
                (not has_stamp or _creation_time(words)==int(rec['created'])) and
                len([p for p in plans.values() if p['name']==rec['name']])==1):
            return dict(row,submission_verified=True,same_roster=True)
        return None

    def locate(self,rec,*,retry_read=True):
        if rec.get('account')!=self.account:
            raise ValueError('计划回执所属广告账户不一致。')
        pid=rec.get('product')
        if not isinstance(pid,str) or not re.fullmatch(r'[1-9]\d{5,19}',pid):
            raise ValueError('回执缺少完整的商品 ID。')
        if self.last_pause:
            name,action=self.last_pause
            if (rec.get('plan')==action['id'] and rec['name']==name and
                    rec['product']==action['product'] and sorted(_authors(rec))==action['actors']):
                paused=self._rows(rec,'recheck_pause',**action)
                if paused:
                    return dict(paused,submission_verified=True,same_roster=True)
        if not self.focused and rec.get('plan') and re.fullmatch(r'[1-9]\d{5,19}',rec['plan']):
            # Older plan views can already display the acknowledged ID, exact name and actor
            # roster in a single row. This needs no lookup request or pagination.
            direct=self._rows(rec,id=rec['plan'],direct_probe=True)
            if len(direct)==1 and self.unchanged_empty(rec,direct[0]) and _new_named_row(rec,rec['plan'],direct[0]['words']):
                return dict(direct[0],submission_verified=True,same_roster=True,direct=True)
        self._focus(pid,retry_read=retry_read)
        plans={p['plan_id']:p for p in self.snapshot['plans']}
        # Every call revisits the rendered state (including a changed pause switch), but only
        # the first use of this product searches the server and opens its matched roster drawers.
        page=self.view.first_page(index_only=True)
        seen=set()
        found=None
        while True:
            if seen.intersection(page['key']):
                raise ValueError('回执核对期间商品计划分页发生变化。')
            seen.update(page['key'])
            for row in self._rows(rec,id=rec.get('plan') or ''):
                match=self._match_row(rec,row,plans)
                if match and found:
                    raise ValueError('该商品有多个同名回执，需核对完整计划 ID。')
                if match:
                    found=match
            if not page['next']:
                if len(seen)!=page['total'] or seen!=set(plans):
                    raise ValueError('此商品的计划名单已变化，请重新核对回执。')
                return found
            page=self._next(page)

    find=locate

    @staticmethod
    def unchanged_empty(rec,observed):
        fields=observed['words']
        if not any(re.fullmatch(r'已选主页视频[：:]\s*0\s*(?:条|个)',s) for s in fields):
            return False
        authors=[m[1] for s in fields if (m:=re.fullmatch(r'所选抖音号\s*ID[：:]\s*([\w.,、， -]+)',s))]
        return len(authors)==1 and sorted(re.split(r'[、，,\s]+',authors[0].strip()))==sorted(_authors(rec))

    def verify_empty(self,rec,plan):
        if rec.get('account')!=self.account or rec.get('plan')!=plan:
            raise ValueError('待核实素材的计划 ID 或广告账户与原回执不一致。')
        # Reuse this disposable reader: the dedicated session permits only one plan reader.
        self._restart_read(rec['product'])
        try:
            ident=dict(advertiser_id=self.account,product_id=rec['product'],plan_id=plan)
            snapshot=DOMEditor(self.page,ident,'fresh_read').snapshot()
        finally:
            self.page.navigate(self.entry)
            self.view=_View(self.page,'计划视图',self.account,lookup=True)
            self.view.select()
        products=snapshot['products']
        actors=products.get(rec['product'],{})
        name=snapshot['settings']['fields']['计划名称']['value']
        if (name!=rec['name'] or set(products)!={rec['product']} or not actors or
                sorted(actors)!=sorted(_authors(rec)) or any(a.get('videos')!=[] for a in actors.values())):
            return None
        # Re-read the exact plan after leaving the editor, including its current switch.
        return self.locate(dict(rec,plan=plan))

    def can_pause(self,rec,observed):
        counts=[int(m[1]) for w in observed['words'] if (m:=re.fullmatch(r'已选主页视频[：:]\s*(\d+)\s*(?:条|个)',w))]
        return observed['control'] is True and observed['same_roster'] and not any(counts)

    def _next(self,page):
        previous=page['key']
        self.view.next_page()
        return self.view.wait(lambda:(p if (p:=self.view._page())['key']!=previous else None))

    def pause(self,rec,plan,confirmed,*,verified_signature=None):
        if rec.get('plan') and rec['plan']!=plan:
            raise ValueError('请求暂停的计划 ID 与已绑定回执不一致。')
        actual=self.locate(dict(rec,plan=plan),retry_read=False)
        if not actual or actual['id']!=plan or actual['state']!='active' or not self.can_pause(rec,actual):
            raise ValueError('暂停前未找到该计划唯一可用的投放开关。')
        if verified_signature is not None and actual['signature']!=verified_signature:
            raise ValueError('正式计划核实后状态或素材字段已变化，请重新核对。')
        if not confirmed and verified_signature is None and not self.unchanged_empty(rec,actual):
            raise ValueError('该计划的抖音号或视频数已变，请重新核对。')
        if not actual.get('direct'):
            page=self.view.first_page(index_only=True)
            while plan not in page['key'] and page['next']:
                page=self._next(page)
            if plan not in page['key']:
                raise ValueError('暂停前计划所在页已改变，请重新核对。')
        action=dict(id=plan,product=rec['product'],actors=sorted(_authors(rec)),token=uuid.uuid4().hex)
        self._rows(rec,'pause',signature=actual['signature'],**action)
        until=time.monotonic()+9
        while time.monotonic()<until:
            state=self._rows(rec,'pause_result',**action)['state']
            if state=='paused':
                self.last_pause=(rec['name'],action)
                return
            if state=='confirm':
                self._rows(rec,'confirm_pause',**action)
            time.sleep(.15)
        raise ValueError('已请求暂停，尚未读到千川的已暂停状态，请核对该计划回执。')


@contextmanager
def dedicated_plan_view(session):
    with session.page('qianchuan',PLANS) as (page,account):
        yield ReceiptView(page,account)

