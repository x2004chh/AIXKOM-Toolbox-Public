import React from 'react';
const size=n=>Number.isFinite(Number(n))?(Number(n)>=1024?(Number(n)/1024).toFixed(2)+' MB':Number(n).toFixed(1)+' KB'):'—';
export default function CompressionEstimate({largest,config,rules,record,busy,error}) {
 const chosen=rules.filter(r=>config.rule_keys?.includes(r.key));
 const caps=config.output_mode==='compression'?[null]:chosen.map(r=>r.max_kb);
 let targets=caps.map(cap=>config.compression_target==='percent'?Math.min(Number(largest?.size_kb||0)*Number(config.target_percent||50)/100,cap||Infinity):config.compression_target==='kb'?Math.min(Number(config.target_kb||3000),cap||Infinity):cap||Number(config.target_kb||3000));
 if(config.output_mode==='both')targets.push(config.compression_target==='percent'?Number(largest?.size_kb||0)*Number(config.target_percent||50)/100:Number(config.target_kb||3000));
 targets=targets.filter(Number.isFinite);
 const min=Math.min(...targets),max=Math.max(...targets),targetText=!largest||!targets.length?'—':Math.abs(max-min)<.01?size(max):`${size(min)} – ${size(max)}`;
 const results=record?.results||[],actual=results.filter(r=>!r.error&&Number.isFinite(Number(r.size_kb)));
 const actualSizes=actual.map(r=>Number(r.size_kb)),aMin=Math.min(...actualSizes),aMax=Math.max(...actualSizes);
 const actualText=actual.length?(Math.abs(aMax-aMin)<.01?size(aMax):`${size(aMin)} – ${size(aMax)}`):'';
 return <div className="compression-estimate" data-testid="compression-estimate"><div className="estimate-heading"><strong>最大原图试算</strong><small>以当前勾选图片为准</small></div>
  <p className="estimate-source" title={largest?.path}>{largest?.name||'请勾选图片'}</p>
  <div className="estimate-numbers"><div><span>原文件</span><strong>{largest?size(largest.size_kb):'—'}</strong></div><span>→</span><div data-testid="estimate-target"><span>即时目标上限</span><strong>{targetText}</strong></div></div>
  <div className="estimate-actual" data-testid="estimate-actual">{!largest?'选择图片后自动试算':busy?'正在实测编码…':error?<span className="estimate-error">{error}</span>:actual.length?<><span>实测编码：<strong>{actualText}</strong></span><small>{actual.length} 个规格 / 版本，详见下方各项结果</small></>:record?'未获得可用的编码结果':'等待实测编码'}</div>
  {!busy&&!error&&results.length>0&&<details><summary>查看各规格实测结果</summary><div className="estimate-result-list">{results.map((r,i)=><div key={i}><strong>{rules.find(q=>q.key===r.rule_key)?.name||r.rule_key?.split('|')[1]||'压缩副本'}{r.compression_only?' · 压缩副本':''}<span>{r.watermark_variant==='without'?'无水印':r.watermark_variant==='with'?'有水印':''}</span></strong><small>{r.error||`${r.width} × ${r.height} · ${size(r.size_kb)} · ${r.compliant===true?'达标':r.compliant===false?'未达标':'未核验'}`}</small></div>)}</div></details>}
  <p className="helper">目标立即换算；实测需重新编码，结果可能低于上限。多规格按各自限制处理。</p>
 </div>
}
