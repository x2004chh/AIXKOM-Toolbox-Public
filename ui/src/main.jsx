import {useFeedback, ERROR_MS, NOTICE_MS} from './useFeedback.js';
import React, {useEffect, useMemo, useRef, useState} from 'react';
import NotificationCenter from './NotificationCenter.jsx';
import {startNotifications} from './notificationStore.js';
import TaskCenter from './TaskCenter.jsx';
import {createRoot} from 'react-dom/client';
import {DataSettings, ImageHistory, useRecords, records, recentImages, imageKey} from './Records.jsx';
import {bridge, call, listenForShutdown} from './bridge/index.js';
import {listen} from '@tauri-apps/api/event';
import {invoke} from '@tauri-apps/api/core';
import {Button} from '@astryxdesign/core/Button';
import {CheckboxInput} from '@astryxdesign/core/CheckboxInput';
import {Slider} from '@astryxdesign/core/Slider';
import {TextInput} from '@astryxdesign/core/TextInput';
import {Theme} from '@astryxdesign/core/theme';
import {neutralTheme} from '@astryxdesign/theme-neutral/built';
import {ArrowUpRight, ArrowRight, ArrowLeft, Check, ChevronDown, CircleHelp, Clock3, Download, FileImage, Folder, FolderOpen, ImagePlus, Images, Layers3, LoaderCircle, Maximize2, Moon, RotateCcw, Save, Settings2, ShieldCheck, SlidersHorizontal, Stamp, Sun, X} from 'lucide-react';
import '@astryxdesign/core/reset.css';
import '@astryxdesign/core/astryx.css';
import '@astryxdesign/theme-neutral/theme.css';
import './style.css';
import './toolWorkspace.css';
import WatermarkPreview from './WatermarkPreview';
import {watermarkHeightPercent,resizeWatermarkPercent} from './watermarkGeometry';
import {watermarkSourceKey} from './useWatermarkSource';
import AssetBrowser from './AssetBrowser';
import {tools, toolById} from './toolRegistry';
import {ToolDirectory, ToolPages} from './ToolDirectory';
import CompressionEstimate from './CompressionEstimate';
import UpgradeImport from './UpgradeImportWizard.jsx';
import {visualWatermark,normalizeWatermarkBatch,batchWatermarkActive,watermarkExportConfig,selectionFromTemplate,rememberWatermark,materialConfig} from './watermarkBatch';

const DEFAULT_WM={kind:'图片水印',watermark_id:'builtin',watermark_name:'AIXKOM',image_path:'__builtin__',text:'AIXKOM',color:'保持原色',remove_white:false,trim:true,width_percent:30,height_percent:null,aspect_locked:true,opacity:65,margin:4,angle:0,position:'右下',x_percent:50,y_percent:50,tiled:false,output_format:'无损 PNG（原尺寸）',jpeg_quality:95};
const DEFAULT_COMP={rule_keys:[],output_mode:'platform',target_kb:3000,width:0,height:0,fit_mode:'auto',padding:'auto',unify_ratio:0,anchor:'center',sku:'',watermark_mode:'with',compression_target:'rules',target_percent:50,watermark:{enabled:true}};
const POSITIONS=['左上','上中','右上','左中','居中','右中','左下','下中','右下'];
const WM_PRESETS=[{name:'角标',detail:'轻量品牌标记',width_percent:30,opacity:65,position:'右下',angle:0,tiled:false},{name:'居中',detail:'重点保护画面',width_percent:55,opacity:38,position:'居中',angle:0,tiled:false},{name:'平铺',detail:'重复覆盖画面',width_percent:32,opacity:25,position:'居中',angle:-20,tiled:true}];
const INITIAL_PROGRESS={running:false,total:0,done:0,success:0,failures:[],results:[],cancelled:false};
const fmtSize=v=>Number.isFinite(Number(v))?(Number(v)>=1024?(Number(v)/1024).toFixed(2)+' MB':Math.round(Number(v))+' KB'):'—';
const basename=v=>String(v||'').split(/[\\/]/).pop();
const originalSizeKb=item=>item?.original_size_bytes>0 ? item.original_size_bytes/1024 : Number(item?.size_kb||0);
const itemID=item=>String(item?.id ?? item?.path ?? '');

function Field({label,hint,children}){return <div className="field"><div className="field-line"><label>{label}</label>{hint&&<small>{hint}</small>}</div>{children}</div>}
function Select({label,value,onChange,options,hint}){return <Field label={label} hint={hint}><div className="select-wrap"><select aria-label={label} value={value} onChange={e=>onChange(e.target.value)}>{options.map(o=><option key={typeof o==='string'?o:o[0]} value={typeof o==='string'?o:o[0]}>{typeof o==='string'?o:o[1]}</option>)}</select><ChevronDown size={14}/></div></Field>}
function NumberField({label,value,onChange,min=0,max=16000,suffix,disabled=false}){return <label className="number-field"><span>{label}</span><div><input type="number" disabled={disabled} aria-label={label} min={min} max={max} value={value} onChange={e=>onChange(e.target.value===''?0:Math.max(min,Math.min(max,Number(e.target.value))))}/>{suffix&&<small>{suffix}</small>}</div></label>}
function Section({title,hint,action,children}){return <section className="form-section"><div className="section-label"><h3>{title}</h3>{action||hint&&<small>{hint}</small>}</div>{children}</section>}
function ChoiceGroup({label,value,onChange,options}){return <div role="group" aria-label={label} className="choice-group">{options.map(o=>{const [v,t]=typeof o==='string'?[o,o]:o;return <button key={v} className={value===v?'active':''} onClick={()=>onChange(v)} aria-pressed={value===v}>{t}</button>})}</div>}

