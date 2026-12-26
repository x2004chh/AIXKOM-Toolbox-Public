import Feedback from '../../Feedback.jsx';
import {useFeedback} from '../../useFeedback.js';
import React, {useState} from 'react';
import {invoke} from '@tauri-apps/api/core';
import {Sparkles, BookOpen} from 'lucide-react';

export default function HistoryStyle({account, blocked, pending, setPending, changed, change}) {
  const {handle, tone: saved} = account;
  const [tone,setTone] = useState(saved?.handle===handle ? saved : {});
  const [metadata,setMetadata]=useState(null);
  const [samples,setSamples] = useState('');
  const [notice,setNotice,dismissNotice] = useFeedback('', undefined, '抖音发布');
  const [error,setError] = useState('');
  const [expanded,expand] = useState(false);

  async function learn(fetch) {
    if (pending || blocked) return;
    setError('');setNotice('');
    const request = (action, extra={})=>invoke('douyin_publish',{request:{action,handle,...extra}});
    try {
      let raw=samples, source=metadata;
      if (fetch) {
        setPending('正在核对账号并读取最近 100 条公开作品、短标题和商品链接…');
        const result=await request('readhistory');
        raw=result.raw; source=result.metadata; setMetadata(source);
        setSamples(raw);
        change(true);
      }
      setPending('本机 AI 正在分批提炼 '+raw.split('\n').length+' 条样本，按店铺和货号归类。请保持此窗口打开…');
      const result=await request('learnstyle',{samples:raw, metadata:source});
      setTone(result);change(false);expand(false);
      setNotice('提炼完成。可直接修改下方写法，保存偏好后用于本账号。');
    } catch(e) {
      setError(String(e));expand(true);
    } finally { setPending('') }
  }
  const busy=!!pending||blocked;
  const groups=tone.groups||[];
  const matched=groups.reduce((n,g)=>n+g.count,0);
  const learned=groups.filter(g=>g.copy).length;
  return (
    <section className="historyStyle">
      <input type="hidden" name="styleHandle" value={handle}/>
      <input type="hidden" name="toneSamples" value={tone.samples||0}/>
      <input type="hidden" name="toneCarts" value={tone.carts||0}/>
      <input type="hidden" name="toneMeta" value={JSON.stringify(tone)}/>
      <input type="hidden" name="toneDate" value={tone.learned||''}/>
      <div className="between">
        <h3 className="flex"><BookOpen size={17}/> 历史作品风格</h3>
        <select aria-label="使用历史风格" name="toneEnabled" value={tone.enabled?'1':'0'}
          disabled={busy} onChange={e=>setTone({...tone,enabled:e.target.value==='1'})}>
          <option value="0">暂不使用</option><option value="1">生成时参考</option>
        </select>
      </div>
      <small>只学习 @{handle} 最近 100 条正常公开作品。只保存提炼结果，生成时以当前口播和商品为准。</small>
      <div className="flex historyActions">
        <button type="button" data-style-read="" disabled={busy||changed} onClick={()=>learn(true)}>
          <Sparkles size={16}/>{tone.samples?'重新提炼近 100 条':'读取近 100 条并提炼'}
        </button>
        <button type="button" className="quiet" onClick={()=>expand(!expanded)}>
          {expanded?'收起样本':samples?'查看或调整样本':'粘贴历史样本'}
        </button>
      </div>
      {expanded && <>
        <label>参考样本 · 每行一条，最多 100 条
          <textarea rows={5} value={samples} disabled={busy} onChange={e=>{setSamples(e.target.value);change(!!e.target.value.trim());setNotice('')}}
            placeholder={'今天试试短外套 #男装穿搭 | 短款外套\n通勤我会这样搭 #上身实拍'}/>
        </label>
        <small>文案后接 #话题，有小黄车短标题时用 | 隔开。重复和命中禁词的样本会跳过。</small>
        <button type="button" data-style-learn="" disabled={busy||!samples.trim()} onClick={()=>learn(false)}>用这些样本提炼</button>
      </>}
      <div role="status" className={error?'warn':'historyStatus'}>{pending||error||(notice&&<Feedback dismiss={dismissNotice}>{notice}</Feedback>)}</div>
      {!!tone.samples&&<small>{tone.learned}　采用 {tone.samples} 条文案 · {tone.carts} 条商品短标题</small>}
      {!!tone.samples&&<>
        <label>生成时优先参考
          <select name="toneMode" disabled={busy} value={tone.by_sku?'1':'0'} onChange={e=>setTone({...tone,by_sku:e.target.value==='1'})}>
            <option value="1">同店同货号优先，样本不足用账号风格</option>
            <option value="0">只用账号风格</option>
          </select>
        </label>
        {!!tone.read&&<small>读取 {tone.read} 条 · 核实商品链接 {tone.links} 条 · 匹配货号 {matched} 条 · {learned} 个货号已单独提炼</small>}
        {tone.carts<2&&!tone.cart&&<small>商品短标题不足 2 条，暂按当前商品生成，可手填写法。</small>}
        {!!tone.private&&<small>其中 {tone.private} 条为已发布的私密作品</small>}
        {groups.length>0?<details className="toneGroups">
          <summary>按货号查看写法（{groups.length}）</summary>
          {groups.map(g=><details key={g.merchant+'_'+g.sku}>
            <summary><b>{g.sku}</b>　{g.shop} · {g.count} 条　{g.copy?'独立写法':g.count<3?'沿用账号':'提炼未完成，沿用账号'}</summary>
            <small>短标题 {g.carts} 条。{g.copy||'同店同货号至少 3 条时单独提炼。'}</small>
            {g.topics&&<small>话题　{g.topics}</small>}
            {g.copy&&<small>商品标题　{g.cart||'沿用账号写法'}</small>}
          </details>)}
        </details>:<small>没有匹配到可分组的货号，使用账号风格。</small>}
        <small>同店同货号至少 3 条才单独学习。缺少商品 ID、货号或匹配不唯一时，沿用账号写法。</small>
      </>}
      {changed&&!pending&&<small className="warn">样本尚未应用，保存前请先提炼。清空样本可保留原偏好。</small>}
      {(tone.enabled||tone.copy||tone.topics||tone.cart) &&
        [['copy','视频文案'],['topics','#话题'],['cart','小黄车商品标题']].map(([key,label])=>
          <label key={key}>{label}写法
            <textarea name={'tone'+key[0].toUpperCase()+key.slice(1)} rows={2}
              maxLength={300} disabled={busy} value={tone[key]||''}
              placeholder={key==='cart'?'可手填商品标题写法或补充样本':'可手动补充'}
              onChange={e=>setTone({...tone,[key]:e.target.value})}/>
          </label>)}
    </section>
  );
}
