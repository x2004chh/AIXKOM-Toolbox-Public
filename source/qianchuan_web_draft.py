"""Prepare and verify an unpublished Chengfang product form in a toolbox-owned WebView2."""
import re
import time
import uuid
from contextlib import contextmanager
from urllib.parse import parse_qs, urlsplit

from qianchuan_dedicated import QC, PRODUCT, owner
from qianchuan_errors import ProductDraftIssue
from qianchuan_step_progress import report_step
from qianchuan_web_accounts import AUTHOR_PICKER_JS, LAYER_ACTIVE_JS, first_account_page, next_account_page, open_account_picker, read_picker, wait
from qianchuan_webview2 import PageTransition, SessionError
from qianchuan_workbench_form import (_AUTO,_OPTION_NAMES,_creator_authorization_scope,_options,_setting,
                                     _number,_wanted,_validate_accounts)


DOM=r"""a=>{
 const url=new URL(location.href);
 if (url.origin!=='https://qianchuan.jinritemai.com' || url.pathname.replace(/\/$/,'')!=='/create-ad/overall-product' ||
     url.hash || [...url.searchParams.keys()].some(k=>k!=='aavid') ||
     url.searchParams.getAll('aavid').length!==1 || url.searchParams.get('aavid')!==a.account)
   return {error:'专用草稿操作期间官方账户或新建地址已改变。'};
 const compact=s=>String(s||'').replace(/\s/g,''), norm=s=>String(s||'').replace(/\s+/g,' ').trim();
 const show=e=>!!e.getClientRects().length && !e.closest('[hidden],[aria-hidden=true]') && getComputedStyle(e).visibility!=='hidden';
 const all=(r,sel)=>Array.from(r.querySelectorAll(sel)).filter(show);
 const one=arr=>arr.length===1?arr[0]:null;
 const text=el=>norm(el.innerText), label=el=>norm(el.getAttribute('aria-label') ||
   (el.getAttribute('aria-labelledby')||'').split(/\s+/).map(id=>document.getElementById(id)?.innerText||'').join(' ').trim() ||
   Array.from(el.labels||[]).map(n=>n.innerText).join(' ') || el.innerText || el.getAttribute('title') || el.placeholder);
 const enabled=el=>el && !el.disabled && !el.closest('[disabled],[aria-disabled=true],.ant-checkbox-disabled,.ant-pagination-disabled');
 const click=el=>{if(!enabled(el))return false;el.click();return true};
 const getbutton=(r,t)=>one(all(r,'button,[role=button]').filter(n=>label(n)===t));
 const flag=e=>!e?null:e.matches('input[type=radio],input[type=checkbox]')?e.checked:
   e.getAttribute('aria-checked')==='true'?true:e.getAttribute('aria-checked')==='false'?false:null;
 const body=document.body;
 const modal='[role=dialog],[role=alertdialog],[aria-modal=true],dialog[open],.ovui-drawer,.aurora-qc-drawer,.arco-drawer,.auxo-drawer,.ant-drawer,'+
   '.ovui-modal,.ovui-dialog,.aurora-qc-modal,.arco-modal,.auxo-modal,.ant-modal';
 const recommendation='[aria-label="猜你喜欢"],[aria-label="推荐商品"],.recommend-product-container,.recommend-product-list';
 const headingSelector='h1,h2,h3,h4,legend,label,span,div,p,[role=heading]';
 const leaves=(root,selector,accept)=>[...root.querySelectorAll(selector)].filter(e=>
   accept(norm(e.textContent))&&show(e)&&accept(text(e))&&![...e.children].some(c=>show(c)&&accept(text(c))));
 const productHeadings=leaves(body,headingSelector,s=>s==='选择要投放的商品').filter(e=>!e.closest(modal+','+recommendation));
 const panelFor=(name,marker)=>{
   const matches=new Set();
   for(const title of leaves(body,headingSelector,s=>s===name).filter(e=>!e.closest('button,[role=button],tr,[role=row]'))){
     const shell=title.closest(modal);
     for(let p=shell||title.parentElement;p&&p!==body;p=shell?null:p.parentElement){
       if(productHeadings.some(h=>p.contains(h)))break;
       const owned=t=>one(all(p,'button,[role=button]').filter(b=>label(b)===t && b.closest(modal)===shell));
       if(marker.test(text(p)) && owned('取消') && owned('确定')){matches.add(p);break}
     }
   }
   return matches;
 };
 const materialPanels=panelFor('添加自选素材',/全部商品共添加\s*[：:]/),videoPanels=panelFor('我的视频',/已选择\s*\d+\s*[：:]/);
 const mediaScopes=[...materialPanels,...videoPanels];
 const outside=e=>!e.closest(modal+','+recommendation)&&!mediaScopes.some(p=>p.contains(e));
 const heading=one(productHeadings.filter(outside));
 if(!heading)return {error:'草稿未回显唯一的「选择要投放的商品」区域。'};
 const countText=s=>/^已添加\s*[:：]\s*\d+\s*\/\s*30$/.test(s);
 const marks=leaves(body,headingSelector+',strong',countText).filter(outside);
 let section=heading.parentElement;
 const candidateRows=area=>all(area,'tr,[role=row]').filter(tr=>{
   if(!outside(tr))return false;
   const region=tr.closest('section,aside,[role=region]');
   if(region && !region.contains(heading) && all(region,'h1,h2,h3,h4,[role=heading]').some(h=>
       ['猜你喜欢','推荐商品','为你推荐'].includes(text(h))))return false;
   return [...tr.children].some(c=>c.matches('td,[role=cell],[role=gridcell]')) &&
     ['管理抖音号','管理手动添加抖音号','手动添加抖音号','添加抖音号','添加自选素材'].some(t=>
       all(tr,'button,[role=button]').some(b=>norm(b.getAttribute('aria-label')||b.innerText||b.title)===t));
 });
 while(section && section!==body && !(marks.some(m=>section.contains(m))&&candidateRows(section).length))
   section=section.parentElement;
 const mark=one(marks.filter(m=>section?.contains(m)));
 if(!mark || !/^已添加[:：]1\/30$/.test(compact(text(mark))))
   return {error:'草稿的已添加商品数尚未回显为 1/30。'};
 const row=one(candidateRows(section));
 if(!row)return {error:'已添加商品区未回显唯一带抖音号管理或自选素材控件的商品行。'};
 const cell=[...row.children].find(c=>c.matches('td,[role=cell],[role=gridcell]'));
 const ids=[...new Set([...text(cell).matchAll(/(?:^|[\s｜|])(?:商品\s*)?ID\s*[:：]\s*([1-9]\d{5,19})(?=$|[\s，,｜|;；）)】])/ig)].map(m=>m[1]))];
 if(ids.length!==1 || ids[0]!==a.pid)return {error:'草稿已添加行的完整商品 ID 与本款不符或无法确认。'};
 const onPage="""+LAYER_ACTIVE_JS+r""";
 const stamp=Symbol.for('aixkom.merchant.chengfang.publish');
 const attempt=window[stamp];
 const deliveryOps=['delivery_probe','delivery_confirm','delivery_cancel','delivery_cancelled'];
 const delivery=deliveryOps.includes(a.op);
 const sameAttempt=delivery && attempt && attempt.token===a.attempt && attempt.doc===document &&
   attempt.row===row && attempt.rowText===compact(text(row)) && attempt.pid===a.pid && attempt.owner===a.account;
 const conflictNotice='为保证乘方投放的唯一性，温馨提示您:乘方投放时，受互斥影响的放量投放-全域投放计划、控成本投放-全域投放计划将被删除（如有）。'+
   '同时小店随心推订单将被终止，终止后不可恢复。若当前商品和抖音号已在全域投放，也可前往全域升级为乘方计划，升级后原有全域计划投放数据不受影响。取消确认发布';
 const exactConflict=panel=>{
   if(!panel||!panel.matches(modal)||compact(text(panel)).replace(/：/g,':')!==conflictNotice)return false;
   const controls=all(panel,'button,[role=button]').filter(b=>b.closest(modal)===panel);
   const actions=controls.filter(b=>label(b)!=='' && !b.matches('.aurora-qc-modal-close'));
   return actions.length===2 && !!getbutton(panel,'取消') && !!getbutton(panel,'确认发布');
 };
 const headings=all(body,'h1,h2,h3,h4,span,div,p').filter(n=>text(n)==='为商品添加抖音号' &&
   onPage(n.closest(modal)||n) &&
   !Array.from(n.children).some(c=>text(c)==='为商品添加抖音号'));
 let picker=null;
 if(headings.length===1)for(let p=headings[0].parentElement;p && p!==body;p=p.parentElement){
   if(/当前商品已选\s*[:：]\s*\d+\s*\/\s*30/.test(text(p)) && p.querySelector('table,[role=table]')){picker=p;break}
 }
 const prompts=[
   {key:'auto_accounts',op:'confirm_auto_off',closed:'auto_off',name:'关闭联盟合作达人自动投确认框',
    title:s=>/^确定要关闭联盟合作达人自动投吗[?？]?$/.test(compact(s)),accept:'确认',cancel:'取消'},
   {key:'smart_coupon',op:'confirm_coupon_off',closed:'coupon_off',name:'关闭智能优惠券平台补贴确认框',
    title:s=>/^确定放弃智能优惠券专属的平台补贴吗[?？]?$/.test(compact(s)),accept:'仍要关闭',cancel:'再想想'}
 ];
 const exactPrompt=(d,s)=>leaves(d,headingSelector,s.title).length===1 && getbutton(d,s.accept) && getbutton(d,s.cancel) &&
   !prompts.some(other=>other!==s && leaves(d,headingSelector,other.title).length>0);
 for(const s of prompts){
   s.panels=new Set();
   for(const title of leaves(body,headingSelector,s.title)){
     const shell=title.closest(modal);
     if(shell){
       if(!shell.contains(row) && onPage(shell) && exactPrompt(shell,s))s.panels.add(shell);
       continue;
     }
     for(let p=title.parentElement;p&&p!==body&&!p.contains(row);p=p.parentElement){
       if(!onPage(p)||!['fixed','absolute'].includes(getComputedStyle(p).position))continue;
       if(exactPrompt(p,s)){s.panels.add(p);break}
     }
   }
 }
 const danger=d=>/发布计划|确认发布|立即发布|确认提交|保存修改|确认支付/.test(text(d));
 const released=d=>{
   if(sameAttempt && attempt.action==='cancel' && attempt.panel===d && exactConflict(d))return true;
   if(danger(d)||!Array.isArray(a.closed))return false;
   const words=text(d);
   return prompts.some(s=>a.closed.includes(s.closed) && exactPrompt(d,s)) ||
     (a.closed.includes('authors') && words.includes('为商品添加抖音号') && /当前商品已选/.test(words)) ||
     (a.closed.includes('material') && words.includes('添加自选素材') && /全部商品共添加/.test(words)) ||
     (a.closed.includes('library') && words.includes('我的视频') && /已选择\s*\d+/.test(words));
 };
 const dialogs=[...new Set([...all(body,modal),...mediaScopes,...prompts.flatMap(s=>[...s.panels])])].filter(n=>onPage(n,true,released(n)));
 const activeDialogs=dialogs.filter(d=>!dialogs.some(other=>other!==d&&d.contains(other)));
 const commitDialog=activeDialogs.find(danger);
 const prompt=one(prompts.filter(s=>{
   const panel=one([...s.panels]),d=activeDialogs[0];
   return panel && !commitDialog && activeDialogs.length===1 && (panel===d||panel.contains(d)||d.contains(panel));
 }));
 const first=activeDialogs[0], overlayTitle=first && (all(first,'h1,h2,h3,h4,[role=heading],.ovui-modal__title')[0]?.innerText||'');
 let overlay=commitDialog?'发布或保存确认弹窗':prompt?prompt.name:picker?'为商品添加抖音号':
   first?(materialPanels.has(first)?'添加自选素材':/已选\s*[：:]?\s*\d+\s*\/\s*\d+/.test(text(first))&&getbutton(first,'下一步')?'选品抽屉':
          /我的视频/.test(text(first))?'我的视频':compact(overlayTitle).slice(0,40)||'尚未识别的弹窗'):'';
 if(a.op==='guard')return commitDialog?{error:'官方页面出现发布或保存确认弹窗，已停止草稿操作。'}:{ok:true};
 const otherOverlay=activeDialogs.find(d=>!mediaScopes.includes(d));
 if(a.op==='materials_guard'){
   return !commitDialog&&!otherOverlay?{ok:true}:{error:'核对主页视频时遇到「'+overlay+'」，未操作该弹窗。'};
 }
 if(a.op==='materials_ready'){
   const libraryOpen=[...videoPanels].some(n=>onPage(n,true,released(n)));
   return {ok:a.parent_verified===true&&!libraryOpen&&!commitDialog&&!otherOverlay,
     overlay,library_open:libraryOpen,foreign_overlay:!!otherOverlay,commit_dialog:!!commitDialog,
     blocker:otherOverlay && (text(otherOverlay).slice(0,45)||'未识别的弹窗')};
 }
 if(a.op==='main_ready')return {ok:!overlay,overlay,prompt_key:prompt?.key||'',auto_prompt:prompt?.key==='auto_accounts',commit_dialog:!!commitDialog};
 if(a.op==='scope')return picker ? {labels:picker.innerText.split(/\n+/).map(norm)}:null;
 if(['choose','accept','cancel'].includes(a.op)){
   if(!picker || commitDialog || prompt)return {error:'当前页面未处于本款可操作的抖音号选择器。'};
   const foreign=activeDialogs.find(d=>!d.contains(headings[0]));
   if(foreign){
     if(/申请(?:托管)?授权|发起(?:托管)?授权|授权申请/.test(text(foreign)))
       return {error:'选择本款抖音号时千川要求申请新授权，请核对该号现有授权。',code:'author_grant_required'};
     return {error:'本款抖音号选择器上方还有其他弹窗，请核对专用窗口。'};
   }
   if(a.op==='choose'){
     const apply="""+AUTHOR_PICKER_JS+r""";
     return {ok:apply(picker,a)===true};
   }
   return {ok:click(getbutton(picker,a.op==='accept'?'确定':'取消'))};
 }
 if(prompts.some(s=>s.op===a.op))return {ok:!!prompt && prompt.op===a.op && !picker && a.key===prompt.key &&
   a.previous===true && a.val===false && click(getbutton(one([...prompt.panels]),prompt.accept))};
 if(overlay&&!delivery)return {error:'草稿当前仍有面板或弹窗「'+overlay+'」，未操作主表。',code:'draft_overlay'};
 const fields={budget:'投放日预算',roi:'综合营销ROI目标',plan_name:'计划名称'};
 const flags={auto_accounts:['联盟合作达人自动投'],auto_budget:['开启智能防停投'],commission:['含达人佣金出价'],
   smart_coupon:['智能优惠券','开启智能优惠券','启用智能优惠券'],aigc_creative:['AIGC动态创意','开启AIGC动态创意','启用AIGC动态创意']};
 const field=k=>one(all(body,'input:not([type=checkbox]):not([type=radio]),textarea').filter(n=>outside(n)&&compact(label(n))===fields[k]));
 // The unnamed switches precede their option text. The content block follows its own section header.
 const sectionFor={smart_coupon:'增值权益',aigc_creative:'素材创意'};
 const toggles='input[type=checkbox],[role=switch],[role=checkbox]';
 const adjacentOption=(n,k)=>{
   if(!sectionFor[k] || !n.matches('[role=switch]') || compact(label(n)))return null;
   for(let part=n,depth=0;part&&depth<=3;part=part.parentElement,depth++){
     const next=part.nextElementSibling;
     if(next&&show(next)&&flags[k].includes(compact(text(next)))){
       const group=part.parentElement,labels=leaves(group,headingSelector,s=>flags[k].includes(compact(s)));
       return {group,unique:one(all(group,toggles))===n && labels.length===1 && next.contains(labels[0])};
     }
   }
   return null;
 };
 const inSection=(group,k)=>{
   const region=group.closest('section,fieldset,[role=region],[role=group],form')||body;
   for(let content=group;content&&content!==region;content=content.parentElement){
     const header=content.previousElementSibling;
     if(!header||!show(header)||!outside(header)||header.closest('nav,[role=navigation],a'))continue;
     if(!header.matches('header,h1,h2,h3,h4,legend,[role=heading]') &&
        !(content.parentElement===region && region.matches('section,fieldset,[role=region],[role=group]')))continue;
     const isSection=s=>Object.values(sectionFor).includes(s);
     const titles=(isSection(text(header))&&!header.children.length?[header]:leaves(header,headingSelector,isSection))
       .filter(e=>!e.closest('a,nav,[role=navigation]'));
     if(titles.length)return titles.length===1 && text(titles[0])===sectionFor[k];
   }
   return false;
 };
 const sw=k=>{
   const matches=[];
   for(const n of all(body,toggles).filter(outside)){
     if(sectionFor[k] && n.closest('nav,[role=navigation],a'))continue;
     if(Array.from(n.querySelectorAll('input[type=checkbox]')).some(c=>show(c)&&flags[k].includes(compact(label(c)))))continue;
     if(flags[k].includes(compact(label(n))))matches.push(n);
     else{
       const adjacent=adjacentOption(n,k);
       if(adjacent)matches.push(adjacent.unique && inSection(adjacent.group,k)?n:null);
     }
   }
   return one(matches);
 };
 if(a.op==='switch_state')return {value:Object.hasOwn(flags,a.key)?flag(sw(a.key)):null};
 if(a.op==='field'){
   if(!Object.hasOwn(fields,a.key))return {ok:false};
   const e=field(a.key);
   if(!enabled(e)||e.readOnly)return {ok:false};
   const proto=e.matches('textarea')?HTMLTextAreaElement.prototype:HTMLInputElement.prototype;
   Object.getOwnPropertyDescriptor(proto,'value').set.call(e,String(a.val));
   e.dispatchEvent(new Event('input',{bubbles:true}));e.dispatchEvent(new Event('change',{bubbles:true}));
   return {ok:true};
 }
 if(a.op==='switch'){
   if(!Object.hasOwn(flags,a.key) || typeof a.val!=='boolean')return {ok:false};
   const e=sw(a.key),now=flag(e);
   if(now===a.val)return {ok:true,changed:false,previous:now};
   if(now!==null && !enabled(e))return {ok:false,changed:false,previous:now,disabled:true};
   const changed=now!==null && click(e);
   return {ok:changed,changed,previous:now};
 }
 if(!['settings','ready','publish'].includes(a.op)&&!delivery)return {error:'不支持本次未提交草稿操作。'};
 const result={};
 for(const k of Object.keys(fields))result[k]=field(k)?.value??null;
 for(const k of Object.keys(flags))result[k]=flag(sw(k));
 const radios=all(body,'input[type=radio],[role=radio]');
 const selected=t=>flag(one(radios.filter(n=>compact(label(n))===t)));
 const l=selected('从今日起长期投放'),r=selected('设置开始和结束日期');
 result.timing=l===true && r===false?'long':r===true && l===false?'range':null;
 const words=new Set(body.innerText.split(/\n+/).map(norm));
 result.smart_assets_required=words.has('必选') && words.has('智能优选素材');
 const mids=Array.from(text(row).matchAll(/共\s*(\d+)\s*条自选素材\s*0\s*条标题/g),m=>Number(m[1]));
 result.material_count=mids.length===1?mids[0]:null;
 const sameSettings=expected=>expected && Object.keys(result).every(k=>Object.hasOwn(expected,k)&&expected[k]===result[k]);
 if(delivery){
   if(!sameAttempt || !sameSettings(attempt.exact))return {state:'unknown'};
   if(a.op==='delivery_cancelled'){
     const panel=attempt.panel;
     if(attempt.action!=='cancel'||!panel||activeDialogs.length||overlay)return {state:'unknown'};
     const left=!panel.isConnected||panel.closest('[inert],[aria-hidden=true],[hidden]')||!show(panel)||
       [...panel.classList].some(s=>s.endsWith('-leave-to')||s.endsWith('-leave-active'))&&!onPage(panel,true,true);
     const btn=getbutton(body,'发布计划');
     return {state:left&&btn===attempt.button&&enabled(btn)?'cancelled':'unknown'};
   }
   const panel=one(activeDialogs);
   if(attempt.action||dialogs.length!==1||!exactConflict(panel)||!onPage(panel)||attempt.before.has(panel)||
       (attempt.panel && panel!==attempt.panel))return {state:'unknown'};
   if(a.op==='delivery_probe'){attempt.panel=panel;return {state:'conflict'}}
   if(attempt.panel!==panel)return {state:'unknown'};
   const confirm=a.op==='delivery_confirm';
   if(attempt.allowed!==confirm||a.allowed!==confirm)return {state:'unknown'};
   const button=getbutton(panel,confirm?'确认发布':'取消');
   if(!enabled(button))return {state:'unknown'};
   attempt.action=confirm?'confirm':'cancel';
   return {state:click(button)?'dispatched':'unknown'};
 }
 if(a.op!=='settings'){
   const btn=getbutton(body,'发布计划');
   if(!enabled(btn) || overlay ||
      (btn.closest('form') && !btn.closest('form').contains(row)))
     return {error:'当前专用表单的唯一发布控件未能确认，或仍有待处理的弹窗。',
       code:overlay?'draft_overlay':'draft_read_unverified'};
   if(a.op==='publish'){
     if(!sameSettings(a.exact) || !/^[0-9a-f]{32}$/.test(a.attempt||'') || attempt?.token===a.attempt)
       return {error:'官方发布前商品、设置或素材已改变。'};
     window[stamp]={token:a.attempt,doc:document,owner:a.account,pid:a.pid,row,rowText:compact(text(row)),button:btn,exact:result,
       allowed:a.allowed===true,before:new Set(all(body,modal)),action:'',panel:null};
     return {issued:click(btn)};
   }
 }
 return result
}"""

