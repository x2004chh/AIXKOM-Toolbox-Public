import {useFeedback, ERROR_MS, NOTICE_MS} from '../../useFeedback.js';
import {PublishHistory,submitted,inWorkbench} from './PublishHistory.jsx';
import {useRecords} from '../../Records.jsx';
import React, { useEffect, useRef } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import {Player, useWarmPreviews} from './Player';
import Preview from './Proof';
import HistoryStyle from './HistoryStyle';
import styles from './publish.css?raw';
import {calendarGroups} from './calendarGroups.js';
import {timingMode,quotaWarnings,timersSummary,forecast} from './timingMode.js';

const scoped =
  styles.replace(/\bhtml(?=\s*\{)/g, ':host') +
  `
:host{display:block;flex:1;min-width:0;min-height:0;contain:layout paint;isolation:isolate;--top:0px;color-scheme:light}
#panel,.shell{height:100%;min-height:0}
.shell{display:flex;align-items:stretch;overflow:hidden;padding:0}
.shell aside{inset:auto;position:static;flex:0 0 90px}
main{flex:1;min-width:0;overflow:auto;margin:0;scrollbar-gutter:stable}
main header{padding-bottom:0;margin-bottom:0;min-height:72px}
.targets{flex-wrap:wrap;max-height:168px;overflow:auto}.connection{display:flex;align-items:center;justify-content:flex-end;gap:12px;margin:0 0 8px}
.onboarding{margin-bottom:16px}
.onboarding h2{display:flex;align-items:center;gap:8px;margin:0 0 6px}
.onboarding label{display:flex;align-items:center;gap:10px;color:#5b5c56;font-size:14px}
.onboarding select{min-width:130px;max-width:220px}
.onboarding .quiet{padding:4px 0;font-size:13px}
.connection .quiet{padding:4px 8px;font-size:12px}
.notice,.dbody,.panel{overflow-wrap:anywhere}
.row .avatar.big{width:26px;height:26px}
.empty{text-align:center;padding:55px 15px}.empty small{margin-top:9px}
.rename,.dayname{margin:19px 0 12px}.panel textarea{width:100%;margin:10px 0}
.row button span{overflow-wrap:anywhere}.dayname{background:#f6f5f2;padding:8px}
.shell .table .row .media .clip{min-width:0;display:block}
.shell .row .media strong,.shell .row .media small{white-space:nowrap;display:block;text-overflow:ellipsis;overflow:hidden}
.shell .calTools{gap:9px;flex-wrap:wrap;margin-bottom:12px}
.shell .calTools h3{margin:0}
.shell .calTools select{max-width:220px;width:auto}
.shell .calGrid{display:grid;grid-template-columns:repeat(7,minmax(0,1fr));gap:5px}
.shell .calGrid>small{text-align:center;padding:4px}
.shell .calCell{display:flex;flex-direction:column;align-items:stretch;justify-content:flex-start;gap:6px;padding:7px 10px;min-height:66px;white-space:normal;border:1px solid #ecebe5;background:#faf9f7;text-align:left}
.shell .calCell.outside{color:#aaa;background:white}
.shell .calCell[aria-pressed=true]{border-color:#30342f;box-shadow:inset 0 0 0 1px #30342f;background:#eeefe9;color:#202520}
.shell .calCell:hover{background:#eeefe9}
.shell .calCell em,.shell .calCell i{font-style:normal;margin-left:7px;font-size:12px;color:#965215}
.shell .calCell span{font-size:13px}
.shell .calCell em,.shell .done{color:#217449}
.shell .calAccounts{display:flex;align-items:center;gap:7px;flex-wrap:wrap;margin:12px 0 4px}
.shell .calAccounts button{display:inline-flex;align-items:center;gap:7px;max-width:100%;padding:5px 10px;font-size:13px;border-radius:8px}
.shell .calAccounts button[aria-pressed=true]{border-color:#596356;background:#eef0ea;color:#222923;font-weight:600}
.shell .calAccounts .avatar.big,.shell .calGroupHead .avatar.big{display:inline-grid;flex:none;width:24px;height:24px;font-size:12px}
.shell .calAccounts .avatar i{display:none}
.shell .calAccounts b{font-variant-numeric:tabular-nums;color:#646a5e}
.shell .calGroup{margin-top:15px;border:1px solid var(--line);border-radius:11px;overflow:hidden}
.shell .calGroupHead{width:100%;display:flex;align-items:center;gap:10px;text-align:left;flex-wrap:wrap;white-space:normal;padding:12px 15px;border:0;border-radius:0;background:#f6f5f1;font-size:14px;height:auto}
.shell .calGroupHead:hover{background:#efefe9}
.shell .calGroupHead .avatar.big{width:34px;height:34px;font-size:14px}
.shell .calGroupHead .calIdentity{flex:1 1 170px;min-width:0}
.shell .calGroupHead .calIdentity strong{font-size:15px;overflow-wrap:anywhere}
.shell .calGroupHead small{display:block;font-size:12px;margin-top:3px;color:#696b64}
.shell .calGroupHead .calCounts{display:flex;flex-wrap:wrap;align-items:center;gap:6px 12px;font-weight:500;font-size:13px;font-variant-numeric:tabular-nums}
.shell .calGroupHead .calCounts span{white-space:nowrap}
.shell .calCounts .attention{color:#9f4b12}
.shell .calCounts .running{color:#315b93}
.shell .calGroupHead[aria-expanded=false] svg{transform:rotate(-90deg)}
.shell .calGroupBody{padding:0 14px}
.shell .calGroupBody .planLine:last-child{border-bottom:0}
.shell .calGroupBody .planLine>b{min-width:42px;font-variant-numeric:tabular-nums}
.shell .calGroupBody .planLine .timeMode{margin-left:0}
.shell .calGroupBody .proofName{background:transparent}
.shell .calGroupBody .planLine small{margin-top:4px}
.shell .calScope{display:block;color:#686961;margin:8px 0;font-size:12px}
.shell .calEmpty{padding:25px;text-align:center;color:#75756f}
.shell .planLine{flex-wrap:wrap;gap:10px;align-items:center}
.shell .planLine .clip{min-width:130px;flex:1 1 230px}
.shell .planState{max-width:32%;font-size:13px;white-space:normal;line-height:1.55}
.shell .planLine .proofName{max-width:100%;overflow:hidden;text-overflow:ellipsis;white-space:nowrap;padding:0;text-align:left;border:0;font-weight:600}
.shell .planLine small{display:block;white-space:nowrap;overflow:hidden;text-overflow:ellipsis}
@media(max-width:950px){.shell .calCell{padding:6px}.shell .calCell i{display:block;margin:2px 0}.shell .planState{max-width:100%}}
#failure{position:absolute;z-index:60;left:50%;transform:translateX(-50%);bottom:72px;max-width:85%;padding:12px 18px;background:#fff5ef;border:1px solid #e9c4ac;border-radius:9px;color:#913f14;box-shadow:0 4px 18px #23190d12}
button.publishNotice{display:flex;align-items:center;justify-content:space-between;gap:12px;max-width:min(85%,640px);height:auto;line-height:1.55;text-align:left;white-space:normal;cursor:pointer;overflow-wrap:anywhere}
button.publishNotice.notice{background:#efede6;color:#52554d;border:1px solid var(--line)}
button.publishNotice svg{width:16px;height:16px;flex:none;opacity:.75}
button.publishNotice:hover svg,button.publishNotice:focus-visible svg{opacity:1}
button.publishNotice:focus-visible{outline:2px solid #8a4935;outline-offset:3px}
.shell button.thumb{position:relative;border:none;min-height:0;min-width:0;padding:0;overflow:hidden;cursor:pointer;background:#292927;color:white;isolation:isolate}
.shell button.thumb:after{content:'';position:absolute;inset:0;background:linear-gradient(transparent 52%,#0009);pointer-events:none}
.shell button.thumb small{z-index:2;color:#fff;pointer-events:none}
.shell button.thumb .playMark{position:absolute;top:44%;left:50%;transform:translate(-50%,-50%);background:#1119;color:white;padding:4px;border-radius:50%;transition:transform .12s;z-index:1}
.shell button.thumb:is(:hover,:focus-visible) .playMark{transform:translate(-50%,-50%) scale(1.18);background:#111d}
.shell .row .media{display:flex;align-items:center;min-width:0}
.shell .row .media button.clip{display:block;text-align:left;border:0;background:none;padding:0;min-width:0}
.shell dialog.clipPlayer{margin:auto;border:0;border-radius:16px;background:white;color:#252725;padding:0;width:min(860px,88vw);max-height:94vh;overflow:hidden;box-shadow:0 20px 90px #0005}
.shell dialog.clipPlayer::backdrop{background:#151518aa}
.shell .clipPlayer>.flex{padding:12px 18px;gap:16px}
.shell .clipPlayer button{padding:6px;border:0;background:#f4f3ef}
.shell .clipPlayer small{display:block;margin-top:3px}
.shell .clipPlayer video:not([hidden]){display:block;width:100%;height:min(74vh,880px);object-fit:contain;background:#111}
.shell .timeMode{display:inline-block;vertical-align:middle;white-space:nowrap;font-size:11px;font-weight:600;line-height:18px;padding:0 4px;border-radius:5px;background:#efefec;color:#585c59}
.shell .timeMode.platform{color:#315d92;background:#eaf1fa}
.shell .timeMode.local{color:#8e5019;background:#fff0d8}
.shell .timeMode.pending{color:#a24526;background:#ffebe4}
.shell .table .row>.time{display:flex;flex-direction:column;align-items:flex-start;gap:3px;padding:3px 0;overflow:visible}
.shell .table .row>.time>span:first-child{white-space:nowrap;display:flex;align-items:baseline;gap:5px}
.shell .table .row>.time small{display:inline;margin:0}
 .shell .cartPanel{padding:13px 16px;margin:12px 0;background:white;border:1px solid var(--line);border-radius:12px}
.shell .cartPanel .cartHead{display:flex;align-items:center;gap:12px;flex-wrap:wrap;margin-bottom:8px}
.shell .cartPanel .cartHead small{flex:1;margin:0;font-size:12px}
.shell .cartPanel .cartHead button{padding:4px 10px;font-size:12px;min-height:30px}
.shell .cartGrid{display:grid;grid-template-columns:repeat(auto-fit,minmax(min(100%,300px),1fr));gap:8px}
.shell .cartStat{background:#f8f8f5;border:1px solid #edede7;border-radius:9px;padding:10px 13px;min-width:0}
.shell .cartStat .cartName{display:flex;align-items:center;gap:8px}
.shell .cartStat .cartName strong{flex:1;overflow:hidden;text-overflow:ellipsis;white-space:nowrap;font-size:14px}
.shell .cartStat .cartName .avatar.big{width:26px;height:26px;font-size:12px;flex:0 0 26px}
.shell .cartStat .cartName b{font-size:15px;font-variant-numeric:tabular-nums;color:#21674c}
.shell .cartStat .cartName b.warn,.shell .cartStat small.warn{color:#a05212}
.shell .cartStat small{font-size:12px;line-height:1.55;margin:5px 0 0;color:#62645e;white-space:normal;display:block}
.shell .cartStat .bar{height:4px;border-radius:4px;background:#e6e5de;margin:9px 0 7px;overflow:hidden}
.shell .cartStat .bar i{display:block;background:#37815d;height:100%;border-radius:4px}
.shell .timingHelp{display:flex;flex-wrap:wrap;align-items:center;gap:5px 9px;font-size:12px;color:#646661;line-height:1.6;margin:0 0 10px}
.shell .mini .timeMode{margin-inline:5px}
.shell .mixHint{padding:0 20px 12px;color:#696c65;font-size:13px;line-height:1.6}
.shell .mixKind{display:inline-block;margin-right:6px;padding:1px 5px;border-radius:5px;background:#efefeb;color:#565b54;font-size:12px;font-weight:600;vertical-align:1px}
.shell .mixKind.talk{background:#e6f2eb;color:#286347}
.shell .speechNotice{display:flex;align-items:center;gap:12px;background:#fff8eb;border:1px solid #eddbb9;border-radius:10px;padding:11px 14px;color:#83521d;margin:10px 0;font-size:14px;grid-column:1/-1;overflow-wrap:anywhere}
.shell .speechNotice small{display:block;margin-top:4px;color:#775b3c;line-height:1.55}
.shell .speechNotice button{flex:none}
.shell .speechNotice label{margin:12px 0 0}
.historyStyle .toneGroups{background:white;border-radius:9px;border:1px solid #e2e1da;margin:9px 0;max-height:290px;overflow:auto}
.historyStyle .toneGroups summary{cursor:pointer;font-size:13px;padding:10px 12px}
.historyStyle .toneGroups details{border-top:1px solid #eeede8}
.historyStyle .toneGroups details small{padding:0 13px}
.historyStyle{border:1px solid #deded8;border-radius:12px;background:#faf9f7;padding:15px;margin:16px 0}
.shell .historyStyle h3{margin:0;font-size:16px;gap:7px}
.shell .historyStyle .between select{width:auto;max-width:46%;font-size:13px}
.shell .historyStyle .historyActions{flex-wrap:wrap;gap:7px;margin-top:12px}
.shell .historyStyle small{display:block;line-height:1.65;margin:7px 0}
.shell .historyStatus:not(:empty){margin:12px 0;font-size:13px;line-height:1.55;color:#246546}
.shell .historyStyle textarea{min-height:62px;resize:vertical;line-height:1.55}
.shell .historyStyle textarea:not([name]){min-height:106px}
.shell .historyStyle label{font-size:14px;margin:10px 0}
@media(max-width:860px){.shell{flex-direction:column}.shell aside{flex:0 0 auto}}
`;

import { createPortal } from 'react-dom';
import {
  LayoutGrid,
  CalendarDays,
  Package,
  Users,
  SlidersHorizontal,
  ListChecks,
  RefreshCcw,
  FileVideo, Play,
  FolderOpen,
  Download,
  Plus,
  Clock3,
  ShoppingBag,
  Cpu,
  Sparkles,
  Check,
  Pencil,
  ChevronLeft, ChevronRight, ChevronDown,
  X,
  ArrowRight,
} from 'lucide-react';

const labels = ['发布工作台', '排期日历', '商品库', '账号管理', '规则中心', '任务与通知'];
const icons = [LayoutGrid, CalendarDays, Package, Users, SlidersHorizontal, ListChecks];
const states = ['全部视频', '待处理', '已就绪', '已排期'];
const ratio = ([x, y]) => (y ? '销量前二 · ' + x + '∶' + y : '全部挂销量第一');
const link = (v, r, id = r.product) =>
  v.catalog.find((g) => g.id === id && g.shop === r.shop && g.sku === r.sku);
const pad = (n) => String(n).padStart(2, '0');

function B({ act, c = '', icon: Icon, children, ...props }) {
  return (
    <button type="button" className={c} data-act={act} {...props}>
      {Icon && <Icon size={17} />}
      {children}
    </button>
  );
}
function Field({ name, label, value, type = 'text', ...props }) {
  return (
    <label>
      {label}
      {type === 'area' ? (
        <textarea name={name} defaultValue={value} {...props} />
      ) : (
        <input name={name} type={type} defaultValue={value} {...props} />
      )}
    </label>
  );
}
function Options({ name, list, value, change, onChange }) {
  return (
    <select key={value} name={name} defaultValue={value} data-change={change} onChange={onChange}>
      {list.map((s, i) => (
        <option key={i} value={i}>
          {s}
        </option>
      ))}
    </select>
  );
}
function Paged({items,children}){
  const [at,change]=React.useState(0), size=30, pages=Math.ceil(items.length/size), index=Math.max(0,Math.min(pages-1,at));
  return <>{pages>1 && <div className="flex" style={{padding:'12px 14px'}}>
    <small className="grow">共 {items.length} 条 · 每页 {size} 条　全选和批量操作包含其余页</small>
    <button disabled={!index} onClick={()=>change(index-1)}>上一页</button>
    <span>{index+1} / {pages}</span>
    <button disabled={index+1>=pages} onClick={()=>change(index+1)}>下一页</button>
  </div>}{items.slice(index*size,index*size+size).map((x,i)=>children(x,index*size+i))}</>
}
function Avatar({ a }) {
  return (
    <span className="avatar big">
      {a.photo ? <img
        style={{ borderRadius: '50%', width: '100%', height: '100%' }}
        src={'data:image/jpeg;base64,' + a.photo}
        alt=""
      /> : a.name.slice(0,1)}
      <i className={a.online ? '' : 'off'} />
    </span>
  );
}
function Thumb({ r }) {
  return (
    <button type="button" className="thumb" data-preview={r.id} aria-label={"预览视频 "+r.name} title="预览视频">
      <Play className="playMark" size={21} fill="currentColor"/>
      {r.thumb ? <img alt="" src={'data:image/jpeg;base64,' + r.thumb} /> : <FileVideo />}
      <small>
        {pad(Math.floor(r.len / 60))}:{pad(r.len % 60)}
      </small>
    </button>
  );
}
function Targets({ v }) {
  return (
    <div className="pickbar">
      <div className="pickname">
        <strong>导入账号</strong>
        <small>可多选 · 仅影响新导入</small>
      </div>
      <div className="targets">
        {v.accounts.map((a, i) => (
          <B
            key={i}
            c={'target ' + (v.targets[i] ? 'checked' : '')}
            act={'target:' + i}
            aria-pressed={v.targets[i]}
          >
            <Avatar a={a} />
            <span>
              <b>{a.name}</b>
              <small>抖音 · {v.shops[a.cfg.shop]}</small>
            </span>
            <span className="tick">{v.targets[i] && <Check size={14} />}</span>
          </B>
        ))}
      </div>
    </div>
  );
}
const tiers=['待核对粉丝档位','不足 1,000 粉 · 每周 1 条','1,000–2,999 粉 · 每日 2 条','3,000–9,999 粉 · 每日 5 条','1 万粉及以上 · 每日 10 条'];
function CartLimits({account, onError}) {
  const {cfg,quota:q}=account;
  const [tier,setTier]=React.useState(cfg.quota.tier);
  const [cap,setCap]=React.useState(String(cfg.quota.cap??''));
  const [external,setExternal]=React.useState(String(q.outsideToday));
  const [openedDay]=React.useState(q.date);
  useEffect(()=>setExternal(String(q.outsideToday)),[q.date,q.outsideToday]);
  const [adjusted,setAdjusted]=React.useState(false);
  const max=q.tierLimits[tier];
  const span=tier===1?'每周':'每天';
  const invalid=!/^\d+$/.test(external)||Number(external)>100;
  useEffect(()=>onError(invalid),[invalid,onError]);
  function changeTier(e) {
    const next=Number(e.target.value);
    const trim=Number(cap)>q.tierLimits[next];
    if(trim)setCap(next?String(q.tierLimits[next]):'');
    setAdjusted(trim);
    setTier(next);
  }
  return <section className="cartLimits">
    <h3>挂车额度</h3>
    <label>抖音粉丝档位
      <select name="tier" value={tier} onChange={changeTier}>
        {tiers.map((name,i)=><option value={i} key={i}>{name}</option>)}
      </select>
    </label>
    <div className="limitFields">
      <label>挂车上限
        <select name="cap" value={cap} disabled={!tier} onChange={e=>{setCap(e.target.value);setAdjusted(false)}}>
          <option value="">{tier?'跟随档位 · '+span+' '+max+' 条':'请先选粉丝档位'}</option>
          {Array.from({length:max},(_,i)=><option key={i} value={i+1}>{span} {i+1} 条</option>)}
          {(tier>0||cap==='0')&&<option value="0">暂停挂车</option>}
        </select>
      </label>
      <label>今日其他渠道已用（条）
        <input name="external" type="number" min="0" max="100" step="1" value={external}
          aria-invalid={invalid} onChange={e=>setExternal(e.target.value)}/>
      </label>
    </div>
    <input name="quotaDate" type="hidden" value={q.date} readOnly/>
    {openedDay!==q.date&&<small className="warn">已跨日，其他渠道已用次数已切换到今天，请核对。</small>}
    {invalid&&<small className="warn" role="alert">其他渠道已用次数请填写 0 至 100 的整数，没有请填 0。</small>}
    <div className="limitNote" aria-live="polite">
      {!tier?<span className="warn">未选档位也能保存排期和店铺规则。挂车视频暂不安排，不挂车视频不受影响。</span>
        :<><strong>{cap==='0'?'已选择暂停挂车':'挂车上限 · '+span+' '+(cap||max)+' 条'}</strong>
          {adjusted&&<span className="warn"> 原上限超出新档位，已调整为 {max} 条。</span>}
          {tier===cfg.quota.tier&&cap===String(cfg.quota.cap??'')&&external===String(q.outsideToday)&&<div><Quota account={account} detail/></div>}
        </>}
    </div>
    <small>挂车上限只限制带商品的作品。每天视频总数在下方「排期规则」设置。其他渠道只填手机或其他工具今日已提交的挂车数量，与自动识别数取较大值，按北京时间估算。</small>
  </section>;
}
function Quota({account,detail=false}) {
  const {cfg,quota:q}=account;
  if(!cfg.quota.tier) return <span className="warn">挂车档位待设置</span>;
  return <span className={(q.freeNow??q.remaining)?'':'warn'}>
    {cfg.quota.tier===1?'本周':'今日'}挂车可用 {q.freeNow??q.remaining}/{q.limit}{q.freeNow<q.remaining&&<span> · 已预留 {q.remaining-q.freeNow}</span>}
    {detail&&'　已提交 '+q.used+' · 其他渠道 '+q.external+' · 待核对 '+q.held+' · 本地待提交 '+q.pending+(q.stopped?' · 未点击发布 '+q.stopped:'')}
  </span>;
}
function CartPanel({v}){
  if(!v.accounts.length)return null;
  const loading=v.accounts.some(a=>a.quota.scan?.loading);
  return <section className="cartPanel" aria-label="各账号挂车名额">
    <div className="cartHead"><strong>今日挂车名额</strong>
      <small>按提交日估算 · 待核对和预留已扣除，确认后不重复扣减</small>
      <B act="refreshquota" icon={RefreshCcw} disabled={v.busy||loading}>{loading?'正在核对作品':'刷新名额'}</B>
    </div>
    <div className="cartGrid">{v.accounts.map((a,i)=>{
      const q=a.quota,s=q.scan||{}, left=q.freeNow??q.remaining;
      const reserved=Math.max(0,q.remaining-left);
      const current=s.checked?.slice(0,10)===v.today;
      const updated=s.updated?.slice(0,10)===v.today ? s.updated.slice(11,19) : '';
      const message=s.loading?'正在同步作品…':s.failed?'同步失败，保留上次数据':!current?'尚未核对今日作品':!s.complete?'已读取部分作品':'作品已同步';
      return <div className="cartStat" key={i}>
        <div className="cartName"><Avatar a={a}/><strong title={a.handle}>{a.name}</strong>
          <b className={left?'':'warn'}>{a.cfg.quota.tier?(a.cfg.quota.tier===1?'本周':'今日')+'预计剩 '+left+' / '+q.limit:'档位待设置'}</b>
        </div>
        <div className="bar"><i style={{width:(q.limit?left/q.limit*100:0)+'%'}}/></div>
        <small aria-live="polite">已确认 {q.used} · 其他渠道 {q.external} · 待核对 {q.held} · 已预留 {reserved}</small>
        <small className={s.failed||!s.loading&&(!current||!s.complete)?'warn':''}>
          {message}{current && !s.loading && ' '+s.checked.slice(11,19)}
          {s.verifying?' · 正在核对回执':s.sending?' · 正在提交':updated?' · 名额更新 '+updated:''}
        </small>
        {(q.detected>0||q.stopped>0)&&<small>自动识别其他渠道 {q.detected||0} 条{q.estimated>0?'（含 '+q.estimated+' 条推算提交日）':''}{q.stopped>0?' · 未点击发布 '+q.stopped+' 条（不扣名额）':''}</small>}
      </div>
    })}</div>
  </section>
}
function Batch({ v, scope }) {
  const a = v.targets.indexOf(true),
    [n, total] = v.progress;
  const pending = scope.some((r) => !r.processed),
    can = scope.some((r) => r.canWrite);
  const checkingOnly = pending && scope.every(r=>r.transcribed);
  const cached = new Set(v.rows.filter(r=>r.visible && r.reused).map(r=>r.name)).size;
  const needsReview=scope.filter(r=>r.risks.length&&!r.voiceReviewed);
  const blocked=scope.find(r=>r.draftBlock);
  const reason=v.busy?'正在处理任务，请稍候':!scope.length?'请选择未排期的视频':
    pending?'请先完成素材识别':can?'':blocked?blocked.draftBlock:'已有文案或标题，可点「重新生成」';
  const review=needsReview[0];
  return (
    <>
      <div className="drop">
        <span className="dropicon">
          <FileVideo />
        </span>
        <span className="grow">
          <strong>拖入下载好的视频</strong>
          <small>支持 MP4、MOV、M4V、WebM，优先读同目录同名字幕 · 按各账号的挂车规则匹配商品</small>
        </span>
        <B act="folder" icon={FolderOpen} disabled={v.busy || a < 0}>
          导入文件夹
        </B>
        <B act="file" c="primary" icon={Plus} disabled={v.busy || a < 0}>
          导入视频
        </B>
      </div>
      <CartPanel v={v}/>
      <div className="actionline">
        <div className="rulesSummary">
          {v.accounts.map(
            ({ name, cfg }, i) =>
              v.targets[i] && (
                <B key={i} act={'account:' + i} c="bare" icon={Clock3}>
                  {name}　{ruleSummary(cfg)}
                </B>
              ),
          )}
          {a < 0 && <span className="warn">{v.accounts.length?"请先勾选发布账号":"请先在账号管理中添加发布账号"}</span>}
        </div>
        <B disabled={!v.accounts.length} act={'account:' + Math.max(0, a)} icon={SlidersHorizontal}>
          店铺、挂车与排期
        </B>
      </div>
      <section className="batchbar">
        <div className="stepset">
          <div className="controlset">
            <label className="dateCtl">
              <CalendarDays />
              发布日期
              <input
                key={v.day}
                type="date"
                name="day"
                data-change="date"
                defaultValue={v.day}
                min={v.today}
                max={v.last}
              />
            </label>
            <div className="dayquick">
              {['今天', '明天', '后天'].map((t, i) => (
                <B
                  key={i}
                  act={'date:' + i}
                  c={v.day === [v.today, v.tomorrow, v.afterTomorrow][i] ? 'on' : ''}
                >
                  {t}
                </B>
              ))}
            </div>
            <B act="schedule" icon={Clock3} disabled={!scope.length} title="按账号智能打散，已确认的时间不变">
              应用定时规则
            </B>
          </div>
          <div className="controlset">
            <b className="smallcap">
              <ShoppingBag />
              链接分配
            </b>
            <Options name="mode" value={v.mode} list={v.ratios.map(ratio)} change="mode" />
            <B act="preview" disabled={!scope.some(r=>r.linked)}>
              预览分配
            </B>
          </div>
        </div>
        <div className="mixHint">智能打散 · 导入或应用定时规则时，按账号优先交替口播与展示，尽量错开同货号。挂车按账号设置。</div>
        <div className="airow">
          <div className="grow">
            <div className="between">
              <b className="flex">
                <Cpu />
                {v.connecting ? '正在核对账号与本机模型' : v.busy ? '本地模型' : checkingOnly ? '口播检查' : '素材识别'}
                {v.connecting ? '' : v.busy
                  ? '处理中'
                  : pending
                    ? '待处理'
                    : !total
                      ? '待导入'
                      : n === total
                        ? '处理完成'
                        : '待核对'}
              </b>
              <span className="percent">
                {n} / {total}　{Math.floor((n * 100) / (total || 1))}%
              </span>
            </div>
            <progress max={total || 1} value={n} />
            <small>
              {total && (v.connecting || !v.busy) && n === total ? '已保存识别结果，无需重复转录' :
                checkingOnly ? '转录已保存，只需继续检查口播' :
                v.connecting ? '正在读取已保存的任务' : '转录与字幕　›　口播检查'}
              {!!cached && '　·　复用转录 ' + cached + ' 条'}
              {v.model && '　·　' + v.model}
            </small>
          </div>
          <div className="genactions">
            <div className="flex">
              {pending && (
                <B act="scan" disabled={v.busy}>
                  继续处理
                </B>
              )}
              <B act={'pref:' + Math.max(0, a)} c="quiet" icon={SlidersHorizontal}>
                生成偏好
              </B>
              <B act="write" icon={Sparkles} c="primary fillAI" title={reason||'生成文案、话题和商品标题'} disabled={!!reason}>
                一键 AI 生成
              </B>
            </div>
            {reason&&!v.busy ? <small className="warn" role="status">{reason}</small> :
              <small>视频文案 · 最多 5 个 #话题 · 商品标题最多 10 字</small>}
            {v.accounts.some((a,i)=>v.targets[i]&&a.cfg.tone?.enabled)&&<small>参考历史风格 · {v.accounts.filter((a,i)=>v.targets[i]&&a.cfg.tone?.enabled).map(a=>a.name).join('、')}</small>}
          </div>
        </div>
        {review&&!v.busy&&<div className="speechNotice">
          <div className="grow"><strong>{needsReview.length} 条口播待复核</strong>　「{review.risks.join('、')}」
            <small>{can?'可以先生成草稿，AI 会避开标记用语。':'请回听原声。'}排期前请逐条复核，原视频不会改变。</small>
          </div>
          <B act={'edit:'+review.id}>复核口播</B>
        </div>}
      </section>
      <div className="batchscope">
        <div className="flex">
          <select key={v.batch} name="batch" data-change="batch" defaultValue={v.batch}>
            <option value="0">全部批次</option>
            {!!v.batch&&!v.rows.some(r=>r.batch===v.batch)&&<option value={v.batch}>空批次 · 等待导入</option>}
            {[...new Set(v.rows.map((r) => r.batch))]
              .sort((a, b) => b - a)
              .map((id) => (
                <option key={id} value={id}>
                  第 {id} 批
                </option>
              ))}
          </select>
          <small>
            操作{v.selected.length ? '已选' : '列表'} {scope.length} 条 · 保留已排期
          </small>
        </div>
        <div className="flex">
          <B act="moveaccount" icon={Users} disabled={!scope.length || v.busy}>换账号</B>
          <B act="moveshop" icon={Package} disabled={!scope.length || v.busy}>换店铺</B>
          <B act="confirmremove" c="quiet" disabled={!v.selected.length}>
            移出
          </B>
          <B act="approvewrite" icon={RefreshCcw} c="quiet" disabled={pending || !scope.some(r=>!r.draftBlock) || v.busy}>
            重新生成
          </B>
          <B act="nav:4" c="quiet" icon={SlidersHorizontal}>
            管理规则包
          </B>
        </div>
      </div>
    </>
  );
}
function TimeMode({r}) {
  const mode=timingMode(r);
  return mode && <span className={'timeMode '+mode[0]} title={mode[2]}>{mode[1]}</span>;
}
function TimingHelp({v,rows}) {
  const planned=rows.filter(r=>r.time&&!r.expired&&!r.delivery&&!r.armed&&!r.inFlight);
  const local=planned.filter(r=>(r.forecast||'')==='local'||!r.forecast&&r.localDue).length;
  const platform=planned.filter(r=>r.forecast==='platform'||!r.forecast&&!r.localDue).length;
  const defer=planned.filter(r=>r.forecast==='defer').length;
  const skip=rows.filter(r=>r.forecast==='skip').length;
  return <>
    {(planned.length>0||skip>0) && <div className="timingHelp">
      <span className="timeMode platform">预计平台定时 {platform} 条</span>
      <span className="timeMode local">预计软件定时 {local} 条</span>
      {!!defer&&<span className="timeMode local">预计跨天续交 {defer} 条</span>}
      {!!skip&&<span className="timeMode pending">名额不足 {skip} 条 · 请调整日期</span>}
      <span>提交前为预计方式。距发布不足 2 小时 5 分钟时改用软件定时，需授权并保持工作台运行。</span>
    </div>}
    {quotaWarnings(v,rows).map((text,i)=><div key={i} className="speechNotice" role="status">{text}</div>)}
  </>;
}
function Video({ v, r }) {
  const a = v.accounts[r.a],
    g = link(v, r),
    frozen = r.state === 3,
    act = frozen ? 'calendar:'+r.id : 'edit:' + r.id;
  return (
    <div className="row">
      <input
        type="checkbox"
        data-act={'check:' + r.id}
        aria-label={'选择 ' + r.name}
        checked={v.selected.includes(r.id)}
        readOnly
        disabled={frozen}
      />
      <div className="media">
        <Thumb r={r} />
        <B c="grow clip" data-proof={r.id} title="查看发布预览">
          <strong>{r.name}</strong>
          <small><span className={'mixKind'+(r.kind===1?' talk':'')}>{r.kind===1?'口播':r.kind===2?'展示':'待识别'}</span>{r.problem || r.title}</small>
        </B>
      </div>
      <B c="acc" act={act}>
        <Avatar a={a} />
        <span>
          {a.name}
          <small>抖音</small>
        </span>
      </B>
      <B c="storeCell" act={act}>
        {v.shops[r.shop]}
      </B>
      <B c="linkCell" act={act}>
        <span className="clip">
          {!r.kind ? '待确认类型' : !r.linked ? (
            (r.kind === 1 ? '口播' : '展示') + ' · 不挂车'
          ) : g ? (
            <>
              {g.name}
              <small>
                {r.originalProduct?'已顺延 · ':''}{g.sku} · {g.id}{!g.usable?' · '+(g.stock.state==='已下架'?'已下架':'待核实'):''}
              </small>
            </>
          ) : (
            '手动匹配'
          )}
        </span>
        <ChevronDown size={14} />
      </B>
      <B c="time" act={act}>
        <span><b>{r.time.slice(11) || '待排期'}</b><small>{r.time.slice(5, 10)}</small></span>
        <TimeMode r={r}/>
      </B>
      <B c="badgelink bare" act={act}>
        <span className={'badge s' + (r.state - 1)}>
          <i />
          {states[r.state]}
        </span>
      </B>
      <B c="edit" act={act} icon={Pencil} aria-label="查看视频" />
    </div>
  );
}
function Workbench({ v, scope, send }) {
  const cfg=useRecords();
  const current=v.rows.filter(r=>inWorkbench(r,cfg));
  const visible = forecast(v,current).filter(r=>r.visible),
    rows = visible.filter((r) => !v.filter || r.state === v.filter),
    ready = scope.filter((r) => r.state === 2).length;
  return (
    <>
      <PublishHistory v={v} send={send} Thumb={Thumb} Paged={Paged}>
      <Batch v={{...v,rows:current}} scope={scope} />
      <div className="toolbar">
        <div className="tabs">
          {states.map((s, i) => (
            <B key={i} act={'filter:' + i} c={v.filter === i ? 'current' : ''}>
              {s}
              <span>{visible.filter((r) => !i || r.state === i).length}</span>
            </B>
          ))}
        </div>
        <div className="flex">
          <input key={v.batch+":"+v.query} defaultValue={v.query} name="query" placeholder="搜索视频、货号" defaultValue={v.query} />
          <Options
            name="account"
            change="find"
            value={v.account}
            list={['全部账号', ...v.accounts.map((a) => a.name)]}
          />
          <B act="find">搜索</B>
        </div>
      </div>
      <TimingHelp v={v} rows={rows}/>
      <div className="table">
        <div className="row head">
          <input type="checkbox" data-act="all" aria-label="全选" checked={!!v.selected.length} readOnly />
          {['视频素材 / 文案', '发布账号', '店铺', '商品链接', '时间 / 方式', '状态', '操作'].map((s) => (
            <span key={s}>{s}</span>
          ))}
        </div>
        <Paged key={[v.query,v.filter,v.batch,v.account].join('/')} items={rows}>{r=><Video key={r.id} r={r} v={v}/>}</Paged>
        {!rows.length && (
          <div className="empty">
            <b>暂无视频</b>
            <small>先选账号和日期，再拖入视频或选择文件夹</small>
          </div>
        )}
      </div>
      <footer>
        <div className="footin">
          <div className="grow">
            <b>当前 {rows.length} 条</b>　{ready} 条可排期
          </div>
          <small>核对后保存至本机</small>
          <B act="review" c="primary" disabled={v.busy || !ready}>
            核对计划（{ready}）<ArrowRight size={16} />
          </B>
        </div>
      </footer>
      </PublishHistory>
    </>
  );
}
const pendingRow = r=>r.confirmed && !r.armed && !r.inFlight && (!r.delivery||r.canResume);

function deliveryLabel(r) {
  if(r.checkingReceipt)return '正在自动核对抖音回执';
  if(r.inFlight)return r.dispatchStep||'正在提交并核对回执';
  if(!r.inFlight&&r.delivery?.includes('定位权限'))return '请在 Ego Lite 标黄的任务里处理定位提示，再核对草稿';
  if(r.retryReceipt)return (r.retryTime||'稍后')+' 只读核对'+(r.retryAttempt?'（'+r.retryAttempt+'/3）':'')+' · 不重发';
  if(r.uncertain&&!r.beforeClick&&r.retryAttempt>3)return '未查到唯一回执 · 已停止复查，不重发';
  if(r.waitingReceipt)return '已保存授权 · 请核对关联作品或账号';
  if(r.armed&&r.queued)return '已保存授权 · 排队中';
  if(r.armed&&r.deferAt)return r.deferAt.slice(5).replace('T',' ')+' 起自动续交';
  if(r.armed)return '已授权 · 等待到点';
  if(r.canResume && /切回视频预览|预览中有多个账号|预览昵称不一致|未读取到发布预览昵称/.test(r.delivery))return '已上传，继续时会重新核对账号';
  if(r.delivery)return r.delivery;
  if(r.forecast==='skip')return '本批名额不足，请调整日期';
  if(r.forecast==='defer')return '预计跨天续交';
  if(r.forecast==='local')return '待授权软件定时';
  if(!r.confirmed)return r.problem || '待保存排期';
  if(r.problem)return r.problem;
  return r.localDue?'待授权软件定时':'待提交到抖音';
}
function PlanRow({v,r,grouped=false}){
  const locked=v.busy||v.checking!=null||r.inFlight;
  return <div className="mini planLine">
    <Thumb r={r}/><b>{r.time.slice(11)||'—'}</b>
    <div className="grow clip"><button className="proofName" data-proof={r.id} title={r.name}>{r.title||r.name}</button>
      <small><TimeMode r={r}/>{!grouped&&v.accounts[r.a].name+' · '}{r.linked?'挂车 '+r.sku:'不挂车'} · {r.name}</small>
      {r.originalProduct&&<small>同货号顺延 · {r.originalProduct} → {r.product}</small>}
    </div>
    <span title={r.workId?'抖音作品 ID '+r.workId:undefined} className={'planState '+(submitted(r)?'done':r.uncertain&&!r.inFlight||r.problem&&!r.delivery?'warn':'')}>{deliveryLabel(r)}</span>
    {r.armed?<B act={'disarm:'+r.id} disabled={locked}>{r.deferAt?'取消续交':r.queued?'取消自动提交':'取消软件定时'}</B>:<>
      {r.uncertain&&!r.beforeClick&&!r.inFlight&&!r.checkingReceipt&&!r.retryReceipt&&<B act={'recheck:'+r.id} disabled={locked}>自动核对</B>}
      {r.uncertain&&!r.inFlight&&!r.checkingReceipt&&<B act={'resolve:'+r.id} disabled={locked}>{r.beforeClick&&!r.canResume?'核对并恢复':r.beforeClick?'核对结果':'人工核对'}</B>}
      {r.state!==3?<B act={'edit:'+r.id} disabled={locked}>编辑</B>:!r.delivery&&<B act={'cancel:'+r.id} disabled={locked}>取消排期</B>}
      {pendingRow(r)&&<B act={'publishone:'+r.id} c="primary" disabled={locked||!!r.problem}>
        {r.localDue?'授权软件定时':r.canResume?'继续定时发布':'一键定时发布'}
      </B>}
    </>}
  </div>
}
function CalendarGroup({v,group}) {
  const [folded,fold]=React.useState(false);
  const a=v.accounts[group.index];
  const count=group.rows.length;
  return <section className="calGroup" data-account={group.index} aria-label={a.name+' 的排期'}>
    <button type="button" className="calGroupHead" aria-expanded={!folded} onClick={()=>fold(x=>!x)}>
      <Avatar a={a}/>
      <span className="calIdentity">
        <strong>{a.name}</strong>
        <small>抖音号 {a.handle} · 挂车 {group.linked} · 不挂车 {count-group.linked}</small>
      </span>
      <span className="calCounts">
        <b>{count} 条排期</b>
        {!!group.sent&&<span className="done">已提交 {group.sent}</span>}
        {!!group.active&&<span className="running">处理中 {group.active}</span>}
        {!!group.local&&<span>软件定时 {group.local}</span>}
        {!!group.deferred&&<span className="attention">跨天续交 {group.deferred}</span>}
        {!!group.check&&<span className="attention">需核对 {group.check}</span>}
        {!!group.pending&&<span>待提交 {group.pending}</span>}
      </span>
      <ChevronDown size={16} aria-hidden="true"/>
    </button>
    {!folded&&<div className="calGroupBody"><Paged items={group.rows}>{r=><PlanRow key={r.id} r={r} v={v} grouped/>}</Paged></div>}
  </section>
}
function Calendar({v,send}){
  const [date,pick]=React.useState(()=>v.calendarDay||v.today);
  const [account,choose]=React.useState('');
  const [y,m]=date.split('-').map(Number);
  const first=new Date(y,m-1,1,12);
  const offset=(first.getDay()+6)%7;
  const iso=d=>[d.getFullYear(),pad(d.getMonth()+1),pad(d.getDate())].join('-');
  const days=Array.from({length:Math.ceil((offset+new Date(y,m,0).getDate())/7)*7},(_,i)=>iso(new Date(y,m-1,1-offset+i,12)));
  const allRows=v.rows.filter(r=>r.confirmed||r.delivery);
  const counts=v.accounts.map(()=>0);
  for(const r of allRows)if(r.time.slice(0,10)===date)counts[r.a]++;
  const total=counts.reduce((n,c)=>n+c,0);
  const planned=allRows.filter(r=>account===''||r.a===Number(account)).sort((a,b)=>a.time.localeCompare(b.time)||a.id-b.id);
  const byDate=new Map();
  for(const r of planned){
    const key=r.time.slice(0,10);
    if(!byDate.has(key))byDate.set(key,[]);
    byDate.get(key).push(r);
  }
  const items=forecast(v,byDate.get(date)||[]), pending=items.filter(pendingRow);
  const groups=calendarGroups(items,submitted);
  const scopeName=account===''?'全部账号':v.accounts[Number(account)]?.name;
  const local=pending.filter(r=>r.forecast==='local'||!r.forecast&&r.localDue).length;
  return <div className="planCalendar"><CartPanel v={v}/>
    <section className="panel">
      <div className="calTools flex">
        <button aria-label="上个月" onClick={()=>pick(iso(new Date(y,m-2,1,12)))}><ChevronLeft size={17}/></button>
        <strong>{y} 年 {m} 月</strong>
        <button aria-label="下个月" onClick={()=>pick(iso(new Date(y,m,1,12)))}><ChevronRight size={17}/></button>
        <button onClick={()=>pick(v.today)}>今天</button>
        <span className="grow"/>
        <select aria-label="日历发布账号" value={account} onChange={e=>choose(e.target.value)}>
          <option value="">全部账号</option>{v.accounts.map((a,i)=><option key={i} value={i}>{a.name}</option>)}
        </select>
      </div>
      <div className="calGrid">
        {'一二三四五六日'.split('').map(w=><small key={w}>周{w}</small>)}
        {days.map(key=>{
          const all=byDate.get(key)||[],done=all.filter(submitted).length,hold=all.filter(r=>r.uncertain&&!r.armed&&!r.inFlight).length;
          return <button key={key} className={'calCell'+(key.slice(0,7)!==date.slice(0,7)?' outside':'')} data-day={key}
            aria-pressed={key===date} onClick={()=>pick(key)} aria-label={key+'，'+all.length+' 条排期'}>
            <b>{Number(key.slice(8))}{key===v.today&&<em>今天</em>}</b>
            {all.length>0&&<span>{all.length} 条{hold?<i>待核对 {hold}</i>:done>0?<i className="done">已提交 {done}</i>:null}</span>}
          </button>
        })}
      </div>
    </section>
    <section className="panel">
      <div className="calTools flex"><h3>{date} · {scopeName} · {items.length} 条排期</h3><span className="grow"/>
        <B act="nav:5">任务与通知</B>
        <button className="primary" disabled={!pending.length||v.busy||v.checking!=null||date<v.today}
          onClick={()=>send({action:'publishday:'+date,ids:pending.map(r=>r.id),calendarAccount:account===''?null:Number(account)})}>一键发布当日（{pending.length}）</button>
      </div>
      <div className="calAccounts" role="group" aria-label="按账号查看当日排期">
        <button type="button" aria-pressed={account===''} onClick={()=>choose('')}>全部账号 <b>{total}</b></button>
        {v.accounts.map((a,i)=>(counts[i]>0||account===String(i))&&
          <button type="button" key={i} data-cal-account={i} aria-pressed={account===String(i)} onClick={()=>choose(String(i))} title={'抖音号 '+a.handle}>
            <Avatar a={a}/><span className="clip">{a.name}</span><b>{counts[i]}</b>
          </button>
        )}
      </div>
      {!!pending.length&&<small className="calScope">仅提交 {scopeName} 当天的待发布作品，收起分组不影响提交范围。逐条核对，未确认的作品不会重发，独立排期继续。{local>0&&local+' 条预计由软件到点处理。'}{pending.some(r=>r.canResume)&&'含已上传草稿，请保留原窗口。'}</small>}
      {quotaWarnings(v,pending).map((text,i)=><div key={i} className="speechNotice" role="status">{text}</div>)}
      {groups.map(group=><CalendarGroup key={date+':'+account+':'+group.index} group={group} v={v}/>)}
      {!items.length&&<p className="calEmpty">{account!==''&&total?'这个账号当天没有排期，切换到「全部账号」可查看其他账号。':'当天没有已保存的排期。可在发布工作台选择素材并保存排期。'}</p>}
    </section>
  </div>
}
function Tasks({v}){
  const cfg=useRecords();
  const pending=v.rows.filter(pendingRow);
  const resumes=pending.filter(r=>r.canResume).length;
  const [tab,select]=React.useState(0);
  const all=forecast(v,v.rows.filter(r=>!r.removedAt&&(r.state===3||r.error)&&(!submitted(r)||!cfg.removed['pub:'+r.id]))).sort((a,b)=>a.time.localeCompare(b.time));
  const groups=[cfg.auto?all.filter(r=>!submitted(r)):all,all.filter(r=>r.inFlight||r.armed||pendingRow(r)&&!r.uncertain),all.filter(r=>!r.inFlight&&!r.armed&&(r.uncertain||r.error)),all.filter(submitted)];
  const items=groups[tab];
  return <><section className="panel">
    <div className="flex calTools">
      <B act="publishall" c="primary" disabled={v.busy||v.checking!=null||!pending.length}>一键定时发布全部（{pending.length}）</B>
      <B act="sendbatch" disabled={v.busy||!pending.length}>查看提交清单</B>
      <span className="grow"/><B act="nav:1" icon={CalendarDays}>查看日历</B>
    </div>
    <p>全部发布包含所有日期和账号，按计划时间依次处理。{resumes>0&&<>其中 {resumes} 条将复用原草稿，如已手动提交请先核对结果。</>}</p>
    {quotaWarnings(v,pending).map((text,i)=><div key={i} className="speechNotice" role="status">{text}</div>)}
    {v.accounts.map((a,i)=>all.some(r=>r.a===i&&r.linked)&&<div key={i} className="flex calTools"><b>{a.name}</b><Quota account={a} detail/><B act={'account:'+i} c="quiet">核对额度</B></div>)}
  </section>
  <section className="panel">
    <div className="calTools flex">{[cfg.auto?'当前任务':'全部任务','待提交与进行中','需要核对','已确认'].map((label,i)=>
      <button className={tab===i?'primary':''} key={i} onClick={()=>select(i)}>{label} {groups[i].length}</button>)}</div>
    <Paged items={items} key={tab}>{r=><div key={r.id}><small>{r.time.slice(0,10)||'待排期'}</small><PlanRow r={r} v={v}/></div>}</Paged>
    {!items.length&&<p className="calEmpty">这一栏暂无任务</p>}
  </section></>
}
const unknownSales=g=>g.stock.from_shop&&!g.stock.sold_at;
const soldLabel=g=>unknownSales(g)?'销量未提供':'已售 '+g.sales;
function ProductLink({url,generated}){
  const [state,show]=useFeedback('', undefined, '抖音发布');
  const ref=React.useRef(null);
  async function copy(){
    try{await navigator.clipboard.writeText(url);show('已复制')}
    catch{
      const range=document.createRange();
      range.selectNodeContents(ref.current);
      const s=window.getSelection();
      s.removeAllRanges();s.addRange(range);
      show('请按 Ctrl+C',ERROR_MS);
    }
  }
  return <><span style={{overflow:"hidden",textOverflow:"ellipsis",minWidth:0,userSelect:'all',cursor:'text'}} ref={ref} title={url}>{url}</span>
    <button type="button" className="quiet" style={{marginLeft:8,padding:'2px 6px',fontSize:'inherit'}} onClick={copy}>{state||(generated?'复制详情链接':'复制链接')}</button></>
}
function Products({ v }) {
  const [query,search]=React.useState("");
  const [shelf,setShelf]=React.useState('全部状态');
  const sync=v.checks?.[v.shop]||{};
  const logging=!!sync.pending, checking=v.checking!=null && (v.checking===v.shop || (sync.profile && v.checks?.[v.checking]?.profile===sync.profile));
  const sharedNames=id=>Object.entries(v.checks||{}).filter(([k,c])=>Number(k)!==v.shop && c.profile===id).map(([k,c])=>c.merchant_name||v.shops[k]);
  const shared=sharedNames(sync.pending||sync.profile||'-');
  const locked=v.busy || v.checking!=null;
  const current=v.catalog.filter(g=>g.shop===v.shop);
  const matches=(g,s)=>s==='全部状态'||(s==='缺货号'?!g.sku:(g.stock.state||'未核对')===s);
  const showTime=s=>s?.replace('T',' ');
  const items = v.catalog
    .filter((g) => g.shop === v.shop && matches(g,shelf) && [g.name,g.sku,g.id].join(" ").toLowerCase().includes(query.trim().toLowerCase()))
    .sort((a, b) => (Number(unknownSales(a))-Number(unknownSales(b)) || (v.asc ? a.sales - b.sales : b.sales - a.sales)));
  return (
    <section className="panel">
      <div className="flex wrapline">
        {v.shops.map((s, i) => (
          <B key={i} act={'shop:' + i} c={v.shop === i ? 'primary' : ''}>
            {s}
          </B>
        ))}
        <div className="grow" />
        <B act="sort">销量{v.asc ? '从低到高 ↑' : '从高到低 ↓'}</B>
        <B act="template" icon={Download} disabled={v.busy} title="保存 Excel 模板，内含填写说明和示例">下载商品表模板</B>
        <B act="goods" disabled={locked}>粘贴商品表</B>
        <B act="catalog" disabled={locked}>导入商品表</B>
      </div>
      <div className="flex rename">
        <input key={v.shop+v.shops[v.shop]} name="name" aria-label="店铺名" defaultValue={v.shops[v.shop]} />
        <B act="rename">修改店名</B>
        <input key={v.shops.length} name="storeName" placeholder="新店铺名称" aria-label="新店铺名称" />
        <B act="addshop">新增店铺</B>
      </div>
      <div style={{background:'#f7f6f2',padding:'16px 18px',borderRadius:12,marginTop:16}}>
        <div className="flex wrapline">
          <div className="grow">
            <strong>{sync.merchant_name||v.shops[v.shop]} · Ego Lite</strong>
            {sync.profile && <small style={{display:'block',marginTop:6}}>店铺 ID {sync.merchant_id}　·　{sync.profile}　·　{sync.enabled?'每天 08:00 同步':'每日同步已暂停'}</small>}
            <small style={{display:'block',marginTop:6}}>{checking?'正在同步商品，完成后会回到起始店铺。请勿手动切店或关闭工具箱。':logging?'待核对 · '+sync.pending+'。请在 Ego Lite 登录对应抖店，进入商品管理后回来核对。':sync.profile?'上次核对 '+showTime(sync.checked):'新建独立配置登录抖店，或关联已登录的配置。核对成功后自动导入全店在售商品。'}</small>
          </div>
          {logging ? <>
            <B act="cancelshop" disabled={locked}>取消关联</B>
            <B act="shoplogin" disabled={locked}>重新打开</B>
            <B act="syncshop" c="primary" icon={Check} disabled={locked}>已登录，核对并同步商品</B>
          </> : <>
            {sync.profile && <>
              <B act="daily" disabled={locked}>{sync.enabled?'暂停每日同步':'开启每日同步'}</B>
              <B act="shoplogin" disabled={locked}>打开抖店 / 登录</B>
              <B act="syncshop" c={shared.length?'':'primary'} icon={RefreshCcw} disabled={locked}>{shared.length?'仅同步本店':'同步全店商品'}</B>
              {shared.length>0&&<B act="syncprofile" c="primary" icon={RefreshCcw} disabled={locked}>同步全部 {shared.length+1} 家店</B>}
            </>}
            {!sync.profile && <B act="newshopprofile" icon={Plus} c="primary" disabled={locked}>新建独立配置并登录</B>}
            <B act="shopprofiles" disabled={locked}>{sync.profile?'更换配置':'关联已有配置'}</B>
          </>}
        </div>
        {!logging && v.shopProfiles && <div className="flex wrapline" style={{marginTop:14}}>
          <label className="grow">选择 Ego Lite 配置
            <select key={v.shop} name="shopProfile" disabled={locked||!v.shopProfiles.length}>
              {!v.shopProfiles.length&&<option>暂无可关联配置</option>}
              {v.shopProfiles.map(id=><option key={id} value={id}>{id==='Default'?'默认配置':id}{v.accounts.some(a=>'Profile '+a.cfg.profile===id)?' · 已用于抖音发布':''}{sharedNames(id).length?' · 已关联 '+sharedNames(id).join('、'):''}</option>)}
            </select>
          </label>
          <B act="bindshop" disabled={locked||!v.shopProfiles.length}>打开并核对</B>
          {sync.profile && <B act="newshopprofile" icon={Plus} disabled={locked}>新建独立配置</B>}
          <B act="cancelshop" disabled={locked} c="quiet">收起</B>
        </div>}
        {shared.length>0&&<p style={{marginBottom:0}}>与{shared.join('、')}共用登录。{logging?'首次绑定请在抖店选择对应店铺后核对。':'每日按店铺 ID 核对，逐店同步后切回原店。暂停每日同步仅影响本店。'}</p>}
        {!checking&&!logging&&sync.round_note&&<small style={{display:'block',marginTop:10}}>{sync.round_note}</small>}
        {v.shopProfiles&&<small style={{display:'block',marginTop:10}}>同一配置可关联多家抖店，每家店单独建库，按店铺 ID 核对。</small>}
        {!checking && sync.message && <p style={{marginBottom:0,color:sync.failed||logging?'#9b4c19':'#246047'}}>{sync.message}{sync.failed&&sync.enabled&&!logging?' · 稍后自动重试':''}</p>}
        <small style={{display:'block',marginTop:8}}>自动收录在售新品，按商品 ID 更新销量和上下架状态，无需先导表。登录过期时，通过已绑定且开启主动提醒的微信通知你。</small>
      </div>
      <div className="flex wrapline" style={{margin:'20px 0 12px'}}>
        <strong className="grow">本店商品　{current.length} 件</strong>
        <small>缺货号可直接补填，仅保存在工具箱。手动维护的名称、货号和链接会保留。</small>
      </div>
      <div className="flex" style={{marginBottom:12}}>
        <input className="grow" placeholder="搜索商品名称、货号或商品 ID" value={query} onChange={e=>search(e.target.value)}/>
        <select aria-label="商品状态" value={shelf} onChange={e=>setShelf(e.target.value)}>{['全部状态','在售','缺货号','已下架','待核实','未核对'].map(s=><option key={s} value={s}>{s}（{current.filter(g=>matches(g,s)).length}）</option>)}</select>
      </div>
      <Paged key={v.shop+':'+query+v.asc+shelf} items={items}>{g => (
        <div className="mini" key={g.shop+":"+g.id}>
          {g.stock.from_shop&&(!g.sku||g.stock.local_sku)?<div className="flex">
            <input key={g.shop+':'+g.id+':'+g.sku} name={'sku_'+g.id} aria-label={'补填货号 '+g.id} placeholder="缺货号" maxLength={64} defaultValue={g.sku} style={{width:100}}/>
            <B act={'localsku:'+g.id} disabled={locked} title="仅保存至本地商品库">{g.stock.local_sku?'更新':'补填'}</B>
          </div>:<strong>{g.sku}</strong>}
          <div className="grow clip">
            {g.name}
            <small style={{display:'flex',alignItems:'center',gap:6}}>
              <span style={{userSelect:'text'}}>{g.id}</span> · {g.stock.generated_url?'按 ID 生成':'商品链接'}
              <ProductLink key={g.url} url={g.url} generated={g.stock.generated_url}/>
            </small>
          </div>
          <span title={showTime(g.stock.checked)} style={{color:g.stock.state==='在售'?'#246047':g.stock.state==='已下架'?'#b33624':'#805522'}}>{g.stock.state||'未核对'}{sync.enabled&&sync.blocked?'（上次）':''}</span>
          <div style={{textAlign:'right'}}><b>{soldLabel(g)}</b><small>{g.stock.sold_at?showTime(g.stock.sold_at):g.stock.from_shop?'抖店同步':'导入值'}</small></div>
        </div>
      )}</Paged>
      {!items.length && <div className="empty">{query||shelf!=='全部状态'?'没有匹配的商品':sync.profile?'本店还没有商品，可点击「同步全店商品」':'关联抖店后自动导入在售商品，也可以手动导表'}</div>}
    </section>
  );
}
function ruleSummary(c) {
  if(!c.slots?.length) return c.start+' 起 · 每 '+c.gap/60+' 小时 · 每天 '+c.count+' 条';
  return '每天 '+c.slots.length+' 条 · '+c.slots.slice(0,5).join('、')+(c.slots.length>5?'…':'');
}

function ScheduleRule({c,onInvalid}) {
  const [mode,setMode]=React.useState(c.slots?.length?'fixed':'interval');
  const [count,setCount]=React.useState(String(c.count));
  const [start,setStart]=React.useState(c.start);
  const [gap,setGap]=React.useState(String(c.gap/60));
  const [times,setTimes]=React.useState(c.slots||[]);
  const minute=s=>Number(s.slice(0,2))*60+Number(s.slice(3));
  const fmt=n=>[Math.floor(n/60),n%60].map(x=>String(x).padStart(2,'0')).join(':');
  const step=Math.round(Number(gap)*60);
  const fixed=mode==='fixed';
  const intervalValid=start&&step>=1&&step<=1440&&Number.isInteger(+count)&&+count>0&&+count<=100&&minute(start)+(+count-1)*step<1440;
  const interval=intervalValid?Array.from({length:+count},(_,i)=>fmt(minute(start)+i*step)):[];
  const sorted=fixed?[...times].sort():interval;
  const error=fixed?(!times.length||times.includes('')?'请补全时间点或移除空白项':new Set(times).size!==times.length?'有重复时间，请修改后保存':'')
    :intervalValid?'':'请检查每天条数和间隔，最后一条须在当天 24 点前';
  useEffect(()=>onInvalid(!!error),[error,onInvalid]);
  return <div className="accountTimes">
    <h3>排期规则</h3>
    <label>排期方式<select name="slotMode" value={mode} onChange={e=>{
      if(e.target.value==='fixed'&&!times.length)setTimes(interval.length?interval:['']);
      setMode(e.target.value);
    }}><option value="interval">固定间隔</option><option value="fixed">自选时间点</option></select></label>
    {fixed?<div>
      <div className="flex wrapline slotTools">
        <strong>每天 {times.length} 个时间点</strong>
        <B onClick={()=>setTimes(['08:00','11:30','13:00','17:30','19:00','21:30'])}>早中晚 6 条</B>
        <B onClick={()=>setTimes(['11:30','12:30','18:30','20:00','21:30'])}>午晚 5 条</B>
      </div>
      <div className="slotInputs">{times.map((t,i)=><div key={i}>
        <input type="time" aria-label={'第 '+(i+1)+' 个时间点'} value={t} onChange={e=>setTimes(times.map((x,j)=>j===i?e.target.value:x))}/>
        <B icon={X} aria-label={'移除第 '+(i+1)+' 个时间点'} c="quiet" onClick={()=>setTimes(times.filter((_,j)=>j!==i))}/>
      </div>)}<B icon={Plus} disabled={times.length>=100} onClick={()=>setTimes([...times,''])}>添加时间点</B></div>
      <input type="hidden" name="slots" value={sorted.join(',')} readOnly/>
    </div>:<div className="intervalFields">
      <label>每天最多（条）<input name="count" type="number" min="1" max="100" value={count} onChange={e=>setCount(e.target.value)}/></label>
      <label>首条时间<input name="start" type="time" value={start} onChange={e=>setStart(e.target.value)}/></label>
      <label>间隔（小时）<input name="gap" type="number" step="any" value={gap} onChange={e=>setGap(e.target.value)}/></label>
    </div>}
    <div className="slotPreview" aria-live="polite">{error?<span className="warn">{error}</span>:<>
      <b>每天 {sorted.length} 条</b>{sorted.map(t=><span key={t}>{t}</span>)}</>}</div>
    <small>按北京时间从早到晚安排，跳过已过和已占用的时间，超出的素材保留待排期。保存后新导入生效，已有草稿可在工作台点「应用定时规则」。已授权的排期不变。</small>
  </div>
}
function Accounts({ v }) {
  const pending=v.pendingLogin;
  const opening=v.opening;
  const [mode,setMode]=React.useState(false);
  useEffect(()=>{if(pending)setMode(false)},[v]);
  return (
    <>
    <section className="panel onboarding">
      {pending ? <>
        <h2><Users size={20}/> 等待登录抖音</h2>
        <p>在新窗口扫码或完成验证，看到创作者中心首页后，点击下方按钮。工具箱会读取昵称和抖音号。</p>
        <div className="flex wrapline">
          <small className="grow">抖音　·　{v.shops[pending.shop]}　·　独立配置 {pending.profile}</small>
          <B act="cancellogin" c="quiet" disabled={v.busy}>取消添加</B>
          <B act="reopenlogin" disabled={v.busy}>重新打开登录页</B>
          <B act="checklogin" c="primary" icon={Check} disabled={v.busy}>{v.busy?'正在核对…':'我已登录，识别账号'}</B>
        </div>
      </> : <>
        <div className="flex wrapline">
          <div className="grow"><h2><Plus size={20}/> 添加发布账号</h2>
            <small>{mode?'仅显示尚未绑定的 Ego Lite 配置。':'自动创建独立浏览器配置，扫码后识别昵称和抖音号。'}</small>
          </div>
          <label>发布平台<select name="platform" aria-label="发布平台"><option value="douyin">抖音</option></select></label>
          <label>默认店铺<select name="shop" aria-label="默认店铺">{v.shops.map((s,i)=><option key={i} value={i}>{s}</option>)}</select></label>
          {!mode&&<B act="addaccount" icon={Plus} c="primary" disabled={v.busy||opening}>{opening?'正在打开…':'添加账号'}</B>}
        </div>
        <div className="flex wrapline" style={{marginTop:12}}>
        {mode ? <>
          {v.availableProfiles?.length>0 ? <>
            <select name="existing" aria-label="已有独立配置">{v.availableProfiles.map(i=><option value={i} key={i}>Profile {i}</option>)}</select>
            <B act="bindprofile" c="primary" disabled={v.busy}>打开并核对</B>
          </> : <small>{v.availableProfiles?'没有未绑定的配置':'正在检查已有配置…'}</small>}
          <B act="profiles" disabled={v.busy} icon={RefreshCcw}>刷新</B>
          <button type="button" className="quiet" onClick={()=>setMode(false)}>返回新建</button>
        </> : <B act="profiles" c="quiet" disabled={v.busy||opening} onClick={()=>setMode(true)}>已在 Ego Lite 登录？关联已有配置</B>}
        </div>
      </>}
    </section>
    <p className="loginHelp">工作台或账号管理打开时，空闲约每 10 分钟检查一次。沿用各账号的 Ego Lite 独立配置，请保留站点数据。若提示需要登录，在原配置完成登录后点「检查登录」。</p>
    <div className="split">
      {v.accounts.map((a, i) => (
        <section className="panel" key={i}>
          <h2>
            <Avatar a={a} /> {a.name}
            <span className={'loginHealth '+(a.quota.scan.loading?'checking':a.online?'ok':'')}>{a.quota.scan.loading?'检查中…':a.status}</span>
          </h2>
          <div className="flex wrapline loginActions">
            <small>{a.loginChecked?'上次检查 '+a.loginChecked:'本次打开后尚未核验'}</small>
            <B act={'checkhealth:'+i} icon={RefreshCcw} disabled={v.busy||a.quota.scan.loading}>检查登录</B>
            {!a.online&&<B act={'creatorlogin:'+i} disabled={v.busy||a.quota.scan.loading}>打开原配置</B>}
          </div>
          <p>
            抖音　·　{a.handle}　·　独立配置 {a.cfg.profile}
            <br />
            默认店铺　{v.shops[a.cfg.shop]}
            <br />
            口播{a.cfg.speech_cart?'挂车':'不挂车'}　·　展示{a.cfg.display_cart?'挂车':'不挂车'}
            <br />
            {ruleSummary(a.cfg)}
          </p>
          <div className="flex">
            <B act={'account:' + i}>店铺、挂车与排期</B>
            <B act={'pref:' + i}>生成偏好{a.cfg.tone?.enabled?' · 已参考历史':''}</B>
          </div>
        </section>
      ))}

    </div>
    </>
  );
}
function Rules({ v }) {
  const [x, y] = v.ratios[v.mode],
    terms = [...new Set(v.rows.filter(r=>!r.removedAt).flatMap((r) => r.risks))];
  return (
    <div className="split rulesPage">
      <section className="panel">
        <h2>商品链接规则包</h2>
        <p>按账号、店铺和货号分别计算，保留手选链接。只有一个匹配商品时全部挂该链接。</p>
        <div className="rulechoices">
          {v.ratios.map((r, i) => (
            <B key={i} act={'pick:' + i} aria-pressed={i === v.mode}>
              {ratio(r)}
              {i === v.mode && <Check />}
            </B>
          ))}
        </div>
        <div className="ratioLine">
          {Array.from({ length: 12 }, (_, i) =>
            Math.round(((i + 1) * x) / (x + y)) > Math.round((i * x) / (x + y)) ? (
              <span key={i} className="hot">
                第一
              </span>
            ) : (
              <span key={i}>第二</span>
            ),
          )}
        </div>
        <div className="ratioEdit" key={v.mode}>
          <h3>自定义前两名比例</h3>
          <div className="flex">
            <Field name="first" label="销量第一" type="number" value={x} />
            <Field name="second" label="销量第二" type="number" value={y} />
            <B act="ratio">保存比例</B>
          </div>
        </div>
      </section>
      <section className="panel">
        <h2>违规词规则包</h2>
        <p>检查口播、视频文案、话题和商品标题。用空格或换行分隔。</p>
        <textarea key={v.banned} name="words" aria-label="违规词" rows="7" defaultValue={v.banned} />
        <B act="words" c="primary">
          保存规则包
        </B>
        {!!terms.length && (
          <>
            <p>AI 提示　{terms.join('、')}</p>
            <B act="addword">加入规则包</B>
          </>
        )}
      </section>
    </div>
  );
}
function Edit({ v, r }) {
  const [shop, setShop] = React.useState(r.shop),
    [account,setAccount] = React.useState(r.a),
    [attachment,setAttachment] = React.useState(r.customAttach ? (r.linked ? 1 : 2) : 0),
    [kind, setKind] = React.useState(r.kind);
  const cfg = v.accounts[account].cfg;
  const auto = kind === 1 ? cfg.speech_cart : kind === 2 && cfg.display_cart;
  const linked = attachment === 0 ? auto : attachment === 1;
  const keep = linked && shop === r.shop && link(v, r)?.usable;
  return (
    <>
      <div className="flex">
        <Thumb r={r} />
        <strong>{r.name}</strong>
      </div>
      {r.risks.length>0?<div className="speechNotice">
        <div className="grow">
          <strong>AI 提示需核对「{r.risks.join('、')}」</strong>
          <small>请点缩略图回听。仅当原声无误且你确认可以使用时再通过。修改转录后会重新检查，原声不会随之改变。</small>
          <label>本条口播复核
            <Options name="voiceReview" value={r.voiceReviewed?1:0} list={['待复核 · 只生成草稿','已回听，确认本条口播可以使用']}/>
          </label>
        </div>
      </div>:null}
      {!r.problem.startsWith('口播需复核')&&<p className="warn">{r.problem}</p>}
      <label>
        发布账号
        <Options
          name="account"
          value={account}
          list={v.accounts.map((a) => a.name)}
          onChange={(e) => {setAccount(+e.target.value);setShop(v.accounts[e.target.value].cfg.shop)}}
        />
      </label>
      <label>
        店铺
        <Options name="shop" value={shop} list={v.shops} onChange={(e) => setShop(+e.target.value)} />
      </label>
      <label>
        视频类型
        <Options
          name="kind"
          value={kind}
          list={['待确认', '口播', '展示']}
          onChange={(e) => setKind(+e.target.value)}
        />
      </label>
      <label>挂车方式
        <Options name="attachment" value={attachment}
          list={['跟随账号 · '+(!kind?'待确认类型':auto?'挂车':'不挂车'),'仅本条挂车','仅本条不挂车']}
          onChange={e=>setAttachment(+e.target.value)}/>
      </label>
      <Field name="sku" label="货号" value={r.sku} />
      {linked && <label>
        手动指定商品
        <select name="product" key={shop+"-"+linked} defaultValue={keep ? (r.manual ? r.product : 'keep') : ''}>
          <option value="">按规则匹配</option>
          {keep && !r.manual && <option value="keep">保留当前链接 · {r.product}</option>}
          {v.catalog
            .filter((g) => g.shop === shop && g.usable)
            .map((g) => (
              <option key={g.id} value={g.id}>
                {g.sku||'缺货号'} · {g.name} · {soldLabel(g)} · {g.id}
              </option>
            ))}
        </select>
      </label>}
      <Field
        name="voice"
        label={
          '口播与字幕 · ' + (r.reused ? '已复用 · ' : '') + ({ Cuda: 'GPU 转录', Cpu: 'CPU 转录' }[r.backend] || r.backend || '待识别')
        }
        type="area"
        value={r.voice}
      />
      <Field name="title" label="视频文案" value={r.title} type="area" />
      <Field name="tags" label="#话题（最多 5 个）" value={r.tags} />
      {linked && <Field key={shop} name="cart" label="小黄车商品标题（最多 10 字）" value={shop===r.shop ? r.cart : ""} />}
      <Field name="time" type="datetime-local" label="计划时间" value={r.time} />
      {account!==r.a && <small>换号后按新账号规则重新排期。手动改时间可固定本条时段。</small>}
      <small>请回听原片，核对同音字、货号、价格与商品信息。修改口播后将重新检查。</small>
    </>
  );
}
const dialogs = {
  moveaccount: ['更换发布账号', 'reassign', '确认更换'],
  moveshop: ['更换店铺', 'reassign', '确认更换'],
  resolve: ['核对平台结果', 'resolved', '仅更新本地记录'],
  account: ['店铺、挂车与排期', 'saveaccount', '保存规则'],
  pref: ['生成偏好', 'savepref', '保存偏好'],
  edit: ['编辑视频', 'saveedit', '保存修改'],
  send: ['提交至抖音创作者中心', 'submit', '上传并提交定时发布'],
  review: ['核对本机计划', 'confirm', '保存本地排期'],
  preview: ['商品链接分配预览', 'allocate', '应用链接分配'],
  goods: ['粘贴商品表', 'paste', '导入本店'],
  approvewrite: ['重新生成', 'rewrite', '确认重写'],
  confirmremove: ['移出所选记录', 'remove', '确认移出'],
};
function Dialog({ v, scope }) {
  const m = v.modal,
    a = v.accounts[v.focus],
    c = a?.cfg,
    [title, action, label] = dialogs[m];
  const list =
    m === 'send'
      ? forecast(v,v.rows.filter((r) => pendingRow(r) && (!v.focus || v.focus === r.id)))
      : scope.filter((r) => r.state === 2);
  const target=v.rows.find(r=>r.id===v.focus);
  const [invalidQuota,setInvalidQuota]=React.useState(false);
  const [invalidRule,setInvalidRule]=React.useState(false);
  const [outcome,setOutcome]=React.useState('');
  const [ack,setAck]=React.useState('');
  const quotas=v.accounts.map((a,i)=>({a,n:list.filter(r=>r.a===i&&r.linked).length})).filter(x=>x.n);
  const [learning, setLearning] = React.useState('');
  const [changed, change] = React.useState(false);
  const [toAccount, setToAccount] = React.useState(0);
  const [toShop, setToShop] = React.useState(0);
  const moving = m === 'moveaccount' || m === 'moveshop';
  const moveCount = moving ? scope.filter(r => (toAccount && r.a !== toAccount - 1) || (toShop && r.shop !== toShop - 1)).length : 0;

  return (
    <div className="veil">
      <section role="dialog" aria-label={title} className={'dialog ' + (m === 'edit' ? 'drawer' : '')}>
        <div className="dhead">
          <h2>{title}</h2>
          <B act="close" icon={X} c="edit" aria-label="关闭" />
        </div>
        <div className="dbody">
          {m === 'account' && (
            <>
              <h3>{a.name}</h3>
              <label>
                默认店铺
                <Options name="shop" value={c.shop} list={v.shops} />
              </label>
              <h3>挂车规则</h3>
              <label>口播视频<Options name="speechCart" value={Number(c.speech_cart)} list={['不挂车','挂车']} /></label>
              <label>展示视频<Options name="displayCart" value={Number(c.display_cart)} list={['不挂车','挂车']} /></label>
              <small>保存后同步更新该账号未排期、跟随规则的视频。单条指定的设置会保留。</small>
              <CartLimits key={c.profile} account={a} onError={setInvalidQuota}/>
              <ScheduleRule key={c.profile} c={c} onInvalid={setInvalidRule}/>
              <p>按提交日核对名额。点击发布后优先提交较早的作品，余量不足时可在次日 00:05 自动续交，保留原发布时间。周额度仅在周一重置。</p>
            </>
          )}
          {m === 'pref' && (
            <>
              <div className="flex">
                {v.accounts.map((acc, i) => (
                  <B key={i} disabled={!!learning} act={'pref:' + i} c={v.focus === i ? 'primary' : ''}>
                    {acc.name}
                  </B>
                ))}
              </div>
              <h3>{a.name}</h3>
              <Field name="style" type="area" label="文案要求" value={c.style} />
              <Field name="tags" label="优先使用的 #话题" value={c.tags} />
              <HistoryStyle account={c} blocked={v.busy} pending={learning} setPending={setLearning} changed={changed} change={change}/>
              <p>封面预览采用原视频首帧，平台封面需在发布页核对。</p>
            </>
          )}
          {m === 'edit' && <Edit v={v} r={v.rows.find((r) => r.id === v.focus)} />}
          {m === 'send' && (
            <p className="warn">
              将上传 {list.length}{' '}
              条视频并尝试在平台提交定时发布。请核对账号、时间和商品。未收到明确回执时只查结果，不重复提交。同素材、同标题或同时段的关联作品会暂停，其他已授权作品继续。账号异常时暂停该账号。
            </p>
          )}
          {m==='resolve' && target && <>
            <h3>{v.accounts[target.a].name}　{target.time.replace('T',' ')}</h3>
            <p>{target.name}</p><p>{target.title} {target.tags}</p>
            <p className="warn">请先在 Ego Lite 核对该账号的作品管理和待定时作品。无法确认时请取消，避免重复发布。</p>
            {target.beforeClick&&<p>工具箱未点击发布。确认没有手动提交后，可保留原排期。恢复操作不会上传或重发。</p>}
            <label>核对结果<select name="outcome" value={outcome} onChange={e=>setOutcome(e.target.value)}>
              <option value="">选择核对结果</option><option value="sent">已定时或已发布，保留记录</option>
              {target.beforeClick&&target.confirmed&&<option value="restore">确认未提交，保留原排期</option>}
              <option value="absent">确认未提交或发布失败，退回工作台</option>
            </select></label>
            {outcome==='sent'&&(!target.submittedOn||target.beforeClick)&&<Field name="actualDate" label="实际提交日期（非定时公开日期）" type="date" max={v.today} value={v.today}/>}
            <Field name="ack" label="输入「已核对」确认，不会自动重发" value={ack} onChange={e=>setAck(e.target.value)}/>
          </>}
          {m==='send' && quotas.map(({a,n})=><div key={a.handle} style={{paddingBottom:12}}>
            <b>{a.name} · 本次挂车 {n} 条</b><p><Quota account={a} detail/></p>
          </div>)}
          {m==='send'&&quotaWarnings(v,list).map((text,i)=><p key={i} className="speechNotice">{text}</p>)}
          {m === 'review' && <p>保存后进入排期日历。点击发布才会向平台提交或授权软件定时。</p>}
          {(m === 'send' || m === 'review') &&
            list.map((r) => (
              <div className="mini" key={r.id}>
                <Thumb r={r} />
                <div className="grow">
                  <b>
                    {v.accounts[r.a].name} · {v.accounts[r.a].handle}
                  </b>
                  <small>
                    {r.time.replace('T', ' ')} <TimeMode r={r}/>
                    <button type="button" data-proof={r.id} className="proofName" title="查看发布预览">{r.name}</button>
                    <br />
                    {r.title} {r.tags}
                    <br />
                    {r.linked ? v.shops[r.shop] + ' · ' + r.product + ' · ' + r.cart : '不挂商品'}
                  </small>
                </div>
              </div>
            ))}
          {m === 'send' && list.some(r=>r.canResume) && <p>包含已上传草稿，将复用原窗口并自动提交。已手动发布的请先核对结果。</p>}
          {m === 'preview' && (
            <>
              <p>{ratio(v.ratios[v.mode])} · 保留手选链接</p>
              {scope
                .filter((r) => r.linked)
                .map((r) => {
                  const g = link(v, r, v.preview[r.id]);
                  return (
                    <div className="rankitem" key={r.id}>
                      <b>{r.name}</b>
                      <small>
                        {v.accounts[r.a].name} · {v.shops[r.shop]}
                        <br />
                        {g ? g.name + ' · ' + g.id + ' · ' + soldLabel(g) : '待匹配'}
                      </small>
                    </div>
                  );
                })}
            </>
          )}
          {m === 'goods' && (
            <Field
              name="catalog"
              type="area"
              rows="9"
              label="从 Excel 粘贴含表头的商品信息"
              value={'货号\t商品名称\t款式\t商品ID\t商品链接\t销量\n'}
            />
          )}
          {m === 'approvewrite' && <p>将覆盖当前范围内可生成视频的手写和已生成内容。</p>}
          {moving && <>
            <input type="hidden" name="scope" value={v.ids.join(',')} />
            <strong>{v.selected.length ? '已选' : '当前列表'} {scope.length} 条草稿 · 将更换 {moveCount} 条</strong>
            <small>已排期、已提交和已移除的记录保持不变。</small>
            {m === 'moveaccount' ? <label>发布账号
              <Options name="toAccount" value={toAccount} onChange={e=>setToAccount(+e.target.value)}
                list={['选择目标账号', ...v.accounts.map(a=>a.name+' · @'+a.handle)]}/>
            </label> : <input type="hidden" name="toAccount" value="0" />}
            <label>店铺
              <Options name="toShop" value={toShop} onChange={e=>setToShop(+e.target.value)}
                list={[toAccount ? '换号时使用默认店铺 · '+v.shops[v.accounts[toAccount-1].cfg.shop] : '选择目标店铺', ...v.shops]}/>
            </label>
            {m === 'moveaccount' && <small>按新账号的时段和挂车规则安排，保留单条挂车设置。目标账号已有相同视频时，保留原草稿。</small>}
            <p>保留转录、文案和封面。换店后按货号重新匹配商品，清空旧商品标题。仅修改草稿，不更改默认设置。</p>
            <small>按账号和日期重新打散，尽量口播、展示交替，同货号错开。其他批次当天的自动排期草稿也可能交换时间。</small>
          </>}
          {m === 'confirmremove' && <p>移出本机 {scope.length} 条未排期草稿。保留原片、转录和文案，可从「已移除」恢复后重新排期。</p>}
          <p className="warn">{v.msg}</p>
        </div>
        <div className="dfoot">
          <B act="close">取消</B>
          <B act={action} disabled={(m==="account" && (invalidRule || invalidQuota)) || (moving && (!moveCount || (m==='moveaccount' && !toAccount))) || v.busy || !!learning || changed || (m==='resolve' && (!outcome||ack!=='已核对'))} c="primary">
            {label}
          </B>
        </div>
      </section>
    </div>
  );
}
const pages = [Workbench, Calendar, Products, Accounts, Rules, Tasks];
function Shell({ v, send, active }) {
  const [proof,setProof]=React.useState(0);
  const [playing, setPlaying] = React.useState(null);
  const selected = playing && v.rows.find(row=>row.id===playing);
  useEffect(()=>{if(!active) setPlaying(null)},[active]);
  const cfg=useRecords();
  useWarmPreviews({...v,rows:v.rows.filter(r=>inWorkbench(r,cfg))}, active && !playing && !proof);
  const Page = pages[v.page],
    scope = v.rows.filter((r) => v.ids.includes(r.id));
  function post(el, action) {
    const data = { action };
    for (const f of el.closest('.dialog,main').querySelectorAll('input[name],textarea[name],select[name]'))
      data[f.name] = f.value;
    send(data);
  }
  return (
    <div
      className="shell"
      onClick={(e) => {
        const card=e.target.closest('[data-proof]');
        if(card){setProof(+card.dataset.proof);return}
        const preview = e.target.closest('[data-preview]');
        if (preview) {setPlaying(+preview.dataset.preview);return}
        const el = e.target.closest('[data-act]');
        if (el && !el.disabled) {
          if (el.closest('aside')) send({ action: el.dataset.act });
          else post(el, el.dataset.act);
        }
      }}
      onChange={(e) => {
        if (e.target.dataset.change) post(e.target, e.target.dataset.change);
      }}
      onKeyDown={(e) => {
        if (e.key === 'Escape' && v.modal) send({ action: 'close' });
        if (e.key === 'Enter' && e.target.name === 'query') post(e.target, 'find');
      }}
    >
      <aside>
        <nav aria-label="抖音发布功能">
          {labels.map((s, i) => (
            <B key={i} act={'nav:' + i} icon={icons[i]} c={v.page === i ? 'active' : ''}>
              {s}
            </B>
          ))}
        </nav>
      </aside>
      <main key={v.page}>
        <div className="wrap">
          <header>
            <h1>{labels[v.page]}</h1>
            {v.page === 0 && <Targets v={v} />}
          </header>
          <div className="connection">
            <small>{v.model} · 保存排期不会发布</small>
            <B act="connect" icon={RefreshCcw} c="quiet" disabled={v.busy}>
              核对连接
            </B>
          </div>
          {v.pauseReason&&<div className="speechNotice" role="alert">{v.pauseReason}</div>}
          {v.armedCount>0&&<div role="status" className="speechNotice">{timersSummary(v)} · 授权已保存。重开工具箱或重启后登录 Windows 可自动恢复。按时提交需保持工作台运行、联网且不休眠。<B act="nav:5">管理定时</B></div>}
          {(v.page===1||v.page===5)&&<small style={{display:'block',marginBottom:12}}>距离计划时间不足 2 小时 5 分钟时，点击发布会授权本机到点开始处理，实际发布可能稍晚。请保持工作台运行，超过 5 分钟未完成将停止。</small>}
          <Page v={v} scope={scope} send={send}/>
        </div>
      </main>
      {proof>0&&active&&<Preview v={v} id={proof} set={setProof} send={send}/>}
      {active && selected && <Player key={playing} r={selected} close={()=>setPlaying(null)} />}
      {dialogs[v.modal] && <Dialog v={v} scope={scope} key={v.modal + v.focus} />}
    </div>
  );
}
export default function PublishPage({ active, ready }) {
  const host = useRef(null),
    visible = useRef(active),
    sender = useRef(null);
  const [root, setRoot] = React.useState(null),
    [v, setView] = React.useState(null),
    [error, setError] = React.useState(''),
    [notice, showNotice, dismissNotice] = useFeedback(null, undefined, '抖音发布');
  const setNotice=React.useCallback(value=>showNotice(value,value?.error ? ERROR_MS : NOTICE_MS),[showNotice]);
  visible.current = active;
  // The backend retains its last status for snapshots and dialog warnings.
  // A toast is a single event, dismissed independently of that status.
  useEffect(() => { if (!active) dismissNotice(); }, [active, dismissNotice]);
  useEffect(() => {
    if (!ready) return;
    setRoot(host.current.shadowRoot || host.current.attachShadow({ mode: 'open' }));
    let stopped = false,
      refreshQueued = false,
      pending = false,
      revision = 0,
      timer,
      checking = false, busy = false, lastMessage = '', lastError = '', loaded = false;
    async function send(request) {
      if (stopped) return;
      if (pending) {
        if (request.action==='snapshot') refreshQueued=true;
        return;
      }
      if (busy && !['snapshot', 'close'].includes(request.action) && !request.action.startsWith('nav:')) {
        setNotice({text:'正在处理任务，请稍候'});
        return;
      }
      pending = true;
      const opening=['addaccount','bindprofile','reopenlogin'].includes(request.action);
      if(opening)setView(v=>({...v,opening:true}));
      clearTimeout(timer);
      try {
        const result = await invoke('douyin_publish', { request: { ...request, revision, visible:visible.current } });
        if (stopped) return;
        const update=result.view||result.delta;
        const action=request.action;
        const explicit=action!=='snapshot' && action!=='close' && !action.startsWith('nav:') && !action.startsWith('calendar:');
        if (update && typeof update.msg==='string') {
          const msg=update.msg;
          if (msg!==lastMessage || explicit || (busy && !result.busy)) {
            setNotice(msg && visible.current && !update.modal ? {text:msg} : null);
          }
          lastMessage=msg;
        }
        if (result.view) loaded=true;
        lastError='';
        setError('');
        busy = result.busy; checking=result.checking;
        if (result.view) setView(result.view);
        else if (result.delta) setView(v=>({...v,...result.delta}));
        revision = result.revision;
        return true;
      } catch (e) {
        if(request.action==='saveproof') throw e;
        if (stopped) return;
        const text=String(e);
        if (!loaded) setError(text);
        else if (request.action!=='snapshot' || text!==lastError) setNotice({text,error:true});
        lastError=text;
      } finally {
        if(opening)setView(v=>({...v,opening:false}));
        pending = false;
        if (!stopped) {
          const delay=refreshQueued ? 0 : busy||checking ? (visible.current ? 450 : 1600) : 12000;
          refreshQueued=false;
          timer = setTimeout(() => send({ action: 'snapshot' }), delay);
        }
      }
    }
    sender.current = send;
    const wake=()=>send({action:'snapshot'});
    const unlisten=listen('publish-quota-changed',wake).catch(()=>null);
    window.addEventListener('focus',wake);
    const drop = (e) => {
      if (visible.current && e.detail?.drop_id) send({ action: 'drop', drop_id: e.detail.drop_id });
    };
    window.addEventListener('aixkom-files-dropped', drop);
    send({ action: 'snapshot' });
    return () => {
      stopped = true;
      clearTimeout(timer);
      unlisten.then(off=>off?.());
      window.removeEventListener('focus',wake);
      window.removeEventListener('aixkom-files-dropped', drop);
    };
  }, [ready]);
  useEffect(()=>{if(active) sender.current?.({action:'snapshot'})},[active]);
  return (
    <section
      ref={host}
      aria-label="抖音发布"
      data-publish-root=""
      style={{ display: 'block', flex: 1, minWidth: 0, minHeight: 0 }}
    >
      {root &&
        createPortal(
          <>
            <style>{scoped}</style>
            <div id="panel">
              {v ? (
                <Shell active={active} v={v} send={sender.current} />
              ) : error ? (
                <div role="alert">{error} <button type="button" onClick={()=>sender.current({action:'snapshot'})}>重新加载</button></div>
              ) : (
                '正在载入抖音发布…'
              )}
            </div>
            {active && notice && (notice.error || !v?.modal) && (
              <div role={notice.error ? 'alert' : 'status'}>
                <button type="button" className={'publishNotice '+(notice.error ? '' : 'callout notice')}
                  id={notice.error ? 'failure' : undefined}
                  aria-label={'关闭通知，'+notice.text} title="点击关闭通知"
                  onClick={dismissNotice}>
                  <span>{notice.text}</span>
                  <X aria-hidden="true" />
                </button>
              </div>
            )}
          </>,
          root,
        )}
    </section>
  );
}
