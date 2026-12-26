import React, { useEffect, useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { X } from 'lucide-react';

const call = (request) => invoke('douyin_publish', { request });
const revoke = (url) => url && call({action:'closeplayer',url}).catch(()=>{});

// Only prime a few visible clips, one at a time. Never retain a streaming URL here.
export function useWarmPreviews(v, active) {
  const ids = !active ? [] : v.modal === 'edit' ? [v.focus] :
    v.page === 0 && !v.modal && !v.busy ? v.rows.filter(r=>r.visible && (!v.filter || r.state===v.filter)).slice(0,3).map(r=>r.id) : [];
  const key = ids.join(',');
  useEffect(() => {
    if (!key) return;
    let stopped = false;
    const handle = setTimeout(async () => {
      for (const id of key.split(',')) {
        if (stopped) return;
        await call({action:'warmplayer',id:Number(id)}).catch(()=>{});
      }
    }, 450);
    return () => { stopped = true; clearTimeout(handle); };
  }, [key]);
}

export function Player({ r, close }) {
  const dialog = useRef(null), media = useRef(null);
  const [retry, setRetry] = useState(0);
  const [error, setError] = useState('');
  const [hint, setHint] = useState('正在准备预览…');
  useEffect(() => {
    const node = dialog.current;
    node.showModal();
    return () => node.close();
  }, []);
  useEffect(() => {
    const video = media.current;
    let disposed = false, url, opened = 0, position = 0, paused = false;
    function release() {
      video.onerror = video.ontimeupdate = video.onloadedmetadata = null;
      video.pause();
      video.removeAttribute('src');
      video.load();
      revoke(url);
      url = undefined;
    }
    async function open(fallback) {
      setError('');
      setHint(fallback ? '正在转换预览格式…' : '正在准备预览…');
      try {
        const item = await call({action:'player',id:r.id,fallback});
        if (disposed) return revoke(item.url);
        url = item.url;
        opened = performance.now();
        video.ontimeupdate = () => {
          if (!video.error) { position = video.currentTime; paused = video.paused; }
        };
        video.onloadedmetadata = () => {
          if (position > 0 && position < video.duration) video.currentTime = position;
        };
        setHint(item.proxy ? '流畅预览 · 发布使用原片' : '原片预览');
        video.onerror = () => {
          release();
          if (performance.now() - opened > 285000) open(fallback);
          else if (!fallback && !item.proxy) open(true);
          else setError('视频读取失败，请确认原片可用后重试。');
        };
        video.src = url;
        if (!paused) video.play().catch(() => {}); // Native controls remain available if autoplay is disabled.
      } catch (e) {
        if (!disposed) setError(String(e));
      }
    }
    open(false);
    return () => { disposed = true; release(); };
  }, [r.id, retry]);
  return (
    <dialog ref={dialog} className="clipPlayer" aria-label="视频预览"
      onCancel={e=>{e.preventDefault();close()}} onKeyDown={e=>e.stopPropagation()}
      onClick={e=>{e.stopPropagation();if(e.target===dialog.current) close()}}>
      <div className="flex">
        <div className="grow clip"><strong>{r.name}</strong><small>{error?'预览不可用':hint}</small></div>
        <button type="button" data-close-player="" aria-label="关闭预览" onClick={close}><X size={20}/></button>
      </div>
      {error && <div className="flex" role="alert">{error}<button type="button" onClick={()=>setRetry(n=>n+1)}>重试</button></div>}
      <video ref={media} hidden={!!error} controls playsInline preload="auto" crossOrigin="anonymous"
        poster={r.thumb ? 'data:image/jpeg;base64,'+r.thumb : undefined}/>
    </dialog>
  );
}