function useEdition(){
 const [info,setInfo]=useState(null);
 useEffect(()=>{
  if(!bridge.tauri)return;
  let active=true;
  invoke('app_info').then(v=>{if(active)setInfo(v)}).catch(()=>{});
  return ()=>{active=false};
 },[]);
 const e=info?.edition;
 const current=e?.current || (info?.version?'v'+info.version:'');
 const status=e?.newer?'有新版':e?.latest?'本机最新':'';
 const detail=e?[e.current,e.newer?'本机新版 '+e.latest:status||'未比对本机版本','Git '+e.commit].join(' · '):current;
 return {current,status,detail,newer:e?.newer};
}
function App(){
 const edition=useEdition();
 const recordPrefs=useRecords();
 const [grade,setGrade]=useState({edits:{},presets:[]});
 const [ready,setReady]=useState(bridge.isReady),[booted,setBooted]=useState(false);
 const [bridgeFeatures,setBridgeFeatures]=useState(null);
 const [moduleCapabilities,setModuleCapabilities]=useState(null);
 const [center,setCenter]=useState(false);
 const [liveclipDrain,setLiveclipDrain]=useState(false);
 const [closeRequest,setCloseRequest]=useState(null);
 const confirmClose=useRef(null);
 const [tool,setTool]=useState('home'),[items,setItems]=useState([]),[checked,setChecked]=useState(new Set()),[activeId,setActiveId]=useState(null),[subfolders,setSubfolders]=useState(true);
 const [output,setOutput]=useState(''),[rules,setRules]=useState([]),[compressor,setCompressor]=useState(DEFAULT_COMP),[watermark,renderWatermark]=useState(DEFAULT_WM);
 const [watermarkBatch,renderWatermarkBatch]=useState({enabled:false,ids:[],configs:{}});
 const watermarkRef=useRef(DEFAULT_WM),watermarkBatchRef=useRef({enabled:false,ids:[],configs:{}}),textWatermarkRef=useRef(null);
 // Keep event-time state synchronous: rapid material switches must not lose edits.
 const setWatermarkBatch=update=>{const next=typeof update==='function'?update(watermarkBatchRef.current):update;watermarkBatchRef.current=next;renderWatermarkBatch(next)};
 const setWatermark=update=>{const previous=watermarkRef.current;const next=typeof update==='function'?update(previous):update;let batch=watermarkBatchRef.current;if(sessionLoaded.current)batch=rememberWatermark(batch,previous);batch=rememberWatermark(batch,next);setWatermarkBatch(batch);if(next.kind==='文字水印')textWatermarkRef.current=next;watermarkRef.current=next;renderWatermark(next)};
 const [watermarks,setWatermarks]=useState([]),[presets,setPresets]=useState([]),[nameDialog,setNameDialog]=useState(null),[nameBusy,setNameBusy]=useState(false),[category,setCategory]=useState(''),[categoryBusy,setCategoryBusy]=useState(false),[thumbSize,setThumbSize]=useState('large'),[dragOver,setDragOver]=useState(false);
 const dragDepth=useRef(0),importBusy=useRef(false);
 const [settingsTab,setSettingsTab]=useState('compression'),[dragActive,setDragActive]=useState(false),[estimateRecord,setEstimateRecord]=useState(null),[estimateBusy,setEstimateBusy]=useState(false),[estimateError,setEstimateError]=useState('');
 const estimateRevision=useRef(0);
 const [prefs,setPrefs]=useState({theme:'light',reduce_motion:false}),[history,setHistory]=useState([]),[drawer,setDrawer]=useState(null);
 const [progress,setProgress]=useState(INITIAL_PROGRESS),[preview,setPreview]=useState(null),[previewBusy,setPreviewBusy]=useState(false),[previewError,setPreviewError]=useState(''),[original,setOriginal]=useState(false);
 const [toast,setToast,dismissToast]=useFeedback(null),[actionBusy,setActionBusy]=useState(''),[search,setSearch]=useState(''),[showResults,setShowResults]=useState(false),[editRule,setEditRule]=useState(null),[ruleSaving,setRuleSaving]=useState(false);
 const request=useRef(0),oldRunning=useRef(false),progressBusy=useRef(false),sessionLoaded=useRef(false),selectedBeforeAdd=useRef(new Set());
 const currentTool=toolById.get(tool);
 const imageWorkspace=currentTool?.workspace==='images';
 const acceptsImageDrops=tool==='home'||imageWorkspace||tool==='color-grade';
 const isDark=prefs.theme==='dark';
 const notify=(text,type='info')=>setToast({text,type,source:currentTool?.label || '工具箱'},type==='error'?ERROR_MS:NOTICE_MS);
 const run=async(name,...args)=>{try{return await call(name,...args)}catch(e){notify(e.message||String(e),'error');return null}};
 const changeComp=(key,value)=>setCompressor(s=>({...s,[key]:value}));
 const changeWm=(key,value)=>setWatermark(s=>({...s,[key]:value}));
 const resetWatermark=()=>{setWatermark(s=>({...s,...Object.fromEntries(['color','remove_white','trim','width_percent','height_percent','aspect_locked','opacity','margin','angle','position','x_percent','y_percent','tiled'].map(key=>[key,DEFAULT_WM[key]]))}));setOriginal(false);notify('水印参数已重置，已恢复素材原始宽高比例。','success')};
 const active=items.find(i=>itemID(i)===activeId);
 const activeIndex=items.findIndex(i=>itemID(i)===activeId);
 const allowMultiple=tool==='watermark'||tool==='color-grade';
 const multiWatermark=batchWatermarkActive(allowMultiple?'watermark':tool,watermark,watermarkBatch);
 const missingBatchIds=watermarkBatch.ids.filter(id=>!watermarks.some(m=>m.id===id));
 const batchSelectionInvalid=multiWatermark&&(!watermarkBatch.ids.length||missingBatchIds.length>0);
 const currentConfig=useMemo(()=>tool==='watermark'?watermarkExportConfig(tool,watermark,watermarkBatch,watermarks,DEFAULT_WM):{...compressor,watermark:{...visualWatermark(watermark),enabled:compressor.watermark_mode!=='without'}},[tool,compressor,watermark,watermarkBatch,watermarks]);
 const filtered=useMemo(()=>items.filter(i=>!search||[i.name,i.sku,i.import_folder,i.relative_dir,i.category].some(s=>String(s||'').toLowerCase().includes(search.toLowerCase()))),[items,search]);
 const completed=progress.total>0 && !progress.running;
 const failedCount=progress.failed_count ?? progress.failures?.length ?? 0;
 const douyinRules=rules.filter(r=>/抖|douyin|doudian/i.test(String(r.platform)+' '+String(r.key)));
 const primaryRules=douyinRules.length?douyinRules:rules.slice(0,3);
 const otherRules=rules.filter(r=>!primaryRules.includes(r));
 const outputPerImage=tool==='compressor'&&compressor.output_mode!=='compression'?compressor.rule_keys.length*(compressor.output_mode==='both'?2:1):1;
 const outputEstimate=checked.size*outputPerImage*(tool==='compressor'&&compressor.watermark_mode==='both'?2:multiWatermark?watermarkBatch.ids.length:1);
 const editingWatermark=tool==='watermark'||(tool==='compressor'&&settingsTab==='watermark');
 const visualTool=editingWatermark?'watermark':tool;
 const visualConfig=editingWatermark?watermark:currentConfig;
 const largestSelected=useMemo(()=>items.filter(i=>checked.has(itemID(i))).reduce((best,i)=>!best||originalSizeKb(i)>originalSizeKb(best)?i:best,null),[items,checked]);
 const estimateConfig=useMemo(()=>({...compressor,watermark:{...watermark,enabled:compressor.watermark_mode!=='without'},item_ids:[...checked]}),[compressor,watermark,checked]);
 const estimateKey=useMemo(()=>JSON.stringify(estimateConfig)+JSON.stringify(rules)+String(originalSizeKb(largestSelected)),[estimateConfig,rules,largestSelected]);
 const outputGrouping=tool==='watermark'?`批量添加水印 / ${multiWatermark?'所选 '+watermarkBatch.ids.length+' 种水印分别建目录':watermark.watermark_name||'水印名称'}${active?.import_folder?' / '+(active.import_folder_group||active.import_folder):''}${active?.category?' / '+active.category:''}${active?.relative_dir?' / '+active.relative_dir:''}`:`商品图压缩 / ${watermark.watermark_name||'水印名称'} / ${compressor.watermark_mode==='both'?'有水印 + 无水印':compressor.watermark_mode==='without'?'无水印':'有水印'} / 货号或导入文件夹 / 比例`;

 useEffect(()=>{
   const shutdown=bridge.tauri && listenForShutdown({
     confirm:({active_tasks})=>new Promise(resolve=>{
       confirmClose.current=resolve;
       setCloseRequest({activeTasks:active_tasks});
     }),
     onStatus:status=>{
       if(status.state==='liveclip_waiting')setLiveclipDrain(true);
       if(status.state==='timed_out')notify('仍有任务正在停止。任务退出后，请再次关闭窗口。','error');
     },
     onError:error=>notify(error.message,'error'),
   });
   const publishHold=bridge.tauri ? listen("publish-hold",e=>notify(e.payload,"error")) : null;
   const activation=bridge.tauri ? listen('liveclip-activate',()=>setTool('liveclip')) : null;
   const unsubscribe=bridge.onReady(()=>setReady(true),error=>notify('启动失败：'+error.message,'error'));
   return ()=>{
     publishHold?.then(dispose=>dispose()).catch(()=>{});
     unsubscribe();
     activation?.then(dispose=>dispose()).catch(()=>{});
     shutdown?.close?.();
     confirmClose.current?.(false);
     confirmClose.current=null;
   };
 },[]);
 const answerClose=accepted=>{
   confirmClose.current?.(accepted);
   confirmClose.current=null;
   setCloseRequest(null);
 };
 useEffect(()=>{if(!ready)return;let live=true;(async()=>{try{const r=await call('bootstrap');if(!live)return;if(bridge.tauri)setBridgeFeatures(r.bridge_features);setModuleCapabilities(r.module_capabilities??null);const list=r.items||[];setItems(list);setChecked(new Set(list.map(itemID)));setActiveId(list[0]?itemID(list[0]):null);setOutput(r.output||'');setRules(r.rules||[]);setWatermarks(r.watermarks||[]);setPresets(r.presets||[]);setHistory(r.history||[]);setPrefs(p=>({...p,...r.preferences}));const s=r.session||{};if(s.watermark_text?.kind==='文字水印')textWatermarkRef.current=visualWatermark(s.watermark_text);if(s.grade&&typeof s.grade.edits==='object'&&Array.isArray(s.grade.presets))setGrade(s.grade);setWatermarkBatch(normalizeWatermarkBatch(s.watermark_batch));if(Array.isArray(s.compressor?.rule_keys))setCompressor(v=>({...v,...s.compressor,watermark_mode:s.compressor.watermark_mode||'with'}));else{const d=(r.rules||[]).filter(q=>/抖|douyin|doudian/i.test(String(q.platform)+' '+String(q.key)));setCompressor(v=>({...v,...s.compressor,watermark_mode:s.compressor?.watermark_mode||'with',rule_keys:(d.length?d:(r.rules||[]).slice(0,1)).map(q=>q.key)}))}if(s.watermark)setWatermark(v=>({...v,...visualWatermark(s.watermark),watermark_id:s.watermark.watermark_id||(s.watermark.image_path&&s.watermark.image_path!=='__builtin__'?'':'builtin')}));if(['large','compact'].includes(s.thumb_size))setThumbSize(s.thumb_size);if(s.tool==='home'||toolById.has(s.tool))setTool(s.tool);sessionLoaded.current=true;setBooted(true);if(bridge.tauri&&r.bridge_features?.progress===false)return;const p=await call('progress');if(live&&p){setProgress({...INITIAL_PROGRESS,...p});oldRunning.current=!!p.running;}}catch(e){notify('启动失败：'+e.message,'error')}})();return()=>{live=false}},[ready]);
 useEffect(()=>{document.documentElement.dataset.reduceMotion=String(!!prefs.reduce_motion);},[prefs.reduce_motion]);
 useEffect(()=>{if(!booted||!sessionLoaded.current||bridgeFeatures?.save_session===false)return;const timer=setTimeout(()=>{run('save_session',{schema_version:2,tool,compressor,watermark,watermark_text:textWatermarkRef.current,watermark_batch:rememberWatermark(watermarkBatch,watermark),thumb_size:thumbSize,grade})},500);return()=>clearTimeout(timer)},[tool,compressor,watermark,watermarkBatch,thumbSize,grade,booted,bridgeFeatures]);
 useEffect(()=>{if(!ready||!activeId||!imageWorkspace||dragActive){setPreviewBusy(false);return;}let seq=++request.current;setPreviewBusy(true);setPreviewError('');const timer=setTimeout(async()=>{try{const r=await call('preview',activeId,visualTool,{...visualConfig,original});if(seq!==request.current)return;if(visualTool==='watermark'){const key=watermarkSourceKey(visualConfig);setPreview(previous=>({...r,sourceKey:key,source_aspect:r.source_aspect||r.mark?.source_aspect||(previous?.sourceKey===key?previous.source_aspect:null)}))}else setPreview(r);setPreviewError(r.error||'')}catch(e){if(seq===request.current){setPreview(null);setPreviewError(e.message)}}finally{if(seq===request.current)setPreviewBusy(false)}},200);return()=>{clearTimeout(timer);request.current++}},[ready,activeId,tool,visualTool,visualConfig,original,rules,dragActive]);
 useEffect(()=>{
   if(!ready || !progress.running)return;
   let live=true;
   const timer=setInterval(async()=>{
     if(progressBusy.current)return;
     progressBusy.current=true;
     try {
       const p=await call('progress',true);
       if(!live || !p)return;
       setProgress(old=>p.running && p.id===old.id && p.done===old.done && p.total===old.total ? old : {...INITIAL_PROGRESS,...p});
       if(oldRunning.current && !p.running){
         notify(`${p.cancelled?'任务已停止':'处理结束'}：已保存 ${p.success||0} 项，失败 ${p.failures?.length||0} 项。`,p.failures?.length?'error':'success');
         if(imageWorkspace)setShowResults(true);
         const h=await call('history');
         setHistory(Array.isArray(h)?h:[]);
       }
       oldRunning.current=!!p.running;
     } catch { /* Retry transient bridge errors on the next active-job poll. */ }
     finally {progressBusy.current=false;}
   },650);
   return ()=>{live=false;clearInterval(timer)};
 },[ready,imageWorkspace,progress.running]);

 const updateItems=r=>{if(!r)return;const next=r.items||[];setItems(next);setOutput(r.output||output);setChecked(prev=>new Set(next.filter(i=>prev.has(itemID(i))||!selectedBeforeAdd.current.has(itemID(i))).map(itemID)));setActiveId(old=>next.some(i=>itemID(i)===old)?old:next[0]?itemID(next[0]):null);setOriginal(false);};
 useEffect(()=>{
   const revision=++estimateRevision.current;
   if(!ready||tool!=='compressor'||!largestSelected||dragActive){setEstimateBusy(false);return;}
   setEstimateBusy(true);setEstimateError('');
   const timer=setTimeout(async()=>{try{const data=await call('compression_estimate',estimateConfig);if(revision!==estimateRevision.current)return;if(!data.cancelled)setEstimateRecord({key:estimateKey,data});}catch(e){if(revision===estimateRevision.current)setEstimateError({key:estimateKey,message:e.message})}finally{if(revision===estimateRevision.current)setEstimateBusy(false)}},220);
   return()=>{clearTimeout(timer);estimateRevision.current++};
 },[ready,tool,estimateKey,dragActive]);
 useEffect(()=>{setCategory(active?.category||'')},[activeId,active?.category]);
 useEffect(()=>{
   const hasFiles=e=>Array.from(e.dataTransfer?.types||[]).includes('Files');
   const enter=e=>{if(!hasFiles(e))return;e.preventDefault();if(!acceptsImageDrops)return;dragDepth.current++;setDragOver(true)};
   const over=e=>{if(!hasFiles(e))return;e.preventDefault();e.dataTransfer.dropEffect=acceptsImageDrops?'copy':'none';if(!acceptsImageDrops)return;setDragOver(true)};
   const leave=e=>{if(!hasFiles(e))return;dragDepth.current=Math.max(0,dragDepth.current-1);if(!dragDepth.current)setDragOver(false)};
   const drop=e=>{if(hasFiles(e))e.preventDefault();dragDepth.current=0;setDragOver(false)};
   const received=async e=>{const paths=e.detail?.paths;if(!acceptsImageDrops||!Array.isArray(paths)||!paths.length||importBusy.current)return;importBusy.current=true;setActionBusy('import');selectedBeforeAdd.current=new Set(items.map(itemID));try{updateItems(await call('import_paths',paths,subfolders));if(tool==='home')setTool('watermark');notify('拖入素材已添加。','success')}catch(err){notify(err.message,'error')}finally{importBusy.current=false;setActionBusy('');setDragOver(false)}};
   document.addEventListener('dragenter',enter);document.addEventListener('dragover',over);document.addEventListener('dragleave',leave);document.addEventListener('drop',drop);
   const failed=e=>{if(!acceptsImageDrops)return;setDragOver(false);notify(e.detail?.message||'无法取得拖入路径，请通过添加图片按钮导入。','error')};window.addEventListener('aixkom-drop-error',failed);window.addEventListener('aixkom-files-dropped',received);
   return()=>{document.removeEventListener('dragenter',enter);document.removeEventListener('dragover',over);document.removeEventListener('dragleave',leave);document.removeEventListener('drop',drop);window.removeEventListener('aixkom-files-dropped',received);window.removeEventListener('aixkom-drop-error',failed)};
 },[items,subfolders,tool,output]);
 const add=async(folder=false)=>{setActionBusy('import');selectedBeforeAdd.current=new Set(items.map(itemID));try{updateItems(await call(folder?'add_folder':'add_files',...(folder?[subfolders]:[])));}catch(e){notify(e.message,'error')}finally{setActionBusy('')}};
 const clear=async()=>{if(progress.running)return;const r=await run('clear_files');if(r){setItems(r.items||[]);setChecked(new Set());setActiveId(null);setPreview(null);setPreviewError('');}};
 const chooseOutput=async()=>{const p=await run('choose_output');if(p)setOutput(p)};
 const enableWatermarkBatch=enabled=>setWatermarkBatch(previous=>({...rememberWatermark(previous,watermarkRef.current),enabled,ids:enabled&&!previous.ids.length?(watermarks.some(m=>m.id===watermark.watermark_id)?[watermark.watermark_id]:[]):previous.ids}));
 const toggleExportMark=id=>setWatermarkBatch(previous=>({...previous,ids:previous.ids.includes(id)?previous.ids.filter(value=>value!==id):[...previous.ids,id]}));
 const selectMark=mark=>{const batch=rememberWatermark(watermarkBatchRef.current,watermarkRef.current);setWatermark(materialConfig(mark,batch,DEFAULT_WM));setOriginal(false)};
 const changeWatermarkKind=kind=>{
  const current=watermarkRef.current;
  if(kind===current.kind)return;
  if(kind==='文字水印') {
   const text=textWatermarkRef.current||{...current,kind,watermark_name:'文字_'+(current.text||'水印')};
   setWatermark({...text,watermark_id:current.watermark_id,image_path:current.image_path});
  }else{
   const mark=watermarks.find(m=>m.id===current.watermark_id);
   if(mark)selectMark(mark);
   else if(!current.watermark_id&&current.image_path)setWatermark({...DEFAULT_WM,kind,watermark_id:'',image_path:current.image_path,watermark_name:basename(current.image_path)});
   else if(watermarks.length)selectMark(watermarks[0]);
  }
 };
 const chooseMark=async()=>{setActionBusy('watermark');const r=await run('add_watermark','');setActionBusy('');if(r?.watermarks){setWatermarks(r.watermarks);const mark=r.watermarks.find(m=>m.id===r.selected_id);if(mark){selectMark(mark);if(allowMultiple&&watermarkBatch.enabled){const added=r.watermarks.filter(m=>!watermarks.some(old=>old.id===m.id)).map(m=>m.id);setWatermarkBatch(b=>({...b,ids:[...new Set([...b.ids,...added,mark.id])]}))}notify('水印已存入素材库，下次直接选择即可。','success')}}};
 const saveCategory=async batch=>{const ids=batch?[...checked]:activeId?[activeId]:[];if(!ids.length||categoryBusy)return;setCategoryBusy(true);try{const r=await run('update_item_notes',ids,category.trim());if(r?.items){setItems(r.items);notify(`已为 ${ids.length} 张图片保存分类备注。`,'success')}}finally{setCategoryBusy(false)}};
 const applyPreset=p=>{const current=watermarkRef.current;const settings=visualWatermark(p.config);if(current.kind==='图片水印'&&settings.kind!=='文字水印')setWatermark({...DEFAULT_WM,...settings,kind:current.kind,watermark_id:current.watermark_id,watermark_name:current.watermark_name,image_path:current.image_path});else setWatermark({...DEFAULT_WM,...settings,watermark_id:settings.watermark_id||(settings.image_path&&settings.image_path!=='__builtin__'?'':'builtin')});setOriginal(false);notify('已将预设应用到当前水印：'+p.name,'success')};
 const submitName=async()=>{if(!nameDialog?.value.trim())return;setNameBusy(true);let r;try{if(nameDialog.kind==='watermark'){r=await call('rename_watermark',nameDialog.id,nameDialog.value.trim());setWatermarks(r.watermarks||[]);const mark=r.watermarks?.find(m=>m.id===nameDialog.id);if(mark&&watermark.watermark_id===mark.id)setWatermark(s=>({...s,watermark_name:mark.name}));}
 else if(nameDialog.kind==='preset-delete'){r=await call('delete_preset',nameDialog.id);setPresets(r.presets||[])}
 else{r=await call('save_preset',nameDialog.value.trim(),visualWatermark(nameDialog.config||watermark),nameDialog.id||null);setPresets(r.presets||[])}
 setNameDialog(null);notify('已保存。','success')}catch(e){notify(e.message,'error')}finally{setNameBusy(false)}};
 const toggle=id=>setChecked(prev=>{const n=new Set(prev);n.has(id)?n.delete(id):n.add(id);return n});
 const selectAll=()=>setChecked(checked.size===items.length?new Set():new Set(items.map(itemID)));
 const start=async()=>{if(!checked.size)return notify('请勾选至少一张图片。');if(batchSelectionInvalid)return notify(missingBatchIds.length?'所选水印已不可用，请重新勾选。':'请至少勾选一种导出水印。');setActionBusy('start');const r=await run('start_export',tool,{...currentConfig,item_ids:[...checked]},output);setActionBusy('');if(r?.ok){oldRunning.current=true;setProgress({...INITIAL_PROGRESS,running:true,total:outputEstimate});setShowResults(false);setToast(null)}};
 const editorWatermarkConfig=watermarkExportConfig('watermark',watermark,watermarkBatch,watermarks,DEFAULT_WM);
 const editorMarks=editorWatermarkConfig.watermark_ids;
 const editorImageMarkAvailable=watermark.watermark_id ? watermarks.some(mark=>mark.id===watermark.watermark_id) : Boolean(watermark.image_path);
 const editorMarkInvalid=editorMarks ? (!editorMarks.length||missingBatchIds.length>0) :
   (watermark.kind==='文字水印' ? !watermark.text?.trim() : !editorImageMarkAvailable);
 const editorMarkLabel=editorMarks ? editorMarks.length+' 套水印' : watermark.watermark_name||watermark.text||'未选水印';
 const editorTransfer=async(target,ids,stagedOutput)=>{
   if(!ids.length)throw Error('请勾选要处理的图片。');
   if(target==='watermark-export'){
     if(progress.running)throw Error('请等待正在运行的批量任务完成。');
     if(editorMarkInvalid)throw Error('请在水印设置中选择有效的水印。');
     const result=await call('start_export','watermark',{...editorWatermarkConfig,item_ids:ids},stagedOutput||output);
     if(!result?.ok)throw Error('未能开始导出水印，请重试。');
     oldRunning.current=true;setProgress({...INITIAL_PROGRESS,running:true,total:ids.length*(editorMarks?.length||1)});
     setShowResults(false);return;
   }
   setChecked(new Set(ids));setActiveId(ids[0]);setSearch('');setPreview(null);nav(target);
 };
 const retry=async()=>{const r=await run('retry_failed');if(r?.ok){oldRunning.current=true;setProgress(p=>({...p,running:true}));notify('正在重试失败项目。')}};
 const saveTemplate=async()=>{const inGrade=tool==='color-grade';const r=await run('save_template',inGrade?'watermark':tool,inGrade?editorWatermarkConfig:currentConfig);if(r?.path)notify('模板已保存。','success')};
 const loadTemplate=async()=>{const r=await run('load_template');if(r?.config){if(tool==='color-grade'&&r.tool!=='watermark'){notify('请选择批量水印模板。','error');return}if(r.tool==='compressor'){setCompressor(s=>({...s,...r.config}));if(r.config.watermark)setWatermark({...DEFAULT_WM,...visualWatermark(r.config.watermark),watermark_id:r.config.watermark.watermark_id||(r.config.watermark.image_path&&r.config.watermark.image_path!=='__builtin__'?'':'builtin')});setTool('compressor')}else{const batch=selectionFromTemplate(r.config,rememberWatermark(watermarkBatchRef.current,watermarkRef.current));const currentId=r.config.watermark_id||(r.config.image_path&&r.config.image_path!=='__builtin__'?'':'builtin');const config=r.config.watermark_configs?.find(c=>c.watermark_id===currentId)||r.config;const mark=watermarks.find(m=>m.id===currentId);const next={...DEFAULT_WM,...visualWatermark(config),watermark_id:currentId,...(mark&&config.kind!=='文字水印'?{watermark_name:mark.name,image_path:mark.image_path}:{})};setWatermark(next);setWatermarkBatch(rememberWatermark(batch,next));if(tool!=='color-grade')setTool('watermark')}notify('模板已载入。','success')}};
 const updatePrefs=async patch=>{const next={...prefs,...patch};setPrefs(next);await run('update_preferences',next)};
 useEffect(()=>{if(ready&&bridge.tauri)records('read')},[ready]);
 const recent=recentImages(history,recordPrefs);
 const openDrawer=async name=>{setDrawer(name);if(name==='history'){const r=await run('history');if(Array.isArray(r))setHistory(r)}};
 const nav=next=>{dragDepth.current=0;setDragOver(false);setTool(next);setSettingsTab('compression');setOriginal(false);setShowResults(false)};
 useEffect(()=>{
   if(!booted)return;
   const activate=()=>{
     if(!window.aixkomOpenQianchuan)return;
     window.aixkomOpenQianchuan=false;
     nav('qianchuan');
   };
   window.addEventListener('aixkom-open-qianchuan',activate);
   activate();
   return ()=>window.removeEventListener('aixkom-open-qianchuan',activate);
 },[booted]);
 const previewRule=rules.find(r=>r.key===compressor.rule_keys?.[0]);
 const move=delta=>{if(items.length){const i=(activeIndex+delta+items.length)%items.length;setActiveId(itemID(items[i]));setOriginal(false)}};
 const cardHover=e=>{const r=e.currentTarget.getBoundingClientRect();e.currentTarget.style.setProperty('--mx',`${e.clientX-r.left}px`);e.currentTarget.style.setProperty('--my',`${e.clientY-r.top}px`)};
 const applyRule=async()=>{setRuleSaving(true);const r=await run('update_rule',editRule.key,editRule.width,editRule.height,editRule.max_kb);setRuleSaving(false);if(r?.rules){setRules(r.rules);setEditRule(null);notify('规格已保存到工具箱独立规则。','success')}};
 const renderRule=r=><div className="rule-shell" key={r.key}><label className={'rule-row '+(compressor.rule_keys.includes(r.key)?'selected':'')}><input type="checkbox" checked={compressor.rule_keys.includes(r.key)} onChange={()=>changeComp('rule_keys',compressor.rule_keys.includes(r.key)?compressor.rule_keys.filter(k=>k!==r.key):[...compressor.rule_keys,r.key])}/><span><strong>{r.name}</strong><small>{r.width} × {r.height} {r.max_kb?` / ≤ ${fmtSize(r.max_kb)}`:''}</small></span></label><button aria-label={'编辑 '+r.name+' 规格'} title="编辑规格" onClick={()=>setEditRule({...r})}><Settings2 size={12}/></button></div>;

 function renderWatermarkSettings(image,sourceAspect) {
  const displayedHeight=watermarkHeightPercent(watermark,image,sourceAspect);
  const widthPending=displayedHeight==null&&watermark.aspect_locked===false;
  const heightPending=displayedHeight==null&&watermark.aspect_locked!==false;
  function resizeDimension(dimension,value) {
   setWatermark(config=>resizeWatermarkPercent(config,dimension,value,image,sourceAspect));
  }
  return <>
       <Section title="我的预设" hint="应用到当前水印"><p className="helper preset-scope">参数预设应用于当前水印，不影响其他已保存水印。</p><div className="named-presets">{presets.map(p=><div key={p.id}><button className="preset-use" onClick={()=>applyPreset(p)} title={p.name}><Save size={13}/><span>{p.name}</span></button><button className="preset-manage" title="重命名预设" aria-label={'重命名预设 '+p.name} onClick={()=>setNameDialog({kind:'preset',id:p.id,value:p.name,config:p.config,title:'重命名预设'})}><Settings2 size={13}/></button><button className="preset-manage" title="删除预设" aria-label={'删除预设 '+p.name} onClick={()=>setNameDialog({kind:'preset-delete',id:p.id,value:p.name,title:'删除预设'})}><X size={13}/></button></div>)}</div><button className="save-named-preset" onClick={()=>setNameDialog({kind:'preset',value:'',title:'保存水印预设'})}><Save size={14}/> 保存当前设置为预设</button>{!presets.length&&<p className="helper">保存当前单套参数；选择水印后点预设名称，仅应用到当前水印。</p>}<details><summary>基础快捷方案 <ChevronDown size={13}/></summary><div className="preset-row space-top">{WM_PRESETS.map(p=><button key={p.name} onClick={()=>{const {name,detail,...settings}=p;setWatermark(s=>({...s,...settings}))}}><span>{p.name==='角标'?<Maximize2 size={16}/>:p.name==='平铺'?<Layers3 size={16}/>:<Stamp size={16}/>}</span><strong>{p.name}</strong></button>)}</div></details></Section>
       <Section title="水印素材库"><ChoiceGroup label="水印类型" value={watermark.kind} onChange={changeWatermarkKind} options={['图片水印','文字水印']}/>{watermark.kind==='图片水印'?<>{allowMultiple&&<div className="watermark-batch-controls"><CheckboxInput label="多水印分别导出" value={watermarkBatch.enabled} onChange={enableWatermarkBatch} size="sm"/>{watermarkBatch.enabled&&<div className="watermark-batch-info"><strong>已选 {watermarkBatch.ids.length} 种水印 · 每图 {watermarkBatch.ids.length} 份</strong><p>每种水印各生成一套，可分别设置大小、位置、透明度和导出格式。</p><small>勾选控制导出；点击卡片编辑该套参数，切换后自动保留。</small>{!watermarkBatch.ids.length&&<p className="batch-selection-error" role="alert">请至少勾选一种导出水印。</p>}{missingBatchIds.length>0&&<p className="batch-selection-error" role="alert">有 {missingBatchIds.length} 个已选水印不可用。<button onClick={()=>setWatermarkBatch(b=>({...b,ids:b.ids.filter(id=>watermarks.some(m=>m.id===id))}))}>移除失效选择</button></p>}</div>}</div>}<div className={'watermark-library '+(multiWatermark?'multiple-export':'')}>{watermarks.map(m=><div className={'library-row '+(watermark.watermark_id===m.id?'selected ':'')+(multiWatermark&&watermarkBatch.ids.includes(m.id)?'export-selected':'')} key={m.id}>{multiWatermark&&<label className="library-export-check" title={'导出 '+m.name}><input type="checkbox" aria-label={'导出水印 '+m.name} checked={watermarkBatch.ids.includes(m.id)} onChange={()=>toggleExportMark(m.id)}/><span>导出</span></label>}<button className="library-select" aria-label={'使用水印 '+m.name} aria-pressed={watermark.watermark_id===m.id} title="点击预览并编辑此水印" onClick={()=>selectMark(m)}><span className="library-thumb">{m.thumbnail?<img src={m.thumbnail} alt={m.name}/>:<Stamp size={22}/>}</span><span><strong>{m.name}</strong><small>{m.id==='builtin'?'内置标识':'已保存到素材库'}</small></span>{watermark.watermark_id===m.id&&<span className="library-preview-badge">预览</span>}</button><button aria-label={'重命名水印 '+m.name} title="备注水印名称" className="library-rename" onClick={()=>setNameDialog({kind:'watermark',id:m.id,value:m.name,title:'水印名称'})}><Settings2 size={14}/></button></div>)}</div>{!watermark.watermark_id&&watermark.image_path&&<p className="helper">当前使用旧模板外部素材：{basename(watermark.image_path)}。可添加到素材库后长期使用。</p>}<button className="add-watermark" onClick={chooseMark} disabled={!!actionBusy}><ImagePlus size={15}/> {actionBusy==='watermark'?'正在添加':'添加水印到素材库'}</button><p className="helper">添加一次即可反复选用；白色标识在浅色图上可切换为纯黑。</p></>:<div className="space-top"><TextInput label="水印文字" value={watermark.text} onChange={v=>setWatermark(s=>({...s,text:v,watermark_name:!s.watermark_name||s.watermark_name==='文字_'+s.text?'文字_'+v:s.watermark_name}))} size="sm" width="100%"/><TextInput label="水印名称（导出文件夹）" value={watermark.watermark_name||''} onChange={v=>changeWm('watermark_name',v)} size="sm" width="100%"/></div>}<Field label="颜色"><ChoiceGroup label="水印颜色" value={watermark.color} onChange={v=>changeWm('color',v)} options={['保持原色','纯白','纯黑']}/></Field></Section>
       <Section title="位置与排列"><div className="position-section"><div className={'position-grid '+(watermark.tiled?'is-disabled':'')}>{POSITIONS.map(pos=><button key={pos} aria-label={pos} title={pos} disabled={watermark.tiled} className={watermark.position===pos?'active':''} onClick={()=>changeWm('position',pos)}><span/></button>)}</div><div><strong>{watermark.tiled?'整图平铺':watermark.position==='自由'?'自由定位':watermark.position}</strong><p>{watermark.position==='自由'?`X ${Number(watermark.x_percent).toFixed(1)}% · Y ${Number(watermark.y_percent).toFixed(1)}%`:'可在预览中直接拖动水印'}</p><CheckboxInput label="平铺水印" value={watermark.tiled} onChange={v=>changeWm('tiled',v)} size="sm"/></div></div>{!watermark.tiled&&<p className="helper">拖动预览里的水印设置任意位置；点击九宫格恢复对齐。位置按图片比例保存。</p>}</Section>
       <Section title="水印宽高与透明度" action={<button type="button" className="reset-watermark" aria-label="一键重置水印参数" title="恢复当前水印的原始比例、默认大小、位置与效果" onClick={resetWatermark}><RotateCcw size={13}/> 重置参数</button>}><CheckboxInput label="锁定宽高比例" value={watermark.aspect_locked!==false} onChange={v=>changeWm('aspect_locked',v)} size="sm"/><div className="dimension-controls"><div><NumberField label="水印宽度占比" disabled={widthPending} min={.1} max={100} value={Number(Number(watermark.width_percent).toFixed(2))} onChange={v=>resizeDimension('width',v)} suffix="%"/><Slider label="调整水印宽度" isDisabled={widthPending} value={Number(watermark.width_percent)} min={.1} max={100} step={.1} onChange={v=>resizeDimension('width',v)} width="100%"/></div><div><NumberField label="水印高度占比" disabled={heightPending} min={.1} max={100} value={displayedHeight==null?'':Number(displayedHeight.toFixed(2))} onChange={v=>resizeDimension('height',v)} suffix="%"/><Slider label="调整水印高度" isDisabled={heightPending} value={Math.max(.1,Math.min(100,displayedHeight))} min={.1} max={100} step={.1} onChange={v=>resizeDimension('height',v)} width="100%"/></div></div><p className="helper">占比分别相对于图片宽、高。右下角等比缩放，右边和下边可独立拉伸。</p><div className="space-top opacity-controls"><NumberField label="水印不透明度" min={1} max={100} value={watermark.opacity} onChange={v=>changeWm('opacity',v)} suffix="%"/><Slider label="不透明度" value={watermark.opacity} min={1} max={100} step={1} onChange={v=>changeWm('opacity',v)} valueDisplay="text" formatValue={v=>`${v}%`} width="100%"/></div></Section>
       <details className="advanced-section"><summary>更多水印设置 <ChevronDown size={14}/></summary><div className="slider-stack"><Slider label="边距（占短边）" value={watermark.margin} min={0} max={25} step={1} onChange={v=>changeWm('margin',v)} valueDisplay="text" formatValue={v=>`${v}%`} width="100%"/><Slider label="旋转角度" value={watermark.angle} min={-90} max={90} step={1} onChange={v=>changeWm('angle',v)} valueDisplay="text" formatValue={v=>`${v}°`} width="100%"/></div>{watermark.kind==='图片水印'&&<div className="checkbox-stack"><CheckboxInput label="裁去透明空边" value={watermark.trim} onChange={v=>changeWm('trim',v)} size="sm"/><CheckboxInput label="去除白底" description="白色标识请关闭此项" value={watermark.remove_white} onChange={v=>changeWm('remove_white',v)} size="sm"/></div>}<p className="helper">批量水印默认保留原尺寸，以 PNG 无损保存水印合成结果。选择 JPG / WebP 会重新有损编码。</p><Select label="导出格式" value={watermark.output_format} onChange={v=>changeWm('output_format',v)} options={['无损 PNG（原尺寸）','保持原格式','统一为 JPG','统一为 PNG']}/><Slider label="JPG / WebP 质量" value={watermark.jpeg_quality} min={60} max={100} step={1} onChange={v=>changeWm('jpeg_quality',v)} valueDisplay="text" width="100%"/></details>
  </>;
 }

 return <Theme theme={neutralTheme} mode={prefs.theme}><div className={'app '+(isDark?'dark':'light')}>
  <header className="topbar"><button className="brand" onClick={()=>nav('home')} aria-label="返回工作台"><span className="brand-symbol">A<span>·</span></span><span className="brandMeta" title={edition.detail}><span><strong>AIXKOM</strong><small>电商工具箱</small></span>
   {edition.current&&<span className="buildLabel">{edition.current}{edition.status&&<b className={edition.newer?'newer':''}>{edition.status}</b>}</span>}</span></button>
   <nav className="main-nav" aria-label="主要导航">
    <button className={tool==='home'?'active':''} aria-current={tool==='home'?'page':undefined} onClick={()=>nav('home')}><Layers3 size={15}/><span>工作台</span></button>
    {tools.map(({id,label,icon:ToolIcon})=><button key={id} className={tool===id?'active':''} aria-current={tool===id?'page':undefined} onClick={()=>nav(id)}><ToolIcon size={16} strokeWidth={1.7}/><span>{label}</span></button>)}
   </nav>
   <div className="top-actions"><NotificationCenter closing={!!closeRequest}/>{bridge.tauri&&<button className="task-top" onClick={()=>setCenter(true)}>任务中心</button>}<button className={'task-top '+(progress.running?'has-running':'')} onClick={()=>openDrawer('history')} title="任务记录"><Clock3 size={16}/><span>{progress.running?'处理中':'任务记录'}</span>{progress.running&&<i/>}</button><button className="icon-button" aria-label={isDark?'切换浅色':'切换深色'} onClick={()=>updatePrefs({theme:isDark?'light':'dark'})}>{isDark?<Sun size={17}/>:<Moon size={17}/>}</button><button className="icon-button" aria-label="设置" onClick={()=>setDrawer('settings')}><Settings2 size={18}/></button></div>
  </header>

  {!ready&&<div className="connection-note"><LoaderCircle size={14}/> 正在连接桌面服务，请从工具箱程序打开。</div>}

  {tool==='home'?<main className="home-page page-in">
    <section className="home-hero"><h1>抖音电商工作台</h1></section>
    <ToolDirectory onOpen={nav} onHover={cardHover}/>
    <section className="home-recent"><div className="home-section-heading"><h2>最近任务</h2>{!!recent.length&&<button className="text-button" title="历史记录仍保留" onClick={()=>records('archive',{keys:history.map(imageKey)})}>清空最近</button>}<button className="text-button" onClick={()=>openDrawer('history')}>查看全部 <ArrowRight size={13}/></button></div>
      {progress.running&&<div className="recent-row live"><LoaderCircle className="spin" size={16}/><div><strong>图片正在处理中</strong><small>{progress.done} / {progress.total} 项</small></div><button onClick={()=>setDrawer('history')}>查看进度</button></div>}
      {!recent.length&&!progress.running?<div className="history-empty"><Clock3 size={18}/><span>暂无最近任务。可在「查看全部」查找历史。</span></div>:recent.map((h,i)=><HistoryRow key={h.id||i} item={h}/>)}
    </section>
   </main>:imageWorkspace?<>
    <div className="workspace-title"><div><span className="eyebrow">{tool==='compressor'?'IMAGE OPTIMIZER':'BATCH WATERMARK'}</span><h1>{currentTool.label}<span>{tool==='compressor'?'图片规格与体积，一次整理':'让每张主图，都带上品牌标记'}</span></h1></div><div className="template-actions"><Button label="加载模板" size="sm" variant="ghost" icon={<Folder size={14}/>} onClick={loadTemplate} isDisabled={!ready}/><Button label="保存模板" size="sm" variant="secondary" icon={<Save size={14}/>} onClick={saveTemplate} isDisabled={!ready}/></div></div>
    <main className="editor-grid page-in"><aside className="assets-panel panel"><div className="panel-head"><h2>素材列表 <span className="count-pill">{items.length}</span></h2><div className="thumbnail-size"><button aria-label="大缩略图" className={thumbSize==='large'?'active':''} onClick={()=>setThumbSize('large')}>大图</button><button aria-label="紧凑缩略图" className={thumbSize==='compact'?'active':''} onClick={()=>setThumbSize('compact')}>紧凑</button></div></div>
      <div className="import-row"><Button label="添加图片" size="sm" variant="secondary" icon={<ImagePlus size={15}/>} onClick={()=>add(false)} isDisabled={!ready||!!actionBusy}/><Button label="文件夹" size="sm" variant="secondary" icon={<FolderOpen size={15}/>} onClick={()=>add(true)} isDisabled={!ready||!!actionBusy}/></div><div className="folder-option"><CheckboxInput label="包含子文件夹" value={subfolders} onChange={setSubfolders} size="sm"/><span>支持直接拖入</span></div>
      <div className="search-input"><input aria-label="搜索图片" placeholder="搜索文件名 / 文件夹 / 备注" value={search} onChange={e=>setSearch(e.target.value)}/></div>
      <div className="list-controls"><button onClick={selectAll} disabled={!items.length}>{checked.size===items.length&&items.length?'取消全选':'全选'}</button><span>已选 {checked.size} 张</span><button onClick={clear} disabled={!items.length||progress.running}>清空</button></div>
      <AssetBrowser items={filtered} activeId={activeId} checked={checked} onToggle={toggle} onOpen={id=>{setActiveId(id);setOriginal(false)}} load={(...args)=>call('thumbnails',...args)} size={thumbSize}/>
      <div className="category-editor"><div><strong>分类备注</strong><small>{active?.name||'先选择图片'}</small></div><input aria-label="图片分类备注" placeholder="例如：黑色 / 正面 / 8805" value={category} onChange={e=>setCategory(e.target.value)} maxLength={80} disabled={!active||categoryBusy}/><div className="category-actions"><button disabled={!active||categoryBusy} onClick={()=>saveCategory(false)}>{categoryBusy?'保存中…':'保存此图'}</button><button disabled={!checked.size||categoryBusy} onClick={()=>saveCategory(true)}>应用到已选 {checked.size} 张</button></div></div>
      <div className="assets-foot"><ShieldCheck size={14}/><span>另存原图 · 按水印名称和备注分类</span></div>
    </aside>
    <section className="preview-panel panel"><div className="panel-head"><h2>效果预览</h2><div className="preview-tools"><span>{items.length?activeIndex+1:0} / {items.length}</span><ChoiceGroup label="预览模式" value={original?'original':'result'} onChange={v=>setOriginal(v==='original')} options={['original','result'].map(v=>[v,v==='original'?'原图':'处理后'])}/></div></div>
      {tool==='compressor'&&!editingWatermark&&<div className="preview-rule"><span>当前预览 · {compressor.watermark_mode==='without'?'无水印':'有水印'}</span><strong>{compressor.output_mode==='compression'?'压缩副本':previewRule?.name||'待选规格'}</strong><small>{compressor.watermark_mode==='both'?'同时输出无水印版本 · ':''}{compressor.output_mode!=='compression'&&compressor.rule_keys.length>1?`导出包含所选 ${compressor.rule_keys.length} 个规格`:''}</small></div>}
      {tool==='compressor'&&editingWatermark&&<div className="preview-rule"><strong>{compressor.watermark_mode==='without'?'水印编辑预览（当前导出无水印）':'水印编辑'}</strong><span>水印按原图内容定位，切回压缩设置可查看补白后的效果</span></div>}
      {multiWatermark&&<div className="preview-rule watermark-preview-note" data-testid="watermark-preview-label"><span>当前预览</span><strong>{watermark.watermark_name||'图片水印'}</strong><small>{watermarkBatch.ids.includes(watermark.watermark_id)?'已勾选导出':'当前预览未勾选导出'} · 导出按已勾选水印及各自参数分别生成</small></div>}
      <div className={'preview-canvas '+(previewBusy&&!editingWatermark?'is-loading':'')}>
       {active&&preview?.url&&!previewError?(editingWatermark&&!original&&!watermark.tiled&&preview.base_url&&preview.mark?.source_url?<WatermarkPreview preview={preview} image={active} config={watermark} disabled={false} onTransform={setWatermark} onDragActive={setDragActive}/>:<img src={preview.url} alt={original?'当前原图':'当前设置的预览效果'}/>):<div className="canvas-empty"><div><Images size={31}/></div><h3>{previewError?'暂时无法预览':active?'正在准备预览':'添加你的商品图片'}</h3><p>{previewError|| (active?'预览会随参数调整自动更新':'在左侧选择图片或文件夹，开始这一批工作')}</p>{!active&&<Button label="添加图片" variant="secondary" icon={<ImagePlus size={15}/>} onClick={()=>add(false)} isDisabled={!ready}/>}</div>}
       {previewBusy&&active&&<span className="loading-label"><LoaderCircle className="spin" size={13}/> 更新预览</span>}
      </div>
      <div className="preview-caption"><span title={active?.path}>{active?.name||'尚未选择图片'}</span><div><button aria-label="上一张" onClick={()=>move(-1)} disabled={!items.length}><ArrowLeft size={15}/></button><button aria-label="下一张" onClick={()=>move(1)} disabled={!items.length}><ArrowRight size={15}/></button></div></div>
      <div className="preview-info"><span>原图 <strong>{active?`${active.width} × ${active.height}`:'—'}</strong></span><span>原体积 <strong>{fmtSize(active && tool==='compressor' ? originalSizeKb(active) : active?.size_kb)}</strong></span><span>{original?'正在查看原图':'预览用于确认构图，实际体积以导出结果为准'}</span></div>
    </section>
    <aside className="settings-panel panel"><div className="panel-head"><h2>{tool==='compressor'?'压缩与水印':'水印设置'}</h2><SlidersHorizontal size={16}/></div>{tool==='compressor'&&<div className="settings-page-tabs"><ChoiceGroup label="设置页面" value={settingsTab} onChange={v=>{setSettingsTab(v);setOriginal(false)}} options={[["compression","压缩设置"],["watermark","水印设置"]]}/></div>}<div className="settings-scroll">
      {tool==='compressor'&&!editingWatermark?<>
       <Section title="水印版本"><ChoiceGroup label="导出水印版本" value={compressor.watermark_mode} onChange={v=>setCompressor(c=>({...c,watermark_mode:v,watermark:{enabled:v!=='without'}}))} options={[["with","有水印"],["without","无水印"],["both","有水印 + 无水印"]]}/><p className="helper">{compressor.watermark_mode==='both'?'每项规格生成有水印和无水印两个版本，分别归档。':compressor.watermark_mode==='without'?'生成无水印版本，水印设置会保留供下次使用。':'使用当前水印设置，完成规格适配后进行最终压缩。'}</p><button className="inline-link" onClick={()=>{setSettingsTab('watermark');setOriginal(false)}}>在此页调整水印 <ArrowRight size={13}/></button></Section>
       <Section title="处理方式"><ChoiceGroup label="处理方式" value={compressor.output_mode} onChange={v=>changeComp('output_mode',v)} options={[["platform","按规格输出"],["compression","仅压缩"]]}/><details><summary>更多输出方式 <ChevronDown size={13}/></summary><button className={'extra-output-option '+(compressor.output_mode==='both'?'active':'')} aria-pressed={compressor.output_mode==='both'} onClick={()=>changeComp('output_mode','both')}>规格版 + 压缩副本</button></details><p className="helper">{compressor.output_mode==='compression'?'每张原图生成压缩副本，可调整副本尺寸。':compressor.output_mode==='both'?'每个规格另附一份保留原比例的压缩副本；与水印版本数量相乘。':'按所选规格调整尺寸，并限制文件体积。'}</p></Section>
       <Section title="文件体积"><ChoiceGroup label="体积控制方式" value={compressor.compression_target} onChange={v=>changeComp('compression_target',v)} options={[["rules","规格默认"],["kb","指定 KB"],["percent","按百分比"]]}/>{compressor.compression_target==='percent'?<div className="space-top"><Slider label="保留原文件体积" value={compressor.target_percent} min={1} max={100} step={1} onChange={v=>changeComp('target_percent',v)} valueDisplay="text" formatValue={v=>`${v}%`} width="100%"/><p className="helper">按每张原图的文件体积换算目标，并遵守该规格的体积上限。</p></div>:compressor.compression_target==='kb'?<NumberField label="目标文件体积上限" min={1} max={102400} value={compressor.target_kb} onChange={v=>changeComp('target_kb',v)} suffix="KB"/>:<p className="helper">采用所选规格的体积上限；仅压缩副本使用 {compressor.target_kb} KB。</p>}<CompressionEstimate largest={largestSelected ? {...largestSelected,size_kb:originalSizeKb(largestSelected)} : null} config={compressor} rules={rules} record={estimateRecord?.key===estimateKey?estimateRecord.data:null} busy={estimateBusy||!!largestSelected&&estimateRecord?.key!==estimateKey&&estimateError?.key!==estimateKey} error={estimateError?.key===estimateKey?estimateError.message:''}/></Section>
       {compressor.output_mode!=='compression'&&<Section title="输出规格" hint="可多选"><div className="rules-list">{rules.length?primaryRules.map(renderRule):<p className="helper">规格列表等待本机服务载入</p>}</div>{otherRules.length>0&&<details><summary>其他平台规格（{otherRules.length}）<ChevronDown size={13}/></summary><div className="rules-list space-top">{otherRules.map(renderRule)}</div></details>}</Section>}
       {compressor.output_mode!=='platform'&&<Section title="压缩副本尺寸"><details><summary>调整尺寸（0 = 原尺寸）<ChevronDown size={13}/></summary><div className="number-pair"><NumberField label="宽" value={compressor.width} onChange={v=>changeComp('width',v)} suffix="px"/><NumberField label="高" value={compressor.height} onChange={v=>changeComp('height',v)} suffix="px"/></div><p className="helper">只影响压缩副本；规格版尺寸在输出规格中修改。</p></details></Section>}
       <Section title="构图适配"><Select label="适配方式" value={compressor.fit_mode} onChange={v=>changeComp('fit_mode',v)} options={[["auto","自动适配"],["contain","完整保留图片"],["safe_crop","保守裁剪"],["center_crop","居中裁剪"]]}/><Select label="留白填充" value={compressor.padding} onChange={v=>changeComp('padding',v)} options={[["auto","自动判断"],["solid","纯色填充"],["sample","边缘取色"],["blur","模糊背景"],["mirror","镜像延伸"]]}/><details><summary>比例与命名 <ChevronDown size={13}/></summary><Select label="统一图片比例" value={String(compressor.unify_ratio)} onChange={v=>changeComp('unify_ratio',Number(v))} options={[["0","按选定规格 / 原比例"],["1","1 : 1"],["0.75","3 : 4"],["0.8","4 : 5"]]}/><Select label="构图锚点" value={compressor.anchor} onChange={v=>changeComp('anchor',v)} options={[["center","居中"],["top","顶部"],["bottom","底部"]]}/><TextInput label="统一货号（可不填）" size="sm" value={compressor.sku} onChange={v=>changeComp('sku',v)} width="100%"/></details></Section>
       <p className="helper">输出按“商品图压缩 / 水印名称 / 有水印或无水印 / 货号 / 规格”归档。</p>
      </>:renderWatermarkSettings(active,preview?.sourceKey===watermarkSourceKey(watermark)?preview.source_aspect:undefined)}
      <div className="parameter-footer"><CircleHelp size={13}/><span>调整只影响下一次导出任务</span></div>
     </div></aside></main>
    <footer className="export-bar"><div className="output-path"><FolderOpen size={19}/><div><strong>输出文件夹</strong><span title={output}>{output||'添加图片后自动设置，也可手动选择'}</span><small className="output-group-hint" title={outputGrouping}>{outputGrouping}</small></div><button onClick={chooseOutput}>更改</button></div><div className="export-summary">{progress.running?<><strong>处理中 {progress.done} / {progress.total}</strong><small>可切换工具，任务会继续</small></>:<><strong>已选 {checked.size} 张 · 预计输出 {outputEstimate} 项</strong>{batchSelectionInvalid?<small className="batch-selection-error">请至少勾选一种可用的导出水印</small>:completed?<button className="text-button" onClick={()=>setShowResults(true)}>上批已保存 {progress.success} 项 · 查看结果 <ArrowUpRight size={13}/></button>:<small className={batchSelectionInvalid?'batch-selection-error':''}>{batchSelectionInvalid?'请至少勾选一种可用的导出水印':tool==='compressor'?'导出后显示实际规格与体积':multiWatermark?`每种水印各一套，共 ${watermarkBatch.ids.length} 套`:'按当前设置生成新文件'}</small>}</>}</div><div className="export-buttons">{progress.running?<Button label="停止任务" variant="secondary" onClick={()=>run('stop_export')}/>:<Button label={actionBusy==='start'?'正在准备':'开始批量处理'} icon={<Download size={16}/>} variant="primary" isDisabled={!ready||!checked.size||!!actionBusy||batchSelectionInvalid} onClick={start}/>}</div>{progress.running&&<div className="job-progress"><span style={{width:`${progress.total?progress.done/progress.total*100:0}%`}}/></div>}</footer>
   </>:null}
  <ToolPages activeId={tool} activeItem={active} items={items} ready={ready && booted} call={call}
    moduleCapabilities={moduleCapabilities}
    grade={grade} onGradeChange={setGrade} onImport={add} importing={actionBusy==='import'} checked={checked}
    output={output} onOutput={chooseOutput}
    onStage={result=>{setItems(result.items);if(result.output)setOutput(result.output)}}
    onTransfer={editorTransfer} watermarkExport={{label:editorMarkLabel,invalid:editorMarkInvalid,progress}}
    watermarkEditor={{config:watermark,onTransform:setWatermark,renderSettings:renderWatermarkSettings,
      batch:multiWatermark?watermarkBatch.ids:null,onSaveTemplate:saveTemplate,onLoadTemplate:loadTemplate}}/>

  {acceptsImageDrops&&dragOver&&<div className="drop-overlay"><div><ImagePlus size={38}/><h2>松开即可添加图片或文件夹</h2><p>{subfolders?'包含子文件夹内的图片':'仅导入所拖文件夹的当前层图片'}</p></div></div>}
  {nameDialog&&<div className="modal-backdrop" onClick={()=>!nameBusy&&setNameDialog(null)}><form className="result-dialog name-dialog" role="dialog" aria-modal="true" aria-label={nameDialog.title} onClick={e=>e.stopPropagation()} onSubmit={e=>{e.preventDefault();submitName()}}><div className="dialog-heading"><h2>{nameDialog.title}</h2><button type="button" className="icon-button" aria-label="关闭命名窗口" disabled={nameBusy} onClick={()=>setNameDialog(null)}><X size={18}/></button></div>{nameDialog.kind==='preset-delete'?<p>删除“{nameDialog.value}”预设？已生成的图片和水印素材会保留。</p>:<label className="name-field"><span>{nameDialog.kind==='watermark'?'水印备注名称':'预设备注名称'}</span><input autoFocus aria-label="名称" value={nameDialog.value} onChange={e=>setNameDialog(s=>({...s,value:e.target.value}))} placeholder={nameDialog.kind==='watermark'?'例如：AIXKOM 白色品牌标':'例如：黑衣右下角 30%'} maxLength={80}/></label>}<p className="helper">{nameDialog.kind==='watermark'?'导出时以水印名称建立文件夹。':'预设保存在本机，重新打开工具箱后仍可选择。'}</p><div className="dialog-actions"><button className="dialog-cancel" type="button" disabled={nameBusy} onClick={()=>setNameDialog(null)}>取消</button><button type="submit" className="dialog-submit" disabled={nameBusy||!nameDialog.value.trim()}>{nameBusy?'保存中':nameDialog.kind==='preset-delete'?'确认删除':'保存'}</button></div></form></div>}
  {editRule&&<div className="modal-backdrop" onClick={()=>setEditRule(null)}><section className="rule-dialog result-dialog" role="dialog" aria-modal="true" aria-label="编辑输出规格" onClick={e=>e.stopPropagation()}><div className="dialog-heading"><div><span className="eyebrow">OUTPUT RULE</span><h2>{editRule.name}</h2></div><button className="icon-button" aria-label="关闭规格编辑" onClick={()=>setEditRule(null)}><X size={18}/></button></div><div className="number-pair"><NumberField label="宽度" value={editRule.width} min={1} suffix="px" onChange={v=>setEditRule(s=>({...s,width:v}))}/><NumberField label="高度" value={editRule.height} min={1} suffix="px" onChange={v=>setEditRule(s=>({...s,height:v}))}/></div><NumberField label="体积上限" value={editRule.max_kb} min={20} max={51200} suffix="KB" onChange={v=>setEditRule(s=>({...s,max_kb:v}))}/><p className="helper">修改保存到工具箱的独立规格配置，供后续任务使用。</p><div className="dialog-actions"><Button label={ruleSaving?'保存中':'保存规格'} size="sm" variant="primary" onClick={applyRule} isDisabled={ruleSaving}/></div></section></div>}
  {showResults&&<div className="modal-backdrop" onClick={()=>setShowResults(false)}><section className="result-dialog" role="dialog" aria-modal="true" aria-label="处理结果" onClick={e=>e.stopPropagation()}><div className="dialog-heading"><div><span className="eyebrow">BATCH RESULTS</span><h2>{progress.cancelled?'已停止处理':'本批处理结果'}</h2></div><button className="icon-button" aria-label="关闭结果" onClick={()=>setShowResults(false)}><X size={18}/></button></div><div className="result-counts"><span>已保存 <strong>{progress.success}</strong></span><span>失败 <strong>{failedCount}</strong></span><span>已处理 <strong>{progress.done} / {progress.total}</strong></span></div><p className="helper">保存成功不等于规格达标；请查看每项的实际结果。</p><Results results={progress.results||[]} failures={progress.failures||[]}/><div className="dialog-actions">{failedCount>0&&<Button label="重试失败项" size="sm" variant="secondary" onClick={retry} isDisabled={progress.running}/>}<Button label="打开输出文件夹" size="sm" variant="primary" onClick={()=>run('open_output')}/></div></section></div>}
  {drawer&&<div className="drawer-backdrop" onClick={()=>setDrawer(null)}><aside className="drawer" role="dialog" aria-label={drawer==='history'?'任务记录':'设置'} aria-modal="true" onClick={e=>e.stopPropagation()}><div className="dialog-heading"><div><span className="eyebrow">{drawer==='history'?'TASK HISTORY':'PREFERENCES'}</span><h2>{drawer==='history'?'任务记录':'工作台设置'}</h2></div><button className="icon-button" aria-label="关闭面板" onClick={()=>setDrawer(null)}><X size={18}/></button></div>{drawer==='settings'?<><Section title="数据管理"><DataSettings/></Section><Section title="界面外观"><ChoiceGroup label="界面主题" value={prefs.theme} onChange={v=>updatePrefs({theme:v})} options={[["light","浅色"],["dark","深色"]]}/><p className="helper">深色首页有轻微光影反馈，预览图片保持原色。</p></Section><Section title="动画与性能"><CheckboxInput label="减少动效" value={!!prefs.reduce_motion} onChange={v=>updatePrefs({reduce_motion:v})}/><p className="helper">关闭页面过渡和装饰动画，操作反馈正常显示。</p></Section><Section title="文件输出"><div className="settings-path">{output||'尚未设置输出位置'}</div><Button label="选择输出文件夹" variant="secondary" size="sm" onClick={chooseOutput}/><p className="helper">导出生成新文件，重名自动编号。水印素材库会保存独立副本，添加后可反复使用。</p></Section>{bridge.tauri&&<Section title="1.11 数据导入"><Button label="从 1.11 导入数据" variant="secondary" size="sm" onClick={()=>window.dispatchEvent(new Event('aixkom-upgrade-import'))}/><p className="helper">查看 1.11 可导入的数据，勾选确认后才会生效。</p></Section>}<div className="about-block"><strong>AIXKOM 电商工具箱</strong>{edition.detail&&<span>{edition.detail}</span>}<span>{tools.map(t=>t.label).join(' · ')}</span></div></>:<><div className="current-job"><h3>当前任务</h3>{progress.running?<><div className="job-top"><LoaderCircle className="spin" size={17}/><span>{progress.done} / {progress.total} 项</span><button onClick={()=>run('stop_export')}>停止</button></div><progress value={progress.done} max={Math.max(1,progress.total)}/><p>已保存 {progress.success} 项，失败 {failedCount} 项。</p></>:completed?<><p>{progress.cancelled?'已停止':'处理结束'} · 已保存 {progress.success} 项</p><button className="inline-link" onClick={()=>{setDrawer(null);setShowResults(true)}}>查看本批结果 <ArrowRight size={13}/></button></>:<p>没有正在执行的任务</p>}</div><ImageHistory history={history} Row={HistoryRow}/></>}</aside></div>}
  <UpgradeImport call={call} ready={bridge.tauri && ready && booted} onApplied={async()=>{const r=await call('bootstrap');setOutput(r.output||'');setRules(r.rules||[]);setWatermarks(r.watermarks||[]);setPresets(r.presets||[]);setPrefs(p=>({...p,...r.preferences}));}}/>
  {center&&!closeRequest&&<TaskCenter close={()=>setCenter(false)} nav={nav} history={()=>openDrawer("history")} progress={progress}/>}
  {closeRequest&&<div className="modal-backdrop"><section className="result-dialog" role="alertdialog" aria-modal="true" aria-labelledby="shutdown-title" aria-describedby="shutdown-details" onKeyDown={e=>{if(e.key==='Escape')answerClose(false)}}>
    <h2 id="shutdown-title">关闭工作台？</h2>
    <p id="shutdown-details">关闭工作台会停止前台任务。选择保留监控，抖音录制和微信遥控会继续运行。</p>
    <div className="dialog-actions"><button className="dialog-cancel" autoFocus onClick={()=>answerClose(false)}>取消</button><button className="dialog-cancel" onClick={()=>answerClose(true)}>全部停止并退出</button><button className="dialog-submit" onClick={()=>answerClose('monitor')}>关闭工作台，保留监控</button></div>
  </section></div>}
  {liveclipDrain&&<div className="modal-backdrop"><section className="result-dialog" role="alertdialog" aria-label="直播工作台正在保存并退出">
    <p>直播工作台正在保存并退出。</p>
    <button onClick={async()=>{if(window.confirm('强制退出会保留未完成记录，供下次启动恢复。现在退出？')){try{await invoke('liveclip_force_exit')}catch(error){notify(String(error),'error')}}}}>强制退出</button>
  </section></div>}
  {toast&&<div role={toast.type==='error'?'alert':'status'}><button type="button" className={'toast '+toast.type} title="点击关闭提示" onClick={dismissToast}>{toast.type==='success'?<Check size={17}/>:<CircleHelp size={17}/>}<span>{toast.text}</span><X size={14} aria-label="关闭提示"/></button></div>}
 </div></Theme>
}

