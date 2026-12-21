import React, {useEffect, useId, useRef, useState} from 'react';
import {watermarkGeometry,transformedConfig} from './watermarkGeometry';

// The pattern repeats two staggered rows with the same spacing as apply_watermark.
function TiledWatermark({image,config,source,geometry}) {
 const id='wm'+useId().replace(/[^a-zA-Z0-9_-]/g,'');
 const {w,h,bw,bh}=geometry;
 const stepX=Math.max(1,Math.round(bw)+Math.round(Math.max(image.width*.06,bw*.22)));
 const stepY=Math.max(1,Math.round(bh)+Math.round(image.width*.12),Math.round(image.width*.19));
 const angle=config.angle||0;
 const middle=Math.floor(stepX/2);
 const copies=[[0,0],[stepX,0],[middle,stepY],[0,stepY*2],[stepX,stepY*2]];
 return <svg className="watermark-tiles" role="img" aria-label="平铺水印预览"
   viewBox={`0 0 ${image.width} ${image.height}`} preserveAspectRatio="none">
   <defs>
    <image id={id+'-image'} href={source.source_url} x={-w/2} y={-h/2} width={w} height={h}
      preserveAspectRatio="none" transform={`rotate(${angle})`}/>
    <pattern id={id+'-pattern'} patternUnits="userSpaceOnUse" width={stepX} height={2*stepY}>
      {copies.map(([x,y])=><use key={x+','+y} href={'#'+id+'-image'} x={x} y={y}/>)}
    </pattern>
   </defs>
   <rect width={image.width} height={image.height} fill={`url(#${id}-pattern)`} opacity={Number(config.opacity??65)/100}/>
 </svg>;
}

export function WatermarkOverlay({image,source,config,disabled,onTransform,onDragActive}) {
 const frame=useRef(null), drag=useRef(null);
 useEffect(()=>()=>{if(drag.current)onDragActive?.(false)},[]);
 const iw=image.width,ih=image.height;
 const g=watermarkGeometry(config,image,source.source_aspect||1);
 const begin=(e,kind)=>{
  if(disabled||e.button!==0)return;
  e.preventDefault();e.stopPropagation();
  drag.current={config:{...config},geometry:g,kind,x:e.clientX,y:e.clientY,rect:frame.current.getBoundingClientRect()};
  e.currentTarget.setPointerCapture(e.pointerId);
  onDragActive?.(true);
 };
 const transform=e=>{const d=drag.current;if(!d)return;const dx=(e.clientX-d.x)/d.rect.width*iw,dy=(e.clientY-d.y)/d.rect.height*ih;onTransform(transformedConfig(d.config,d.geometry,d.kind,dx,dy))};
 const end=e=>{if(!drag.current)return;transform(e);drag.current=null;onDragActive?.(false)};
 const cancel=()=>{if(drag.current)onTransform(drag.current.config);drag.current=null;onDragActive?.(false)};
 const keyboard=(e,kind)=>{const delta={ArrowLeft:[-1,0],ArrowRight:[1,0],ArrowUp:[0,-1],ArrowDown:[0,1]}[e.key];if(!delta||disabled)return;e.preventDefault();const step=e.shiftKey?10:1;onTransform(transformedConfig(config,g,kind,delta[0]*step,delta[1]*step))};
 const events=kind=>({onPointerDown:e=>begin(e,kind),onPointerMove:transform,onPointerUp:end,onPointerCancel:cancel,onKeyDown:e=>keyboard(e,kind)});
 return <div className="watermark-overlay" ref={frame}>
  {config.tiled?<TiledWatermark image={image} source={source} config={config} geometry={g}/>:
   <div className="watermark-transform" style={{left:`${g.cx/iw*100}%`,top:`${g.cy/ih*100}%`,width:`${g.w/iw*100}%`,height:`${g.h/ih*100}%`,transform:`translate(-50%,-50%) rotate(${config.angle||0}deg)`}}>
    <img className="watermark-source" src={source.source_url||source.url} alt="可拖动水印" draggable={false} style={{opacity:Number(config.opacity??65)/100}}/>
    <button type="button" aria-label="拖动水印位置" title="拖动移动水印，方向键微调" className="watermark-move-surface" disabled={disabled} {...events('move')}/>
    <button type="button" aria-label="拉伸水印宽度" title="横向拉伸宽度" className="watermark-handle width-handle" disabled={disabled} {...events('width')}/>
    <button type="button" aria-label="拉伸水印高度" title="纵向拉伸高度" className="watermark-handle height-handle" disabled={disabled} {...events('height')}/>
    <button type="button" aria-label="等比缩放水印" title="等比例缩放宽高" className="watermark-handle scale-handle" disabled={disabled} {...events('scale')}/>
   </div>}
 </div>;
}

export default function WatermarkPreview({preview,image,config,disabled,onTransform,onDragActive}) {
 const host=useRef(null);
 const [space,setSpace]=useState({width:0,height:0}),[dragging,setDragging]=useState(false);
 useEffect(()=>{const ro=new ResizeObserver(([e])=>setSpace({width:e.contentRect.width,height:e.contentRect.height}));ro.observe(host.current);return()=>ro.disconnect()},[]);
 const iw=preview.width||image.width,ih=preview.height||image.height,ratio=iw/ih;
 const width=Math.max(1,Math.min(space.width-28,(space.height-32)*ratio)),height=width/ratio;
 return <div ref={host} className={'live-preview '+(dragging?'dragging':'')}><div className="image-coordinate-frame" style={{width,height}}>
  <img className="preview-base" src={preview.base_url} alt="当前设置的预览效果" draggable={false}/>
  <WatermarkOverlay image={{width:iw,height:ih}} source={preview.mark} config={config} disabled={disabled}
    onTransform={onTransform} onDragActive={value=>{setDragging(value);onDragActive?.(value)}}/>
 </div><span className="drag-preview-hint">{dragging?'尺寸与位置实时同步':'拖动移动 · 右下角等比缩放 · 边缘单独拉伸'}</span></div>
}