SUCCESS=r"""()=>Array.from(document.querySelectorAll('[role=dialog],[role=alert],dialog[open]'))
 .filter(n=>n.getClientRects().length && !n.closest('[hidden],[aria-hidden=true]'))
 .map(n=>n.innerText.split(/\n+/).map(s=>s.trim()).filter(Boolean))"""

class DeliveryConflictConfirmationRequired(ValueError):
    """The exact pre-publication conflict dialog was cancelled and its draft was verified."""


class Draft:
    _off_prompts={'auto_accounts':('confirm_auto_off','auto_off'),'smart_coupon':('confirm_coupon_off','coupon_off')}
    _response_wait=5

    def __init__(self,page,pid,account,*,report=None):
        self.page,self.pid,self.account=page,pid,account
        self.report=report
        self.closed=set()
        self._pending_off=None

    def guard(self):
        u=urlsplit(self.page.url())
        if (u.scheme+'://'+u.netloc!=QC or u.path.rstrip('/')!=PRODUCT or owner(u.geturl())!=self.account or
            u.fragment or set(parse_qs(u.query,keep_blank_values=True))!={'aavid'}):
            raise SessionError('专用草稿的商品乘方新建路径或广告账户已改变。')

    def _read_error(self,message):
        error=SessionError(message,code='draft_read_unverified',kind='qianchuan')
        error.account_id,error.product_id=self.account,self.pid
        return error

    def op(self,op,**kw):
        self.guard()
        off=self._off_prompts.get(kw.get('key'))
        confirm=op in (p[0] for p in self._off_prompts.values())
        if confirm and (not off or off[0]!=op or self._pending_off!=kw.get('key')):
            return {'ok':False}
        r=self.page.evaluate(DOM,dict(op=op,pid=self.pid,account=self.account,closed=sorted(self.closed),**kw))
        if not isinstance(r,dict) or r.get('error'):
            if isinstance(r,dict) and r.get('code')=='author_grant_required':
                raise ProductDraftIssue(r['error'])
            if isinstance(r,dict) and r.get('code')=='draft_read_unverified':
                raise self._read_error(r['error'])
            raise SessionError(r['error'] if isinstance(r,dict) else '专用表单未返回可核实的控件。',
                               code=r.get('code','') if isinstance(r,dict) else '',kind='qianchuan')
        if op=='switch':
            self._pending_off=kw.get('key') if (off and kw.get('val') is False and r.get('ok') and
                                                r.get('changed') and r.get('previous') is True) else None
        if r.get('ok') and confirm:
            self.closed.add(off[1])
            self._pending_off=None
        elif r.get('ok') and op in ('accept','cancel'):
            self.closed.add('authors')
        return r

    def _wait_main(self,step,*,key=None,desired=None,confirm_off=False,owned=(),parent_status=None,timeout=7):
        deadline=time.monotonic()+timeout
        clear_at=None
        acknowledged=False
        overlay=''
        parent={}
        state={}
        observed_value=None
        while time.monotonic()<deadline:
            if parent_status is None:
                state=self.op('main_ready')
            else:
                parent=parent_status() or {}
                state=self.op('materials_ready',parent_verified=parent.get('ready') is True)
            overlay=state.get('overlay','')
            if state.get('commit_dialog'):
                raise SessionError(step+'：发现发布或保存确认弹窗，草稿处理已停止。',kind='qianchuan')
            if confirm_off and desired is False and key in self._off_prompts and state.get('prompt_key')==key and not acknowledged:
                report_step(self.report,'setting_option',label='确认关闭'+(_OPTION_NAMES.get(key) or (_AUTO,))[0],value=False)
                if not self.op(self._off_prompts[key][0],key=key,previous=True,val=False).get('ok'):
                    raise SessionError(step+'：未能匹配「'+overlay+'」的唯一确认按钮。',kind='qianchuan')
                acknowledged=True
            elif state.get('ok'):
                try:
                    observed_value=self.op('switch_state',key=key).get('value') if key is not None else None
                    matches=key is None or observed_value is desired
                except SessionError as exc:
                    if exc.code!='draft_overlay':
                        raise
                    matches=False
                if matches:
                    if clear_at is None:
                        clear_at=time.monotonic()
                    if time.monotonic()-clear_at>=(.5 if confirm_off and not acknowledged else .15):
                        self._pending_off=None
                        return
                else:
                    clear_at=None
            if not state.get('ok'):
                clear_at=None
            time.sleep(.08)
        if parent_status is not None:
            if state.get('foreign_overlay'):
                raise SessionError(step+'：仍有其他弹窗「'+(state.get('blocker') or overlay)+'」。',kind='qianchuan')
            reason='主页视频库尚未关闭。' if state.get('library_open') else parent.get('reason')
            raise ProductDraftIssue(step+'：'+(reason or '尚未返回本商品和当前抖音号的自选素材面板。'))
        reason='官方开关未回显本次设置。' if key is not None else '商品主表尚未恢复。'
        message=step+'：'+('面板「'+overlay+'」仍未退出。' if overlay else reason)
        if overlay and overlay in owned:
            raise ProductDraftIssue(message)
        if not overlay:
            if key is not None and type(observed_value) is bool and observed_value is not desired:
                raise ProductDraftIssue(message)
            raise self._read_error(message)
        raise SessionError(message,kind='qianchuan')

    def _account_picker(self):
        # A correctly bound but incomplete search is still a read failure. Keep
        # its code and identity so the batch can retry this exact product.
        return open_account_picker(self.page,self.pid,self.account,allow_existing=True,report=self.report)

    def roster(self,ids):
        op=self._account_picker()
        labels=self.op('scope').get('labels') or []
        scope=_creator_authorization_scope(labels[:labels.index('手动选择抖音号')]) if '手动选择抖音号' in labels else 'unknown'
        report_step(self.report,'reading_accounts',label='读取本商品可用抖音号',total=len(ids))
        observed=read_picker(op,self.pid,self.account)
        if not observed['accounts_complete']:
            raise SessionError(observed['message'],code='author_picker_unverified',kind='qianchuan')
        roster=observed['accounts']
        try:
            actors=_validate_accounts(roster,ids,report=self.report)
        except ValueError as exc:
            raise ProductDraftIssue(str(exc)) from exc
        original={r['id'] for r in roster if r['selected']}
        if not original.issubset(ids):
            raise ProductDraftIssue('该未提交草稿已有本次未勾选的抖音号。请核对草稿所属商品和当前选号。')
        missing=set(ids)-original
        page=first_account_page(op)
        if not page['records'] or page['records'][0]['id']!=roster[0]['id']:
            raise SessionError('专用选号面板未回读原名单的第一页。',code='author_picker_unverified',kind='qianchuan')
        seen=set()
        current=set(original)
        for page_index in range(1,len(roster)+2):
            report_step(self.report,'selecting_accounts',label='逐号核对本次所选抖音号',
                        current=len(current),total=len(ids),page=page_index)
            if (not page or page['total']!=len(roster) or page['selected']!=len(current) or
                not page['records'] or seen.intersection(r['id'] for r in page['records'])):
                raise SessionError('勾选期间官方分页或已选账号发生变化。',code='author_picker_unverified',kind='qianchuan')
            entries={r['id']:r for r in page['records']}
            for handle,r in entries.items():
                if (r['selected'] is not (handle in current) or (handle in ids and r['eligible'] is not True)):
                    raise ProductDraftIssue('本款抖音号授权或勾选状态发生变化。')
                if handle in missing:
                    report_step(self.report,'adding_account',account_id=handle,account_name=r.get('name',''),
                                label='勾选抖音号',current=len(current)+1,total=len(ids),page=page_index)
                    if not self.op('choose',handle=handle,previous=sorted(current))['ok']:
                        raise ValueError('未能选择本商品的目标授权号。')
                    current.add(handle)
                    wait(lambda:(x:=op('read')) and x['selected']==len(current) and
                         {v['id'] for v in x['records'] if v['selected']}==current.intersection(entries),
                         '目标抖音号未按完整 ID 回显勾选结果。')
            seen.update(entries)
            if not page['next']:
                break
            page=next_account_page(op,page)
        if seen!={r['id'] for r in roster} or current!=set(ids):
            raise ProductDraftIssue('本款候选或已选号与本轮逐页核对的名单不一致。')
        report_step(self.report,'confirming_accounts',label='确认所选抖音号',current=len(current),total=len(ids))
        if not self.op('accept')['ok']:
            raise ValueError('当前商品的完整抖音号名单未核实。')
        self._wait_main('确认本款所选抖音号后',owned=('为商品添加抖音号','选品抽屉'))
        return [dict(a,selected=True) for a in actors],scope

    def verify_roster(self,ids):
        op=self._account_picker()
        report_step(self.report,'verifying_accounts',label='回读抖音号勾选结果',total=len(ids))
        raw=read_picker(op,self.pid,self.account)
        okay=(raw['accounts_complete'] and {a['id'] for a in raw['accounts'] if a['selected']}==set(ids))
        if not self.op('cancel')['ok']:
            raise ValueError('无法关闭已回读的专用账号选择器。')
        self._wait_main('核对本款所选号并关闭面板后',owned=('为商品添加抖音号','选品抽屉'))
        if not okay:
            if raw['accounts_complete']:
                raise ProductDraftIssue('重新打开草稿后，该商品的已选抖音号与本次请求不一致。')
            raise SessionError('重新打开草稿后，可选抖音号名单尚未读全。',code='author_picker_unverified',kind='qianchuan')
        try:
            _validate_accounts(raw['accounts'],ids,report=self.report)
        except ValueError as exc:
            raise ProductDraftIssue(str(exc)) from exc
        report_step(self.report,'verifying_accounts',label='抖音号勾选结果已核对',current=len(ids),total=len(ids))

    def _set_switch(self,key,desired,label):
        report_step(self.report,'setting_option',label=label,value=desired)
        changed=self.op('switch',key=key,val=desired)
        if changed.get('changed'):
            self._wait_main('设置「'+label+'」后',key=key,desired=desired,
                            confirm_off=key in self._off_prompts and desired is False and changed.get('previous') is True)
        return changed

    def prepare(self,payload):
        self.report=payload.get('_report_phase',self.report)
        self.guard()
        ids=_wanted(payload.get('account_ids') or payload.get('author_ids'))
        fields={'budget':_setting(payload.get('budget'),'投放日预算'),'roi':_setting(payload.get('roi'),'综合营销 ROI')}
        name=payload.get('plan_name') or ''
        if not isinstance(name,str) or name.strip()!=name or len(name.encode('utf-16-le'))>100 or any(ord(c)<32 for c in name):
            raise ValueError('计划名称无效。')
        if name:
            fields['plan_name']=name
        auto=payload.get('auto_accounts') is True
        options=_options(payload)
        switches=dict(auto_accounts=auto,auto_budget=False,**options)
        actors,scope=self.roster(ids)
        issues=[]
        locked=[]
        filled=['商品 ID','抖音号']
        for key,desired in switches.items():
            label=(_OPTION_NAMES.get(key) or (_AUTO if key=='auto_accounts' else '开启智能防停投',))[0]
            if key=='auto_accounts' and auto and scope!='existing_only':
                issues.append('达人联投未明确仅使用已有授权。')
                continue
            changed=self._set_switch(key,desired,label)
            if changed.get('disabled') and key in _OPTION_NAMES:
                locked.append((key,desired,label))
            elif not changed['ok']:
                issues.append('无法唯一核实「'+label+'」开关。')
        for field_index,(key,value) in enumerate(fields.items(),1):
            report_step(self.report,'filling_field',label={'budget':'日预算','roi':'综合营销 ROI','plan_name':'计划名称'}[key],
                        value=value,current=field_index,total=len(fields))
            if not self.op('field',key=key,val=value)['ok']:
                issues.append('专用草稿缺少可编辑的'+{'budget':'日预算','roi':'综合营销 ROI','plan_name':'计划名称'}[key]+'控件。')
        self.verify_roster(ids)
        for key,desired,label in locked:
            changed=self._set_switch(key,desired,label)
            if changed.get('disabled'):
                current='开启' if changed['previous'] else '关闭'
                requested='开启' if desired else '关闭'
                raise ProductDraftIssue(f'千川已将本款所选抖音号的「{label}」锁定为{current}，本次要求{requested}。')
            if not changed['ok']:
                issues.append('无法唯一核实「'+label+'」开关。')
        add=payload.get('include_videos') is True
        inspect=add or bool(payload.get('check_video_availability') or payload.get('pause_when_empty'))
        results=[]
        if inspect:
            for a in actors:
                try:
                    materials=self._materials(a,actors)
                    r=materials.videos(add=add)
                except ProductDraftIssue:
                    raise
                except SessionError:
                    raise
                except (ValueError,RuntimeError,OSError) as exc:
                    r={'account_id':a['id'],'count':None,'added':None,'status':'unchecked','message':str(exc)}
                    issues.append(str(exc))
                results.append(r)
        else:
            results=[dict(account_id=a['id'],count=None,added=0,status='not_requested') for a in actors]
        report_step(self.report,'verifying_draft',label='回读预算、ROI、计划名称与开关')
        observed=self.op('settings')
        checks={k:(observed[k]==v if k=='plan_name' else _number(observed[k])==_number(v)) for k,v in fields.items()}
        filled.extend({'budget':'日预算','roi':'综合营销 ROI','plan_name':'计划名称'}[k] for k,ok in checks.items() if ok)
        settings={k:observed[k] for k in ('auto_accounts','auto_budget','commission','smart_coupon','aigc_creative',
                                           'timing','smart_assets_required')}
        settings['auto_authorization_scope']=scope
        videos_ok=inspect and len(results)==len(actors) and all(
            r.get('account_id')==a['id'] and type(r.get('count')) is int and r['count']>=0 and
            type(r.get('added')) is int and r['added']==(r['count'] if add else 0) for a,r in zip(actors,results))
        if auto and payload.get('pause_when_empty') and not any(type(r.get('count')) is int and r['count']>0 for r in results):
            videos_ok=False
            issues.append('达人联投的扩展账号尚未核对，无法登记无素材暂停。')
        complete=not issues and all(checks.values()) and all(observed[k] is v for k,v in switches.items()) and (not inspect or videos_ok)
        staged=bool(complete and name and observed['material_count']==sum(r['added'] for r in results))
        read_incomplete=(any(observed[k] is None for k in (*fields,*switches,'material_count')) or
                         any(_number(observed[k]) is None for k in ('budget','roi')) or
                         bool(name and not observed['plan_name']) or
                         inspect and any(type(r.get('count')) is not int or type(r.get('added')) is not int for r in results))
        if not complete and not issues:
            issues.append('专用草稿未回显本次请求的全部设置。')
        return dict(stage='filled' if complete else 'manual',staged=staged,read_incomplete=read_incomplete,
                    product_id=self.pid,account_id=self.account,
                    budget=observed['budget'],roi=observed['roi'],plan_name=observed['plan_name'],budget_verified=checks['budget'],
                    roi_verified=checks['roi'],include_videos=add,accounts=actors,author_ids=ids,selected_accounts=ids,
                    mall_badged_author_ids=[a['id'] for a in actors if a['mall']],settings=settings,filled=filled,
                    video_results=results,video_matches=results,all_videos_verified=videos_ok,videos_complete=videos_ok,
                    video_scope='selected_author_ids',message=' '.join(issues) or '已在工具箱专用草稿逐项回读。')

    def _materials(self,actor,actors):
        from qianchuan_web_materials import ProductMaterials
        def settled(library):
            self.closed.add('library' if library else 'material')
            self._wait_main('关闭本款主页视频库后' if library else '关闭本款素材面板后',
                            owned=('添加自选素材','我的视频'),
                            parent_status=(lambda:materials._op('status',verify_return=True)) if library else None)
        materials=ProductMaterials(self.page,self.pid,actor,actors,lambda:self.op('guard'),
            interaction_guard=lambda:self.op('materials_guard'),settle_after_close=settled,report=self.report)
        return materials

    def ready(self,request,proof):
        self.report=request.get('_report_phase',self.report)
        report_step(self.report,'verifying_draft',label='核对发布前的商品、抖音号及草稿')
        if proof.get('account_id')!=self.account or request.get('expected_account_id')!=self.account:
            raise SessionError('草稿回读所属广告账户与本次请求不一致。',code='account_mismatch',kind='qianchuan')
        if proof.get('product_id')!=self.pid or request.get('product_id')!=self.pid:
            raise SessionError('草稿回读所属商品与本次请求不一致。',code='draft_identity_mismatch',kind='qianchuan')
        if not proof.get('staged'):
            message=(proof.get('message') if proof.get('stage')!='filled' else
                     '草稿名称、逐号自选素材数及主表总数尚未完整回读。')
            if proof.get('read_incomplete') is True:
                raise self._read_error(message)
            raise ProductDraftIssue(message)
        ids=_wanted(request.get('account_ids'))
        self.verify_roster(ids)
        reports=proof['video_results']
        if {r.get('account_id') for r in reports}!=set(ids) or len(reports)!=len(ids):
            raise ValueError('缺少所选抖音号的逐号素材回执。')
        inspect=bool(request.get('include_videos') or request.get('pause_when_empty') or request.get('check_video_availability'))
        if inspect:
            if not proof['all_videos_verified']:
                raise self._read_error('所选抖音号的主页视频尚未完整回读。')
            actors=proof['accounts']
            rows={r['account_id']:r for r in reports}
            global_ids=set()
            for a in actors:
                before=rows[a['id']]
                selected=before.get('selected_ids')
                available=before.get('video_ids')
                if not isinstance(selected,list) or not isinstance(available,list):
                    raise self._read_error('缺少可逐条复核的作品 ID。')
                if (len(set(selected))!=len(selected) or len(set(available))!=len(available) or
                    any(not isinstance(i,str) or not re.fullmatch(r'[1-9]\d{5,19}',i) for i in selected+available) or
                    len(selected)!=before['added'] or len(available)!=before['count'] or
                    set(selected)!=(set(available) if request.get('include_videos') else set()) or
                    global_ids.intersection(selected)):
                    raise ProductDraftIssue('本款逐号作品 ID、数量或归属有冲突。')
                global_ids.update(selected)
                material=self._materials(a,actors)
                fresh=material.videos(add=False,expected=available)
                if sorted(fresh['selected_ids'])!=sorted(selected) or sorted(fresh['video_ids'])!=sorted(available):
                    raise ProductDraftIssue('发布前重新读取的本款可选或已选作品与草稿不一致。')
        report_step(self.report,'verifying_draft',label='核对发布前的设置与素材总数')
        exact=self.op('ready')
        settings=proof['settings']
        for key,wanted in dict(auto_accounts=request.get('auto_accounts') is True,auto_budget=False,**_options(request)).items():
            message='发布前未能回读「'+(_OPTION_NAMES.get(key) or (_AUTO if key=='auto_accounts' else '开启智能防停投',))[0]+'」设置。'
            if exact.get(key) is None or settings.get(key) is None:
                raise self._read_error(message)
            if exact[key] is not wanted or settings[key] is not wanted:
                raise ProductDraftIssue(message)
        if exact.get('timing') is None:
            raise self._read_error('发布前尚未回读投放时间设置。')
        if (not exact['smart_assets_required'] or exact['timing']!='long' or request.get('timing','long') not in ('long','long_term')
                or request.get('auto_accounts') and settings['auto_authorization_scope']!='existing_only'):
            raise ProductDraftIssue('智能优选素材、长期投放或已有授权范围未在专用草稿中确认。')
        if (exact.get('plan_name') is None or exact.get('material_count') is None or
                any(_number(exact.get(k)) is None for k in ('budget','roi'))):
            raise self._read_error('发布前计划名称、预算、ROI 或主表素材数尚未完整回读。')
        if (not request.get('plan_name') or exact['plan_name']!=request['plan_name'] or
                any(_number(exact[k])!=_number(request[k]) for k in ('budget','roi')) or
                exact['material_count']!=sum(r['added'] for r in reports)):
            raise ProductDraftIssue('发布前计划名称、预算、ROI 或主表素材数与请求不一致。')
        return exact

    def success_ids(self,request):
        from qianchuan_workbench_receipt import _success_id
        u=urlsplit(self.page.url())
        path=u.path.rstrip('/')
        if (owner(u.geturl())!=self.account or parse_qs(u.query,keep_blank_values=True).get('aavid')!=[self.account] or
                path not in (PRODUCT,'/overall-prom') or
                u.fragment and (path!='/overall-prom' or u.fragment!='?overallPromViewTab=plan')):
            return set()
        messages=self.page.evaluate(SUCCESS,None) or []
        return {pid for words in messages if (pid:=_success_id(words,request))} if self.page.url()==u.geturl() else set()

    def publish_once(self,request,exact,before):
        self.report=request.get('_report_phase',self.report)
        token=uuid.uuid4().hex
        allowed=request.get('accept_delivery_conflicts') is True
        document=self.page.url()
        report_step(self.report,'submitting',label='提交本条计划')
        if not self.op('publish',exact=exact,attempt=token,allowed=allowed).get('issued'):
            raise ValueError('专用草稿未能回读发布响应。')
        self._submission_note(request,'primary_dispatched')
        try:
            return self._delivery_receipt(request,before,document,token,allowed)
        except PageTransition:
            # The official form redirects to the list after saving. A navigation during
            # receipt observation must hand off to the exact-product lookup without resubmitting.
            self._submission_note(request,'receipt_navigation')
            return None

    @staticmethod
    def _submission_note(request,code):
        report=request.get('_report_submission')
        if report:
            report(code)

    def _delivery_receipt(self,request,before,document,token,allowed):
        report_step(self.report,'checking_receipt',label='等待千川返回本条计划回执')
        deadline=time.monotonic()+self._response_wait
        action=None
        cancelled_at=None
        while time.monotonic()<deadline:
            fresh=self.success_ids(request)-before
            if fresh:
                self._submission_note(request,'receipt_verified' if len(fresh)==1 else 'receipt_multiple')
                return next(iter(fresh)) if len(fresh)==1 else None
            if self.page.url()==document and action!='confirmed':
                op='delivery_cancelled' if action=='cancelled' else 'delivery_probe'
                try:
                    state=self.op(op,attempt=token).get('state')
                except SessionError:
                    state='unknown'
                if action=='cancelled':
                    if state=='cancelled':
                        if cancelled_at is None:
                            cancelled_at=time.monotonic()
                        elif (time.monotonic()-cancelled_at>=.2 and not self.success_ids(request)-before
                              and self.page.url()==document):
                            self._submission_note(request,'conflict_cancelled')
                            raise DeliveryConflictConfirmationRequired(
                                '千川提示发布可能删除互斥的全域计划，并终止不可恢复的小店随心推订单。已取消本次确认并回读原草稿。')
                    else:
                        cancelled_at=None
                elif state=='conflict':
                    self._submission_note(request,'conflict_detected')
                    selected='delivery_confirm' if allowed else 'delivery_cancel'
                    report_step(self.report,'confirming_conflict',
                                label='确认投放互斥，继续发布' if allowed else '取消投放互斥，保留本款草稿')
                    if self.op(selected,attempt=token,allowed=allowed).get('state')!='dispatched':
                        self._submission_note(request,'confirmation_unverified')
                        return None
                    action='confirmed' if allowed else 'cancelled'
                    if allowed:self._submission_note(request,'conflict_confirmed')
                    report_step(self.report,'checking_receipt',
                                label='等待互斥确认后的官方回执' if allowed else '核对互斥取消结果')
                    deadline=time.monotonic()+self._response_wait
            time.sleep(.12)
        self._submission_note(request,'receipt_timeout' if action=='confirmed' else 'confirmation_unverified')
        return None


@contextmanager
def prepare_for_publish(page,request):
    draft=Draft(page,request['product_id'],request['expected_account_id'],report=request.get('_report_phase'))
    proof=draft.prepare(request)
    exact=draft.ready(request,proof)
    before=draft.success_ids(request)
    invoked=False
    def submit():
        nonlocal invoked
        if invoked:
            raise ValueError('本款已经请求发布，请核对回执。')
        invoked=True
        return draft.publish_once(request,exact,before)
    try:
        yield proof,submit
    finally:
        invoked=True