function HistoryRow({item}){const entry=toolById.get(item.tool);const name=entry?.label||item.name||'图片处理';const HistoryIcon=entry?.icon||FileImage;return <div className="recent-row"><span className="recent-icon"><HistoryIcon size={17}/></span><div><strong>{name}</strong><small>{item.created_at||item.started_at||item.time||'本机任务'}</small></div><span className="history-state">{item.cancelled?'已停止':Number(item.failed||item.failures?.length)>0?'部分失败':item.status==='running'?'处理中':'已结束'}<small>{item.success??item.done??0} 项已保存</small></span></div>}
function Results({results,failures}){const saved=results.filter(r=>!r.error&&(r.path||r.output));return <div className="results-scroll">{saved.length>0&&<table><thead><tr><th>输出文件</th><th>水印</th><th>尺寸</th><th>体积</th><th>规格核验</th></tr></thead><tbody>{saved.map((r,i)=><tr key={r.path||r.output||i}><td title={r.path||r.output}>{r.name||basename(r.path||r.output)||`结果 ${i+1}`}{r.source&&<small className="result-source">来源：{basename(r.source)}</small>}{r.warnings?.length>0&&<small className="result-warning">{r.warnings.join('；')}</small>}</td><td className="result-watermark-name">{r.watermark_name|| (r.watermark_variant==='without'?'无水印':r.watermark_variant==='with'?'有水印':'—')}{r.watermark_name&&r.watermark_variant&&<small>{r.watermark_variant==='without'?'无水印版本':'有水印版本'}</small>}</td><td>{r.width&&r.height?`${r.width} × ${r.height}`:r.dimensions||'—'}</td><td>{fmtSize(r.size_kb)}</td><td><span className={'status-label '+(r.compliant===true?'success':r.compliant===false?'warning':'')}>{r.compliant===true?'达标':r.compliant===false?'未达标':'不适用 / 未核验'}</span></td></tr>)}</tbody></table>}{!saved.length&&!failures.length&&<p className="helper">服务未返回逐项结果，请打开输出文件夹核查。</p>}{failures.map((f,i)=><div className="failure-row" key={i}><strong>{basename(f.path||f.source||f.name)||'处理失败'}</strong>{f.watermark_name&&<span className="failure-watermark-name">水印：{f.watermark_name}</span>}<p>{f.error||f.reason||String(f)}</p></div>)}</div>}

class ErrorBoundary extends React.Component{constructor(props){super(props);this.state={error:null}}static getDerivedStateFromError(error){return{error}}render(){if(this.state.error)return <div className="fatal"><h1>界面暂时无法加载</h1><p>{this.state.error.message}</p><button onClick={()=>location.reload()}>重新加载</button></div>;return this.props.children}}
startNotifications();
createRoot(document.getElementById('root')).render(<ErrorBoundary><App/></ErrorBoundary>);
