import React from 'react';
import {Minus, Pipette, Plus} from 'lucide-react';
import {bands} from './gradeBands';

const light = [
  ['light.exposure','曝光',-5,5,.05,0,' EV'], ['light.contrast','对比度'],
  ['light.highlights','高光'], ['light.shadows','阴影'], ['light.whites','白场'], ['light.blacks','黑场'],
];
const color = [
  ['wb.temp','色温',2000,50000,50,6500,' K'], ['wb.tint','色调',-150,150],
  ['color.vibrance','自然饱和度'], ['color.saturation','饱和度'],
];
const curve = [['curve.shadows','暗部'],['curve.darks','暗调'],['curve.lights','亮调'],['curve.highlights','亮部']];
const effects = [['effects.texture','纹理'],['effects.clarity','清晰度'],['effects.dehaze','去雾']];

function Scale({label, value, min=-100, max=100, step=1, unit='', onChange, onDrag}) {
  return <label className="grade-scale">
    <span>{label}<output>{Number(value.toFixed(2))}{unit}</output></span>
    <input type="range" aria-label={label} min={min} max={max} step={step} value={value}
      onPointerDown={e=>{e.currentTarget.setPointerCapture(e.pointerId);onDrag(true)}}
      onPointerUp={()=>onDrag(false)} onPointerCancel={()=>onDrag(false)} onLostPointerCapture={()=>onDrag(false)}
      onKeyDown={e=>{if(['ArrowLeft','ArrowRight','ArrowUp','ArrowDown','Home','End','PageUp','PageDown'].includes(e.key))onDrag(true)}}
      onKeyUp={()=>onDrag(false)} onBlur={()=>onDrag(false)}
      onChange={event=>onChange(Number(event.target.value))}/>
  </label>;
}

export default function GradeControls({settings, change, drag, maskIndex, setMaskIndex, spotMode, setSpotMode, spotSize, setSpotSize,
  band, selectBand, pickingBand, togglePicker, canPickBand, pickReady}) {
  const masks = settings.masks || [];
  const mask = masks[maskIndex];
  const spots = settings.spots || [];
  function sliders(rows) {
    return rows.map(([id,label,min,max,step,zero=0,unit]) =>
      <Scale key={id} label={label} value={settings[id] ?? zero} min={min} max={max} step={step} unit={unit}
        onDrag={drag} onChange={value=>change({...settings,[id]:value})}/>);
  }
  function editMask(key,value) {
    change({...settings,masks:masks.map((m,i)=>i === maskIndex ? {...m,[key]:value} : m)});
  }
  function addMask() {
    setSpotMode(false);
    change({...settings,masks:[...masks,{x:.5,y:.5,rx:.25,ry:.25,feather:.35,exposure:.5}]});
    setMaskIndex(masks.length);
  }
  return <>
    <details className="grade-section" open><summary>光线</summary>{sliders(light)}</details>
    <details className="grade-section" open><summary>色彩</summary>{sliders(color)}</details>
    <details className="grade-section" onToggle={e=>{if(!e.currentTarget.open && pickingBand)togglePicker()}}><summary>分色调节 · HSL</summary>
      <div className="grade-band-toolbar"><strong>当前 · {bands.find(([key])=>key===band)[1]}</strong>
        <button type="button" className="grade-small" disabled={!canPickBand} aria-pressed={pickingBand}
          onClick={togglePicker}><Pipette size={13}/>{pickingBand?'取消取色':'从原图取色'}</button></div>
      {pickingBand&&<p role="status">{pickReady?'点击原图中要调色的面料。':'正在载入原图…'}</p>}
      <div className="grade-band-list" aria-label="颜色通道">{bands.map(([key,label,swatch])=>
        <button type="button" key={key} title={label} aria-label={label} aria-pressed={band===key}
          className={band===key?'selected':''} style={{'--swatch':swatch}} onClick={()=>selectBand(key)}>{label}</button>)}</div>
      {sliders([['hue','色相'],['sat','颜色饱和度'],['lum','颜色明度']].map(([id,label])=>['mixer.'+band+'.'+id,label]))}
    </details>
    <details className="grade-section"><summary>分段曲线</summary>
      <div className="grade-tone-scale" aria-label="色调从暗到亮"><span>暗部</span><span>暗调</span><span>亮调</span><span>亮部</span></div>
      {sliders(curve)}</details>
    <details className="grade-section"><summary>质感</summary>{sliders(effects)}</details>
    <details className="grade-section"><summary>局部曝光 · 径向蒙版</summary>
      <div className="grade-inline"><button className="grade-small" onClick={addMask} disabled={masks.length>=12}><Plus size={14}/>添加蒙版</button>
        {masks.length>0&&<select aria-label="选择径向蒙版" value={mask ? maskIndex : ''} onChange={e=>setMaskIndex(Number(e.target.value))}>
          <option value="" disabled>选择蒙版</option>
          {masks.map((_,i)=><option key={i} value={i}>蒙版 {i+1}</option>)}</select>}</div>
      {mask&&<><p>在画面中拖动虚线椭圆，调整提亮或压暗的区域。</p>
        <Scale label="局部曝光" min={-4} max={4} step={.05} unit=" EV" value={mask.exposure} onDrag={drag} onChange={v=>editMask('exposure',v)}/>
        {[['rx','横向半径',1],['ry','纵向半径',1],['feather','羽化',0]].map(([key,label,min])=>
          <Scale key={key} label={label} min={min} max={100} value={mask[key]*100} unit="%" onDrag={drag} onChange={v=>editMask(key,v/100)}/>)}
        <button className="grade-small" onClick={()=>{change({...settings,masks:masks.filter((_,i)=>i!==maskIndex)});setMaskIndex(Math.max(0,maskIndex-1))}}><Minus size={14}/>移除当前蒙版</button>
      </>}
    </details>
    <details className="grade-section"><summary>污点修复</summary>
      <button className={'grade-small'+(spotMode?' selected':'')} aria-pressed={spotMode}
        onClick={()=>setSpotMode(!spotMode)}>{spotMode?'结束点修':'在预览图上点修'}</button>
      {spotMode&&<><p>点击面料上的灰点或小瑕疵，引擎会从邻近区域取样。</p>
        <Scale label="修补半径" value={spotSize*100} min={.2} max={8} step={.1} unit="%" onDrag={()=>{}} onChange={v=>setSpotSize(v/100)}/></>}
      {spots.length>0&&<button className="grade-small" onClick={()=>change({...settings,spots:spots.slice(0,-1)})}>撤回最后一处（{spots.length}）</button>}
    </details>
  </>;
}
