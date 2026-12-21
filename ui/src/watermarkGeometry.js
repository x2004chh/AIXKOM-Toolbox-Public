export const bounded=(n,min,max)=>Math.max(min,Math.min(max,Number(n)));

export function watermarkHeightPercent(config,image,sourceAspect) {
 if(config.height_percent!=null)return Number(config.height_percent);
 if(!image?.width || !image?.height || !(sourceAspect>0))return null;
 return Number(config.width_percent)*image.width/(sourceAspect*image.height);
}

export function resizeWatermarkPercent(config,dimension,value,image,sourceAspect) {
 const requested=bounded(value,.1,100);
 const width=Number(config.width_percent),height=watermarkHeightPercent(config,image,sourceAspect);
 if(config.aspect_locked===false) {
  if(dimension==='height')return {...config,height_percent:requested};
  if(height==null)return config;
  return {...config,width_percent:requested,height_percent:bounded(height,.1,100)};
 }
 // A null height keeps the logo's native proportions for each differently shaped product.
 if(config.height_percent==null) {
  if(dimension==='width')return {...config,width_percent:requested};
  if(height==null)return config;
  return {...config,width_percent:bounded(requested*width/height,.1,100)};
 }
 const factor=bounded(requested/(dimension==='width'?width:height),
   Math.max(.1/width,.1/height),Math.min(100/width,100/height));
 return {...config,width_percent:width*factor,height_percent:height*factor};
}
export function watermarkGeometry(config,image,sourceAspect=1) {
 const iw=image.width||1,ih=image.height||1;
 const w=iw*bounded(config.width_percent??30,.1,100)/100;
 const h=config.height_percent==null?w/sourceAspect:ih*bounded(config.height_percent,.1,100)/100;
 const angle=Number(config.angle||0)*Math.PI/180,c=Math.cos(angle),s=Math.sin(angle);
 const bw=Math.abs(c)*w+Math.abs(s)*h,bh=Math.abs(s)*w+Math.abs(c)*h;
 const inset=Math.min(iw,ih)*Number(config.margin||0)/100;
 const pos=config.position||'右下';
 let cx=iw/2,cy=ih/2;
 if(pos==='自由'){cx=iw*Number(config.x_percent??50)/100;cy=ih*Number(config.y_percent??50)/100}
 else {if(pos.startsWith('左'))cx=inset+bw/2;else if(pos.startsWith('右'))cx=iw-inset-bw/2;
  if(pos.endsWith('上')||pos==='上中')cy=inset+bh/2;else if(pos.endsWith('下')||pos==='下中')cy=ih-inset-bh/2;}
 return {iw,ih,w,h,c,s,bw,bh,cx:pos==='自由'?clampCenter(cx,bw,iw):cx,cy:pos==='自由'?clampCenter(cy,bh,ih):cy,angle};
}
export function clampCenter(center,extent,dimension){return extent>=dimension?dimension/2:bounded(center,extent/2,dimension-extent/2)}
export function transformedConfig(start,geometry,kind,dx,dy) {
 const g=geometry;
 let w=g.w,h=g.h,cx=g.cx,cy=g.cy;
 if(kind==='move'){cx+=dx;cy+=dy}
 else {
  const lx=g.c*dx+g.s*dy,ly=-g.s*dx+g.c*dy;
  if(kind==='scale'){
   const raw=1+(lx*g.w+ly*g.h)/(g.w*g.w+g.h*g.h);
   const factor=bounded(raw,Math.max(g.iw*.001/g.w,g.ih*.001/g.h),Math.min(g.iw/g.w,g.ih/g.h));
   w=g.w*factor;h=g.h*factor;
  }else if(kind==='width')w=bounded(g.w+lx,g.iw*.001,g.iw);
  else if(kind==='height')h=bounded(g.h+ly,g.ih*.001,g.ih);
  const sx=(w-g.w)/2,sy=(h-g.h)/2;
  cx+=g.c*sx-g.s*sy;cy+=g.s*sx+g.c*sy;
 }
 const bw=Math.abs(g.c)*w+Math.abs(g.s)*h,bh=Math.abs(g.s)*w+Math.abs(g.c)*h;
 cx=clampCenter(cx,bw,g.iw);cy=clampCenter(cy,bh,g.ih);
 return {...start,position:'自由',x_percent:cx/g.iw*100,y_percent:cy/g.ih*100,
  ...(kind==='move'?{}:{width_percent:w/g.iw*100,
    height_percent:kind==='scale'&&start.height_percent==null?null:h/g.ih*100,aspect_locked:kind==='scale'})};
}
