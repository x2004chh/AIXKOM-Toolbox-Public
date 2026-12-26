import Feedback from './Feedback.jsx';
import {useFeedback, ERROR_MS} from './useFeedback.js';
import React, {memo, useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState} from 'react';
import {Button} from '@astryxdesign/core/Button';
import {ArrowRight, Check, FolderOpen, ImagePlus, Images, LoaderCircle, RotateCcw, Save, SlidersHorizontal, Stamp, X} from 'lucide-react';
import AssetBrowser from './AssetBrowser';
import GradeControls from './GradeControls';
import {bandAtPixel} from './gradeBands';
import useGradePreview from './useGradePreview';
import useWatermarkSource from './useWatermarkSource';
import {WatermarkOverlay} from './WatermarkPreview';
import './colorGrade.css';

const empty = Object.freeze({});
const AssetList = memo(AssetBrowser);
const clamp = value => Math.max(0, Math.min(1,value));
const gid = item => String(item.id);

export default function ColorGrade({active, ready, call, items, activeItem, checked, grade, onGradeChange,
  onImport, importing, onStage, onTransfer, watermarkExport, watermarkEditor, output, onOutput}) {
  const sources = useMemo(()=>items.filter(item=>!item.grade_copy),[items]);
  const available = useMemo(()=>sources.filter(item=>!item.error),[sources]);
  const [currentId, setCurrentId] = useState(activeItem?.id);
  const selected = available.find(item=>item.id===currentId) || available[0];
  const [compact,compactTo]=useState(false);
  const [chosen, setChosen] = useState(()=>new Set(checked));
  const known = useRef(new Set(items.map(gid)));
  useEffect(()=>{
    const nextKnown = new Set(available.map(gid));
    const added = [...nextKnown].filter(id=>!known.current.has(id));
    known.current = nextKnown;
    setChosen(previous=>new Set([...previous].filter(id=>nextKnown.has(id)).concat(added)));
  },[available]);
  const [query, setQuery] = useState('');
  const filtered = useMemo(()=>sources.filter(item=>[item.name,item.import_folder,item.category].some(
    text=>String(text||'').toLowerCase().includes(query.toLowerCase()))),[sources,query]);
  const selectedItems = useMemo(()=>available.filter(i=>chosen.has(gid(i))),[available,chosen]);
  const [original, setOriginal] = useState(false);
  const [editingWatermark,setEditingWatermark]=useState(false);
  const [dragging, setDragging] = useState(false);
  const gesture = useRef(null);
  const [draft, setDraft] = useState(null);
  const [thumbnail, setThumbnail] = useState(null);
  const [retry, setRetry] = useState(0);
  const [maskIndex, setMaskIndex] = useState(0);
  const [spotMode, setSpotMode] = useState(false);
  const [band, setBand] = useState('blue');
  const [pickingBand, setPickingBand] = useState(false);
  useEffect(()=>{setPickingBand(false)},[active,selected?.id]);
  const [spotSize, setSpotSize] = useState(.015);
  const [includeLocal, setIncludeLocal] = useState(false);
  const [presetId, setPresetId] = useState('');
  const [presetName, setPresetName] = useState(null);
  const [notice, setNotice, dismissNotice] = useFeedback('', undefined, '商品调色');
  const [error, setError, dismissError] = useFeedback('', ERROR_MS, '商品调色');
  const [transfer, setTransfer] = useState(null);
  const sending = useRef(false);
  const stop = useRef(false);
  const [lastExport, setLastExport] = useState(false);
  const stage = useRef(null);
  const [size, setSize] = useState({width:0,height:0});
  useLayoutEffect(()=>{
    if (!stage.current || !active) return;
    const observer = new ResizeObserver(([entry])=>{
      const {width,height}=entry.contentRect;
      setSize({width,height});
    });
    observer.observe(stage.current);
    return ()=>observer.disconnect();
  },[active]);
  useEffect(()=>{setSpotMode(false);setMaskIndex(0);setOriginal(false)},[selected?.id]);
  const settings = draft?.id && draft.id===selected?.id ? draft.settings : grade.edits?.[selected?.id] || empty;
  const aspect = (selected?.width || 1)/(selected?.height || 1);
  const fitWidth = Math.min(size.width, size.height*aspect);
  const fitHeight = fitWidth/aspect;
  const edge = Math.max(256,Math.min(2048,Math.ceil(Math.max(fitWidth,fitHeight)*(window.devicePixelRatio||1)/64)*64));
  const showOriginal = original || pickingBand;
  const preview = useGradePreview({active:active&&fitWidth>0&&fitHeight>0, ready, call, id:selected?.id, settings, original:showOriginal, dragging, edge, retry});
  const mask = settings.masks?.[maskIndex];
  const {progress} = watermarkExport;
  const busy = !ready || !!transfer || importing;
  const {config,batch}=watermarkEditor;
  const logo=useWatermarkSource(active && ready && editingWatermark && !!selected,call,config);
  const previewingMark=editingWatermark && !showOriginal;
  useEffect(()=>{if(editingWatermark)setOriginal(false)},[editingWatermark,config]);
  function toggleWatermarkEditor() {
    finishDrag();
    setPickingBand(false);
    setOriginal(false);
    setEditingWatermark(value=>!value);
  }

  const commit = useCallback((id,value)=>{
    onGradeChange(previous=>({...previous,edits:{...previous.edits,[id]:value}}));
  },[onGradeChange]);
  const finishDrag = useCallback(()=>{
    const edit=gesture.current;
    gesture.current=null;
    if(edit?.settings)commit(edit.id,edit.settings);
    setDragging(false);
    setDraft(null);
  },[commit]);
  useEffect(()=>{
    if(gesture.current && (!active || gesture.current.id!==selected?.id))finishDrag();
  },[active,selected?.id,finishDrag]);
  function drag(start) {
    if(!start){finishDrag();return}
    if(selected && !gesture.current) {
      gesture.current={id:selected.id,settings:null};
      setDragging(true);
    }
  }
  function change(value) {
    if (!selected) return;
    setOriginal(false);
    if(gesture.current?.id===selected.id) {
      const next={id:selected.id,settings:value};
      gesture.current=next;
      setDraft(next);
    } else commit(selected.id,value);
  }
  const toggle = useCallback(id=>{
    if (!available.some(i=>gid(i)===id) || transfer) return;
    setChosen(previous=>{
      const next=new Set(previous);
      if(next.has(id))next.delete(id);else next.add(id);
      return next;
    });
  },[available,transfer]);
  const openItem=useCallback((id,url)=>{
    if(busy)return;
    setThumbnail(url ? {id,url} : null);
    setCurrentId(id);
  },[busy]);
  const loadThumbnails=useCallback((...args)=>call('thumbnails',...args),[call]);
  function sync() {
    const targets=selectedItems.filter(i=>i.id!==selected?.id);
    if(!targets.length)return;
    onGradeChange(previous=>{
      const edits={...previous.edits};
      for(const item of targets) {
        const next={...settings};
        if(!includeLocal) {
          delete next.masks; delete next.spots;
          const local=edits[item.id];
          if(local?.masks)next.masks=local.masks;
          if(local?.spots)next.spots=local.spots;
        }
        edits[item.id]=next;
      }
      return {...previous,edits};
    });
    setNotice('已同步到 '+targets.length+' 张图片');
  }
  function savePreset(event) {
    event.preventDefault();
    const name=presetName?.trim();
    if(!name)return;
    if(grade.presets.some(p=>p.name===name)) {setError('已有同名调色预设，请换一个名称。');return}
    const preset={id:crypto.randomUUID(),name,settings};
    onGradeChange(previous=>({...previous,presets:[...previous.presets,preset]}));
    setPresetId(preset.id);setPresetName(null);setError('');setNotice('已保存调色预设');
  }
  function point(event) {
    const rect=event.currentTarget.getBoundingClientRect();
    return {x:clamp((event.clientX-rect.left)/rect.width), y:clamp((event.clientY-rect.top)/rect.height)};
  }
  const moving=useRef(null);
  function beginMove(event) {
    if (pickingBand && !busy && event.button===0) {
      const sampleImage=event.currentTarget.querySelector('img');
      if (preview.frame?.key!==String(selected?.id)+'/original' || preview.quality!=='final'
          || !sampleImage?.complete || sampleImage.getAttribute('src')!==preview.frame.url) {
        setNotice('正在载入原图，请稍后点选面料。');
        return;
      }
      const {x,y}=point(event);
      try {
        const picked=bandAtPixel(sampleImage,x,y);
        if (picked?.key) setBand(picked.key);
        setNotice(picked?.message || '预览正在载入，请稍后取色。');
      } catch { setNotice('预览尚未就绪，请稍后重新取色。') }
      setPickingBand(false);setOriginal(false);
      return;
    }
    if(busy || original || !preview.frame || event.button!==0)return;
    const p=point(event);
    if(spotMode) {
      const spots=settings.spots||[];
      if(spots.length>=64){setError('当前图片已达到 64 处点修上限。');return}
      change({...settings,spots:[...spots,{...p,size:spotSize,mode:'heal'}]});return;
    }
    if(!mask || event.target.dataset.mask===undefined)return;
    event.currentTarget.setPointerCapture(event.pointerId);
    moving.current={dx:p.x-mask.x,dy:p.y-mask.y};
    drag(true);
  }
  function moveMask(event) {
    if(!moving.current || !mask)return;
    const p=point(event);
    const center={x:clamp(p.x-moving.current.dx),y:clamp(p.y-moving.current.dy)};
    change({...settings,masks:settings.masks.map((m,i)=>i===maskIndex?{...m,...center}:m)});
  }
  function finishMove() { if(moving.current){moving.current=null;finishDrag()} }

  async function deliver(target) {
    const batch=selectedItems;
    if(sending.current || !batch.length || !ready)return;
    sending.current=true;stop.current=false;setError('');setNotice('');setLastExport(false);
    const ids=[];
    try {
      let result;
      for(const [index,item] of batch.entries()) {
        setTransfer({target,index:index+1,total:batch.length});
        result=await call('grade_stage',item.id,grade.edits[item.id] || {});
        if(!result?.item?.id || !Array.isArray(result.items))throw Error('调色成图未加入素材列表。');
        onStage(result);ids.push(result.item.id);
        if(stop.current){setNotice('已停止发送，已渲染的 '+ids.length+' 张调色稿保存在素材列表。');return}
      }
      await onTransfer(target,ids,result.output);
      if(target==='watermark-export')setLastExport(true);
    } catch(err) {
      setError((err.message||'调色成图交接失败。')+(ids.length?' 已完成 '+ids.length+' 张，可在素材列表查看。':''));
    } finally {
      sending.current=false;setTransfer(null);
    }
  }
  return <main className="grade-page">
    <header className="grade-heading"><div><h1>商品调色</h1><span>LightCraft</span></div>
      <div aria-live="polite">{notice&&<span className="grade-notice"><Check size={14}/><Feedback dismiss={dismissNotice}>{notice}</Feedback></span>}</div>
    </header>
    {error&&<p className="grade-error" role="alert"><Feedback dismiss={dismissError}>{error}</Feedback></p>}
    <div className="grade-workspace">
      <aside className="grade-panel grade-sources">
        <div className="grade-panel-head"><h2>商品素材</h2><span>{sources.length} 张</span></div>
        <div className="grade-import"><Button label="添加图片" size="sm" variant="secondary" icon={<ImagePlus size={15}/>} isDisabled={busy} onClick={()=>onImport(false)}/>
          <Button label="文件夹" size="sm" variant="secondary" icon={<FolderOpen size={15}/>} isDisabled={busy} onClick={()=>onImport(true)}/></div>
        <input className="grade-search" type="search" aria-label="筛选调色素材" placeholder="搜索文件名、货号或备注" value={query} onChange={e=>setQuery(e.target.value)}/>
        <div className="grade-sel"><button disabled={!compact&&!chosen.size} onClick={()=>compactTo(!compact)}>{compact?'显示全部':'仅看已选'}</button><span>已选 {selectedItems.length} 张</span><button disabled={busy||!available.length} onClick={()=>setChosen(
          selectedItems.length===available.length?new Set():new Set(available.map(gid)))}>{selectedItems.length===available.length && available.length?'取消全选':'全选'}</button></div>
        <AssetList items={compact?filtered.filter(i=>chosen.has(gid(i))):filtered} activeId={selected?.id} checked={chosen} onToggle={toggle} onOpen={openItem}
          load={loadThumbnails} size="large"/>
      </aside>
      <section className="grade-panel grade-view">
        <div className="grade-panel-head"><h2>效果预览</h2><div className="grade-view-toggle" role="group" aria-label="前后对照">
          <button aria-label="查看原图" aria-pressed={showOriginal} onClick={()=>{setPickingBand(false);setOriginal(true)}} disabled={!selected}>原图</button>
          <button aria-label="查看调色图" aria-pressed={!showOriginal} onClick={()=>{setPickingBand(false);setOriginal(false)}} disabled={!selected}>{editingWatermark?'调色加水印':'调色后'}</button></div></div>
        <div className="grade-stage" ref={stage}>
          {!selected?<div className="grade-empty"><Images size={34}/><strong>添加商品图以开始调色</strong><span>支持拖入图片或货号文件夹</span></div>
            :preview.error?<div className="grade-empty" role="alert"><span>{preview.error}</span><button className="grade-small" onClick={()=>setRetry(v=>v+1)}>重新载入</button></div>
            :!preview.frame&&!(thumbnail?.id===selected.id&&thumbnail.url)?<div className="grade-empty" role="status"><LoaderCircle className="spin" size={24}/>正在载入预览…</div>
            :<div className={'grade-image-area'+(!editingWatermark&&(pickingBand||spotMode&&!original)?' repairing':'')}
              data-testid={previewingMark?'grade-watermark-preview':undefined} style={{width:fitWidth,height:fitHeight}}
              onPointerDown={editingWatermark?undefined:beginMove} onPointerMove={editingWatermark?undefined:moveMask}
              onPointerUp={editingWatermark?undefined:finishMove} onPointerCancel={editingWatermark?undefined:finishMove}>
              <img className="grade-preview-image" src={preview.frame?.url||thumbnail?.url} style={{filter:preview.filter}} data-quality={preview.frame?preview.quality:'thumbnail'} draggable={false} alt={selected.name+(showOriginal?' 原图':' 调色预览')}/>
              {!preview.frame&&<span className="grade-loading" role="status">正在载入调色预览…</span>}
              {previewingMark&&preview.frame&&logo.source&&<WatermarkOverlay key={selected.id} image={selected} source={logo.source}
                config={config} disabled={busy} onTransform={watermarkEditor.onTransform}/>}
              {previewingMark&&preview.frame&&!logo.source&&<span className="grade-loading" role={logo.error?'alert':'status'}>
                {logo.error||'正在载入水印…'} {logo.error&&<button onClick={logo.retry}>重试</button>}</span>}
              {!editingWatermark&&!showOriginal&&mask&&!spotMode&&<div data-mask="" className="grade-ellipse" style={{left:100*mask.x+'%',top:100*mask.y+'%',width:200*mask.rx+'%',height:200*mask.ry+'%'}}/>}
              {!editingWatermark&&!showOriginal&&spotMode&&settings.spots?.map((s,i)=><i key={i} className="grade-dot" style={{left:s.x*100+'%',top:s.y*100+'%'}}/>)}
            </div>}
        </div>
        <div className="grade-caption"><strong>{selected?.name||'未选择图片'}</strong>
          {previewingMark&&selected&&<small>预览 · {config.watermark_name||config.text}{batch&&!batch.includes(config.watermark_id)?'（未勾选导出）':''}</small>}
          <span>{selected&&selected.width+' × '+selected.height}</span></div>
      </section>
      <aside className="grade-panel grade-settings">
        {editingWatermark?<>
          <div className="grade-panel-head"><h2>水印设置</h2>
            <div className="grade-template-actions">
              <button className="grade-text" onClick={watermarkEditor.onLoadTemplate} disabled={busy}>加载模板</button>
              <button className="grade-text" onClick={watermarkEditor.onSaveTemplate} disabled={busy}>保存模板</button>
            </div></div>
          <div className="settings-scroll" data-testid="grade-watermark-settings"><fieldset disabled={busy}>
            {watermarkEditor.renderSettings(selected,logo.source?.source_aspect)}
          </fieldset></div>
        </>:<>
        <div className="grade-panel-head"><h2>调色参数</h2><button className="grade-text" onClick={()=>change({})} disabled={!selected||busy}><RotateCcw size={13}/>重置</button></div>
        <div className="grade-settings-scroll"><fieldset disabled={!selected||busy}>
          <div className="grade-presets"><label htmlFor="grade-preset">调色预设</label><div className="grade-inline">
            <select id="grade-preset" aria-label="选择调色预设" value={presetId} onChange={e=>setPresetId(e.target.value)}><option value="">选择预设</option>
              {grade.presets.map(p=><option value={p.id} key={p.id}>{p.name}</option>)}</select>
            <button className="grade-small" disabled={!presetId} onClick={()=>{const p=grade.presets.find(p=>p.id===presetId);if(p){change(p.settings);setNotice('已应用 '+p.name)}}}>应用预设</button>
            <button className="grade-small" aria-label="保存调色预设" title="保存调色预设" onClick={()=>setPresetName('')}><Save size={15}/></button></div>
            {presetName!==null&&<form className="grade-inline" onSubmit={savePreset}><input aria-label="调色预设名称" autoFocus value={presetName} maxLength={48} placeholder="预设名称" onChange={e=>setPresetName(e.target.value)}/>
              <button className="grade-small" type="submit" disabled={!presetName.trim()}>保存预设</button><button className="grade-small" type="button" aria-label="取消保存预设" onClick={()=>setPresetName(null)}><X size={13}/></button></form>}
          </div>
          <GradeControls key={selected?.id||'empty'} settings={settings} change={change} drag={drag} maskIndex={maskIndex} setMaskIndex={setMaskIndex}
            spotMode={spotMode} setSpotMode={v=>{setSpotMode(v);setOriginal(false);setPickingBand(false)}} spotSize={spotSize} setSpotSize={setSpotSize}
            band={band} pickingBand={pickingBand} canPickBand={Boolean(preview.frame)||pickingBand} pickReady={pickingBand&&preview.quality==='final'} selectBand={key=>{setBand(key);setPickingBand(false)}}
            togglePicker={()=>{setSpotMode(false);setPickingBand(v=>!v)}}/>
        </fieldset></div>
        <div className="grade-sync"><label><input type="checkbox" checked={includeLocal} onChange={e=>setIncludeLocal(e.target.checked)}/>连同局部蒙版和点修同步</label>
          <Button label="同步到勾选图片" size="sm" variant="secondary" isDisabled={busy || !selected || !selectedItems.some(i=>i.id!==selected.id)} onClick={sync}/></div>
        </>}
      </aside>
    </div>
    <footer className="grade-footer"><div className="grade-output"><span>{transfer?'正在生成原尺寸成图 '+transfer.index+' / '+transfer.total:
      progress.running?'批量处理中 '+progress.done+' / '+progress.total:lastExport&&progress.tool==='watermark'?'已保存 '+progress.success+' 项，失败 '+(progress.failures?.length||0)+' 项':
      '已选 '+selectedItems.length+' 张 · 当前水印 '+watermarkExport.label}</span>
      <button title={output} onClick={onOutput} disabled={busy||progress.running}>{output||'选择输出文件夹'}</button></div>
      {transfer?<button className="grade-small" onClick={()=>{stop.current=true;setNotice('完成当前图片后停止')}}>停止发送</button>:<div className="grade-actions">
        <Button label={editingWatermark?'返回调色':'设置批量水印'} size="sm" variant="secondary" icon={<SlidersHorizontal size={15}/>} isDisabled={busy} onClick={toggleWatermarkEditor}/>
        <Button label="按当前水印导出" size="sm" variant="secondary" icon={<Stamp size={15}/>} isDisabled={busy||!selectedItems.length||progress.running||watermarkExport.invalid} onClick={()=>deliver('watermark-export')}/>
        <Button label="送去主图压缩" size="sm" variant="primary" icon={<ArrowRight size={15}/>} isDisabled={busy||!selectedItems.length} onClick={()=>deliver('compressor')}/>
      </div>}</footer>
  </main>;
}
