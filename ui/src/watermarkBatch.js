// Selection and saved settings are independent of which watermark is being previewed.
export function visualWatermark(config={}) {
 const {watermark_ids,watermark_configs,...visual}=config;
 return visual;
}
export function normalizeWatermarkBatch(batch={}) {
 const configs={};
 for(const [id,config] of Object.entries(batch?.configs||{})){
  if(id&&config&&typeof config==='object'&&!Array.isArray(config))configs[id]={...visualWatermark(config),kind:'图片水印',watermark_id:id};
 }
 return {enabled:batch?.enabled===true,ids:[...new Set(Array.isArray(batch?.ids)?batch.ids.filter(id=>typeof id==='string'&&id.length):[])],configs};
}
export function rememberWatermark(batch,config) {
 const normalized=normalizeWatermarkBatch(batch);
 return config?.kind==='图片水印'&&config.watermark_id
  ?{...normalized,configs:{...normalized.configs,[config.watermark_id]:visualWatermark(config)}}:normalized;
}
export function materialConfig(mark,batch,defaults) {
 return {...defaults,...batch.configs?.[mark.id],kind:'图片水印',watermark_id:mark.id,watermark_name:mark.name,image_path:mark.image_path};
}
export function batchWatermarkActive(tool,config,batch) {
 return tool==='watermark'&&config.kind==='图片水印'&&batch.enabled===true;
}
export function watermarkExportConfig(tool,config,batch,library=[],defaults={}) {
 const visual=visualWatermark(config);
 if(!batchWatermarkActive(tool,visual,batch))return visual;
 const effective=rememberWatermark(batch,visual);
 return {...visual,watermark_ids:effective.ids,watermark_configs:effective.ids.map(id=>{
  const mark=library.find(mark=>mark.id===id);
  return mark?materialConfig(mark,effective,defaults):{...defaults,...effective.configs[id],kind:'图片水印',watermark_id:id};
 })};
}
export function selectionFromTemplate(config,previous) {
 const prior=normalizeWatermarkBatch(previous);
 if(Array.isArray(config.watermark_configs)){
  const entries=config.watermark_configs;
  return normalizeWatermarkBatch({enabled:true,ids:entries.map(c=>c.watermark_id),configs:{...prior.configs,...Object.fromEntries(entries.map(c=>[c.watermark_id,visualWatermark(c)]))}});
 }
 if(Object.prototype.hasOwnProperty.call(config,'watermark_ids')){
  const ids=normalizeWatermarkBatch({ids:config.watermark_ids}).ids;
  // An old multi-export template explicitly shared its top-level visual settings.
  return normalizeWatermarkBatch({enabled:true,ids,configs:{...prior.configs,...Object.fromEntries(ids.map(id=>[id,{...visualWatermark(config),watermark_id:id}]))}});
 }
 return {...prior,enabled:false};
}
