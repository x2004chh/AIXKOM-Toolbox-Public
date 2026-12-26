import Feedback from '../../Feedback.jsx';

import React, {lazy, Suspense, useEffect, useMemo, useState} from 'react';
import {available, capabilityMessage, createLiveclipClient, subscribeWake as subscribeHostWake} from './client.js';
import {useAction, useFollower, useView} from './session.js';
import {Radio, Clapperboard, Captions, ListChecks, SlidersHorizontal, Settings2} from 'lucide-react';
import './liveclip.css';

const pages = [
  {id: 'monitor', Icon: Radio, name: '监控与录制', Component: lazy(() => import('./MonitorPage.jsx'))},
  {id: 'library', Icon: Clapperboard, name: '录像与项目', Component: lazy(() => import('./LibraryPage.jsx'))},
  {id: 'transcript', Icon: Captions, name: '转写与字幕', Component: lazy(() => import('./TranscriptPage.jsx'))},
  {id: 'review', Icon: SlidersHorizontal, name: '规则与审片', Component: lazy(() => import('./ReviewPage.jsx'))},
  {id: 'exports', Icon: ListChecks, name: '导出与任务', Component: lazy(() => import('./ExportsPage.jsx'))},
  {id: 'settings', Icon: Settings2, name: '设置', Component: lazy(() => import('./SettingsPage.jsx'))},
];
const storageKey = 'aixkom.liveclip.workspace.v1';
const defaultPage = pages[0].id;

function readBookmark() {
  try {
    const saved = JSON.parse(sessionStorage.getItem(storageKey));
    if (pages.some(page => page.id === saved?.page)) return saved;
  } catch {
    // A blocked or malformed session bookmark can be ignored.
  }
  return {page: defaultPage, selection: {}, generation: null};
}

export function Restricted({features, name, children}) {
  if (available(features, name)) return children;
  return <p className="lc-muted" role="status">{capabilityMessage(features, name)}</p>;
}

export function ViewStatus({view, empty}) {
  return <>
    {view.loading && <p role="status">{view.data === undefined ? '正在加载…' : '正在刷新…'}</p>}
    {view.error && <p role="alert">{view.error.message} <button onClick={view.retry}>重试读取</button></p>}
    {!view.loading && !view.error && empty && <p className="lc-muted">{empty}</p>}
  </>;
}

export function ActionStatus({status}) {
  if (status.error) return <p role="alert">
    {status.error.code === 'revision_conflict' ? '数据已更新，请核对最新版本后重新提交。 ' : ''}
    <Feedback dismiss={status.dismiss}>{status.error.message}
      {Number.isFinite(status.error.retryAtMs) &&
        <> 下次可重试时间 <time>{new Date(status.error.retryAtMs).toLocaleString()}</time></>}
    </Feedback>
  </p>;
  if (status.busy || status.notice) return <p role="status">{status.busy ? '正在提交…' : <Feedback dismiss={status.dismiss}>{status.notice}</Feedback>}</p>;
  return null;
}

export function usePage({client, query, refresh}, load, enabled) {
  const view = useView(load, {...query, enabled: query.enabled && enabled !== false});
  const action = useAction(() => {
    view.retry();
    refresh();
  });
  return {client, view, ...action};
}

export default function Workspace({active, call, features, subscribeWake = subscribeHostWake}) {
  const client = useMemo(() => createLiveclipClient({call}), [call]);
  const state = useFollower(client, active, subscribeWake, available(features, 'subscribe_wake'));
  const [bookmark, setBookmark] = useState(readBookmark);
  const generation = state.snapshot?.cursor.database_generation;
  const selection = bookmark.generation === generation ? (bookmark.selection || {}) : {};
  const [visits, setVisits] = useState([]);

  useEffect(() => {
    if (!generation) return;
    setBookmark(current => current.generation === generation ? current :
      {...current, selection: {}, generation});
  }, [generation]);

  useEffect(() => {
    if (generation && bookmark.generation === generation) {
      try {sessionStorage.setItem(storageKey, JSON.stringify(bookmark));} catch {
        // The current workspace remains usable when session storage is blocked.
      }
    }
  }, [bookmark, generation]);

  useEffect(() => {
    setVisits(current => current.includes(bookmark.page) ? current : [...current, bookmark.page]);
  }, [bookmark.page]);

  function navigate(page, patch = {}) {
    setBookmark(current => ({
      page, generation, selection: {...(current.generation === generation ? current.selection : {}), ...patch},
    }));
  }

  function updateSelection(patch) {
    setBookmark(current => !generation || current.generation !== generation ? current :
      {...current, selection: {...current.selection, ...patch}});
  }

  const summary = state.snapshot?.summary;
  const recordingCount = state.snapshot?.recordings.filter(item => item.state === 'recording').length || 0;
  const taskCount = (summary?.active || 0) + (summary?.queued || 0);
  return <main className="lc-workspace">
    <h1 className="lc-sr">直播录制与切片</h1>
    <nav className="lc-tabs" aria-label="直播工作台">
      {pages.map(({id, name, Icon}) => {
        const count = id === 'monitor' ? recordingCount : id === 'exports' ? taskCount : 0;
        const title = id === 'exports' && summary ? '运行 ' + summary.active + ' · 排队 ' + summary.queued :
          id === 'monitor' && count ? '在录 ' + count : name;
        return <button key={id} aria-current={bookmark.page === id ? 'page' : undefined}
          data-page={id} title={title} aria-label={name} onClick={() => navigate(id)}>
          <Icon size={20} strokeWidth={1.8} aria-hidden="true"/><span>{name}</span>
          {count > 0 && <b aria-hidden="true">{count}</b>}
        </button>;
      })}
    </nav>
    <div className="lc-content">
      <ViewStatus view={{loading: !state.snapshot && !state.error, error: state.error, retry: state.refresh}}/>
      {state.snapshot && pages.filter(({id}) => visits.includes(id) || id === bookmark.page)
        .map(({id, name, Component}) => <div className="lc-page" key={id + ':' + state.epoch} hidden={id !== bookmark.page}>
          <Suspense fallback={<p role="status">正在载入{name}…</p>}>
            <Component client={client} query={{enabled: active && id === bookmark.page, version: state.version, epoch: state.epoch}}
              snapshot={state.snapshot} features={features} refresh={state.refresh} selection={selection}
              navigate={navigate} setSelection={updateSelection}/>
          </Suspense>
        </div>)}
    </div>
  </main>;
}
