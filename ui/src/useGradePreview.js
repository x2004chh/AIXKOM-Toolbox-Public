import {useEffect, useRef, useState} from 'react';

const empty = Object.freeze({});
const MAX_CACHED_PIXELS = 12_000_000;
const MAX_CACHED_PHOTOS = 8;

async function decodeFrame(url) {
  // The local server may evict old responses. Own the decoded frame until both
  // its on-screen and recently-viewed references are gone.
  const owned = !url.startsWith('data:');
  if (owned) {
    const response = await fetch(url);
    if (!response.ok) throw Error('无法载入调色预览。');
    url = URL.createObjectURL(await response.blob());
  }
  try {
    const image = new Image();
    image.src = url;
    await image.decode();
    return {url, image, width:image.naturalWidth, height:image.naturalHeight, owned};
  } catch (error) {
    if (owned) URL.revokeObjectURL(url);
    throw error;
  }
}

function dispose(frame) {
  if (frame?.owned) {
    URL.revokeObjectURL(frame.url);
    frame.owned = false;
  }
}

function remember(cache, frame, visible) {
  const previous = cache.get(frame.key);
  cache.delete(frame.key);
  if (previous !== visible) dispose(previous);
  cache.set(frame.key, frame);
  let pixels = 0;
  for (const saved of cache.values()) pixels += saved.width * saved.height;
  while (cache.size > MAX_CACHED_PHOTOS || pixels > MAX_CACHED_PIXELS) {
    const oldest = cache.values().next().value;
    cache.delete(oldest.key);
    pixels -= oldest.width * oldest.height;
    if (oldest !== visible) dispose(oldest);
  }
}

// Move the currently decoded native preview immediately for common global controls.
// This is a short-lived display estimate. Masks, curves and individual color bands
// always use the native renderer, as does the settled view and export.
export function interactiveFilter(rendered, desired) {
  if (!rendered || rendered === desired) return undefined;
  const keys = new Set([...Object.keys(rendered), ...Object.keys(desired)]);
  const filters = [];
  for (const key of keys) {
    if (rendered[key] === desired[key]) continue;
    const from = rendered[key] ?? 0, to = desired[key] ?? 0;
    if (key === 'light.exposure') {
      filters.push('brightness(' + (2 ** ((to - from) / 2.2)) + ')');
    } else if (key === 'color.saturation' || key === 'light.contrast') {
      if (from <= -99) return undefined;
      const name = key === 'color.saturation' ? 'saturate' : 'contrast';
      filters.push(name + '(' + Math.max(0, (100 + to) / (100 + from)) + ')');
    } else return undefined;
  }
  return filters.length ? filters.join(' ') : undefined;
}

export default function useGradePreview({active, ready, call, id, settings, original, dragging, edge, retry}) {
  const latest = useRef(null);
  const bridge = useRef(call);
  bridge.current = call;
  const channels = useRef({draft:{busy:false}, final:{busy:false}});
  const cache = useRef(new Map());
  const visible = useRef(null);
  const edgeLimit = useRef(640);
  const [frame, setFrame] = useState(null);
  const [failure, setFailure] = useState(null);
  const key = String(id) + (original ? '/original' : '/graded');
  const desired = original ? empty : settings;

  useEffect(() => () => {
    latest.current = null;
    for (const entry of cache.current.values()) dispose(entry);
    cache.current.clear();
    dispose(visible.current);
    visible.current = null;
  }, []);

  useEffect(() => {
    if (!active || !ready || !id) return;
    const intent = {key, id, settings:desired, edge, dragging};
    latest.current = intent;
    const timers = [];
    const cached = cache.current.get(key);

    function display(next) {
      const old = visible.current;
      visible.current = next;
      setFrame(next);
      if (old && old !== next && cache.current.get(old.key) !== old) dispose(old);
    }

    async function enqueue(highQuality) {
      const lane = channels.current[highQuality ? 'final' : 'draft'];
      lane.next = intent;
      if (lane.busy) return;
      lane.busy = true;
      try {
        while (lane.next) {
          const job = lane.next;
          lane.next = null;
          if (job !== latest.current) continue;
          const side = highQuality ? job.edge : Math.min(job.edge, edgeLimit.current);
          const started = performance.now();
          let decoded;
          try {
            const response = await bridge.current('grade_preview', job.id, job.settings, side, highQuality);
            const canShow = () => {
              const current = latest.current;
              return current && !current.finished &&
                (current === job || (!highQuality && job.dragging && current.dragging && current.key === job.key));
            };
            if (!canShow()) continue; // Skip decoding an obsolete multi-megabyte PNG.
            if (!response?.url) throw Error(response?.error || '未取得调色画面。');
            decoded = await decodeFrame(response.url);
            if (!canShow()) { dispose(decoded); continue; }
            Object.assign(decoded, {key:job.key, settings:job.settings, edge:side, highQuality});
            if (highQuality) {
              job.finished = true;
              remember(cache.current, decoded, visible.current);
            } else if (job.dragging) {
              const cost = performance.now() - started;
              if (cost > 60) edgeLimit.current = Math.max(320, side - 96);
              else if (cost < 22) edgeLimit.current = Math.min(768, edgeLimit.current + 32);
            }
            display(decoded);
            setFailure(null);
          } catch (error) {
            if (error.code === 'cancelled') continue; // Rust 后端会主动取消过期预览，忽略即可。
            if (latest.current === job && !job.finished) setFailure({key:job.key, message:error.message || '无法显示调色预览。'});
          }
        }
      } finally { lane.busy = false; }
    }

    if (cached && cached.settings === desired && cached.edge === edge) {
      cache.current.delete(key);
      cache.current.set(key, cached);
      display(cached);
      intent.finished = true;
      setFailure(null);
    } else {
      if (cached && visible.current?.key !== key) display(cached);
      setFailure(null);
      void enqueue(false);
      if (!dragging) timers.push(setTimeout(() => {
        if (latest.current === intent) void enqueue(true);
      }, 230));
    }
    return () => {
      latest.current = null;
      for (const lane of Object.values(channels.current)) if (lane.next === intent) lane.next = null;
      for (const timer of timers) clearTimeout(timer);
    };
  }, [active, ready, id, key, desired, dragging, edge, retry]);

  const current = frame?.key === key ? frame : cache.current.get(key);
  const quality = current?.highQuality && current.settings===desired && current.edge===edge ? 'final' : 'draft';
  return {frame:current, quality, filter:interactiveFilter(current?.settings, desired),
    error:failure?.key === key ? failure.message : ''};
}
