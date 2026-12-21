
import React, {useEffect, useRef, useState} from 'react';
import {available, capabilityMessage} from './client.js';

export function timeLabel(ms) {
  if (!Number.isFinite(ms)) return '未知';
  const seconds = Math.floor(ms / 1000);
  return [
    Math.floor(seconds / 3600), Math.floor(seconds / 60) % 60, seconds % 60,
  ].map(value => String(value).padStart(2, '0')).join(':') + '.' + String(ms % 1000).padStart(3, '0');
}

export default function MediaTimeline({active = true, client, features, target, duration = 0, position, onPosition}) {
  const video = useRef(null);
  const [media, setMedia] = useState(null);
  const [refresh, setRefresh] = useState(0);
  const [clock, setClock] = useState(0);
  const [input, setInput] = useState('');
  const [inputError, setInputError] = useState('');
  const [playError, setPlayError] = useState('');
  const auditionEnd = useRef(null);
  const recoveredTicket = useRef(null);
  const lastFailedTicket = useRef(null);
  const previousRequest = useRef(null);
  const mediaId = target?.media_id;
  const exportId = target?.export_id;
  const itemNo = target?.item_no;
  const key = mediaId || (exportId && exportId + ':' + itemNo);
  const canPreview = available(features, 'preview_media');
  const seekMs = position?.ms;
  const seekRevision = position?.revision;
  const endMs = position?.endMs;

  useEffect(() => {
    if (!key || !canPreview) return;
    let current = true;
    const reloaded = previousRequest.current?.key === key &&
      previousRequest.current.refresh !== refresh;
    previousRequest.current = {key, refresh};
    if (reloaded) setClock(0);
    setMedia({key, loading: true});
    client.previewMedia(mediaId ? {media_id: mediaId} : {export_id: exportId, item_no: itemNo}).then(
      resource => {
        if (current) setMedia({key, resource, reloaded});
      },
      error => {if (current) setMedia({key, error: error.message});},
    );
    return () => {current = false;};
  }, [client, key, mediaId, exportId, itemNo, canPreview, refresh]);

  useEffect(() => {
    recoveredTicket.current = null;
    lastFailedTicket.current = null;
  }, [key]);
  useEffect(() => {if (!active) video.current?.pause();}, [active]);

  function applySeek(player, ms, end) {
    player.currentTime = Math.min(player.duration, ms / 1000);
    auditionEnd.current = Number.isFinite(end) ? end : null;
    if (auditionEnd.current !== null) {
      setPlayError('');
      player.play().catch(() => setPlayError('请点击播放器继续试听。'));
    }
  }

  // The latest requested seek is also applied when the new source loads metadata.
  useEffect(() => {
    if (Number.isFinite(seekMs)) setClock(seekMs);
    const player = video.current;
    if (player?.readyState && Number.isFinite(seekMs)) applySeek(player, seekMs, endMs);
  }, [key, seekMs, seekRevision, endMs]);

  if (!key) return null;
  const resource = canPreview && media?.key === key ? media.resource : null;
  function previewFailed() {
    if (resource?.url && lastFailedTicket.current === resource.url) return;
    lastFailedTicket.current = resource?.url;
    if (resource && Number.isFinite(resource.expires_at_ms) &&
        resource.expires_at_ms <= Date.now() && recoveredTicket.current !== key) {
      recoveredTicket.current = key;
      setRefresh(value => value + 1);
      return;
    }
    setMedia({key, error: '无法播放该文件，可重取预览。'});
  }
  const positionMs = Number.isFinite(seekMs) ? seekMs : 0;
  function seek(value) {
    const ms = Number(value);
    if (String(value).trim() === '' || !Number.isSafeInteger(ms) || ms < 0 || ms > duration) {
      setInputError('请输入源时轴范围内的整数毫秒。');
      return;
    }
    setInputError('');
    setPlayError('');
    auditionEnd.current = null;
    if (video.current?.readyState) applySeek(video.current, ms);
    setClock(ms);
    onPosition?.(ms);
  }
  return <section className="lc-player" aria-label="媒体时间轴">
    {!canPreview && <p className="lc-muted">{capabilityMessage(features, 'preview_media')}</p>}
    {canPreview && media?.key === key && media.loading && <p role="status">正在准备预览…</p>}
    {canPreview && media?.key === key && media.error && <p role="alert">{media.error}
      <button onClick={() => setRefresh(value => value + 1)}>重取预览</button>
    </p>}
    {resource?.url && <video key={resource.url} ref={video} controls preload="metadata" aria-label="媒体预览"
      onLoadedMetadata={event => applySeek(event.currentTarget, media.reloaded ? 0 : positionMs,
        active && !media.reloaded ? endMs : null)}
      onTimeUpdate={event => {
        const ms = Math.round(event.currentTarget.currentTime * 1000);
        if (auditionEnd.current !== null && ms >= auditionEnd.current) {
          auditionEnd.current = null;
          event.currentTarget.pause();
        }
        setClock(ms);
        onPosition?.(ms);
      }}
      onError={previewFailed}>
      <source src={resource.url} type={resource.mime} onError={previewFailed}/>
    </video>}
    <p>源时点 <output aria-label="源时点">{timeLabel(clock)}</output>{duration > 0 && ' / ' + timeLabel(duration)}</p>
    {duration > 0 && <div className="lc-fields">
      <label>源时间轴 <input aria-label="源时间轴" type="range" min="0" max={duration} step="1"
        value={Math.min(clock, duration)} onChange={event => seek(event.target.value)}/></label>
      <form className="lc-fields" onSubmit={event => {event.preventDefault(); seek(input);}}>
        <label>跳转毫秒 <input type="number" min="0" max={duration} value={input}
          onChange={event => setInput(event.target.value)}/></label>
        <button type="submit">跳转</button>
      </form>
    </div>}
    {inputError && <p role="alert">{inputError}</p>}
    {playError && <p role="status">{playError}</p>}
  </section>;
}
