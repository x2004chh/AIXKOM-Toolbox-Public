import React, {useEffect, useRef, useState, useSyncExternalStore} from 'react';
import {Bell, CheckCheck, Check, CircleAlert, Trash2, X, Inbox, Info} from 'lucide-react';
import {subscribeNotices, noticeSnapshot, readNotices, clearNotices, LIMIT} from './notificationStore.js';
import './notificationCenter.css';

const clock = new Intl.DateTimeFormat('zh-CN',{month:'2-digit',day:'2-digit',hour:'2-digit',minute:'2-digit',hourCycle:'h23'});
export default function NotificationCenter({closing}) {
  const dialog = useRef(null);
  const {items,volatile} = useSyncExternalStore(subscribeNotices,noticeSnapshot);
  const [filter,setFilter] = useState('all');
  const [confirm,setConfirm] = useState(null);
  const unread = items.filter(item=>!item.read).length;
  const errors = items.filter(item=>item.error).length;
  const shown = items.filter(row=>filter==='all' || (filter==='unread' ? !row.read : row.error));
  const [open,setOpen] = useState(false);
  useEffect(()=>{if(closing) dialog.current?.close();},[closing]);
  function show(){
    setFilter('all');
    setOpen(true);
    dialog.current.showModal();
  }
  return <>
    <button type="button" className="icon-button nc-trigger" title="通知中心" aria-haspopup="dialog"
      aria-label={'通知中心，'+unread+' 条未读'} onClick={show}>
      <Bell size={18}/>{unread>0 && <b>{unread>99?'99+':unread}</b>}
    </button>
    <dialog ref={dialog} className="nc-panel" aria-labelledby="nc-title"
      onCancel={e=>{if(confirm){e.preventDefault();setConfirm(null);}}}
      onClose={()=>{setOpen(false);setConfirm(null);}}
      onClick={e=>{if(e.target===dialog.current && e.clientX<dialog.current.getBoundingClientRect().left)dialog.current.close();}}>
      <header>
        <h2 id="nc-title">通知中心</h2>
        <button type="button" className="icon-button" aria-label="关闭通知中心" onClick={()=>dialog.current.close()}><X size={19}/></button>
      </header>
      {open && <>
        <div className="nc-tools">
          <button type="button" disabled={!unread || !!confirm} onClick={()=>readNotices()}><CheckCheck size={16}/>全部已读</button>
          <button type="button" disabled={!items.length || !!confirm} onClick={()=>setConfirm(new Set(items.map(row=>row.id)))}><Trash2 size={15}/>清空记录</button>
        </div>
        {volatile && <p role="alert">本机存储不可用，通知的更改可能无法保留到下次启动。</p>}
        {confirm ? <section className="nc-confirm" role="alertdialog" aria-label="清空通知记录">
          <strong>清空全部 {confirm.size} 条通知？</strong>
          <p>包括未读通知。清空后无法恢复，任务、发布记录和原文件都会保留。</p>
          <button type="button" autoFocus onClick={()=>setConfirm(null)}>取消</button>
          <button type="button" onClick={()=>{clearNotices(confirm);setConfirm(null);setFilter('all');}}>确认清空</button>
        </section> : <>
          <nav aria-label="筛选通知">
            {[['all','全部',items.length],['unread','未读',unread],['errors','异常',errors]].map(([id,label,count])=>
              <button key={id} type="button" aria-pressed={filter===id} onClick={()=>setFilter(id)}>{label} <span>{count}</span></button>)}
          </nav>
          <div className="nc-feed" key={filter}>
            {!shown.length && <div className="nc-empty"><Inbox size={32} strokeWidth={1.4}/>
              {filter==='all'?'暂无通知':filter==='unread'?'没有未读通知':'暂无异常通知'}</div>}
            {shown.map(row=><article key={row.id} data-read={row.read} data-error={row.error}>
              <div>{row.error?<CircleAlert aria-label="异常" size={16}/>:<Info size={16}/>}
                <strong>{row.source}</strong>
                {row.count>1 && <span>× {row.count}</span>}
                <time title={new Date(row.at).toLocaleString('zh-CN')} dateTime={new Date(row.at).toISOString()}>{clock.format(row.at)}</time>
              </div>
              <p>{row.text}</p>
              <div className="nc-row-tools">
                {!row.read && <button type="button" onClick={()=>readNotices(row.id)}><Check size={14}/>标为已读</button>}
                <button type="button" onClick={()=>clearNotices(new Set([row.id]))}>移除</button>
              </div>
            </article>)}
          </div>
        </>}
        <footer>仅在本机保留最近 {LIMIT} 条通知</footer>
      </>}
    </dialog>
  </>;
}
