
import React, {useEffect, useLayoutEffect, useMemo, useRef, useState} from 'react';
import {timeLabel} from './MediaTimeline.jsx';

const rowHeight = 40;
const overscan = 5;

function segmentAt(segments, maxEnd, ms) {
  let left = 0;
  let right = segments.length;
  while (left < right) {
    const mid = (left + right) >>> 1;
    if (segments[mid].time.start_ms <= ms) left = mid + 1;
    else right = mid;
  }
  // Most tracks are nonoverlapping. Honor the latest-starting active cue when cues overlap.
  for (let index = left - 1; index >= 0 && maxEnd[index] > ms; index--) {
    if (ms < segments[index].time.end_ms) return segments[index].segment_id;
  }
  return null;
}

export default function TranscriptList({segments, clock, target, onSeek, onEdit}) {
  const [search, setSearch] = useState('');
  const [viewport, setViewport] = useState({top: 0, height: 560});
  const ref = useRef(null);
  const frame = useRef(null);
  const index = useMemo(() => segments.map(segment => ({
    segment, text: segment.text.toLocaleLowerCase(),
  })), [segments]);
  const query = search.trim().toLocaleLowerCase();
  const matches = useMemo(() => index.filter(item => item.text.includes(query)).map(item => item.segment), [index, query]);
  const positions = useMemo(() => new Map(matches.map((row, i) => [row.segment_id, i])), [matches]);
  const maxEnd = useMemo(() => {
    let furthest = 0;
    return segments.map(segment => {
      furthest = Math.max(furthest, segment.time.end_ms);
      return furthest;
    });
  }, [segments]);
  const current = segmentAt(segments, maxEnd, clock);

  useLayoutEffect(() => {
    const node = ref.current;
    const observer = new ResizeObserver(entries => {
      const height = entries[0].contentRect.height;
      if (height) setViewport(value => ({...value, height}));
    });
    observer.observe(node);
    return () => observer.disconnect();
  }, []);

  function updateScroll() {
    if (frame.current != null) return;
    frame.current = requestAnimationFrame(() => {
      frame.current = null;
      if (ref.current) setViewport({top: ref.current.scrollTop, height: ref.current.clientHeight});
    });
  }

  useEffect(() => () => {
    if (frame.current != null) cancelAnimationFrame(frame.current);
  }, []);

  useLayoutEffect(() => {
    const node = ref.current;
    const offset = positions.get(target?.segmentId);
    node.scrollTop = offset === undefined ? 0 : offset * rowHeight;
    setViewport(current => ({...current, top: node.scrollTop}));
  }, [positions, target]);

  const start = Math.max(0, Math.min(matches.length, Math.floor(viewport.top / rowHeight)) - overscan);
  const end = Math.min(matches.length, start + Math.ceil(viewport.height / rowHeight) + 2 * overscan + 1);
  const first = matches[0];
  return <>
    <div className="lc-fields">
      <label>检索字幕 <input type="search" value={search} onChange={event => setSearch(event.target.value)}/></label>
      <span>{matches.length} 段</span>
      {query && <button disabled={!first} onClick={() => onSeek(first)}>跳到首个匹配</button>}
    </div>
    {!matches.length && <p className="lc-muted">没有匹配的字幕。</p>}
    <div ref={ref} onScroll={updateScroll} className="lc-transcript" role="region" aria-label="字幕列表" tabIndex={0}>
      <div style={{height: matches.length * rowHeight, position: 'relative'}}>
        {matches.slice(start, end).map((segment, offset) => <div className="lc-caption-row" key={segment.segment_id}
          aria-current={String(segment.segment_id === current)}
          style={{position: 'absolute', insetInline: 0, top: (start + offset) * rowHeight, height: rowHeight}}>
          <button onClick={() => onSeek(segment)} aria-label={'跳转 ' + timeLabel(segment.time.start_ms)}>
            {timeLabel(segment.time.start_ms)}
          </button>
          <span title={segment.text}>{segment.text}</span>
          <button onClick={() => onEdit(segment)} aria-label={'查看或编辑 ' + timeLabel(segment.time.start_ms)}>全文</button>
        </div>)}
      </div>
    </div>
  </>;
}
