import {useFeedback, ERROR_MS} from '../../useFeedback.js';

import {useCallback, useEffect, useRef, useState} from 'react';

const initial = () => ({snapshot: null, cursor: null, epoch: 0, version: 0, error: null});
const reasons = new Set(['expired', 'future', 'database_generation_mismatch']);

export function createFollower(client, onChange, {pageSize = 100} = {}) {
  let state = initial();
  let closed = false;
  let pending = false;
  let inFlight;

  function set(update) {
    state = {...state, ...update};
    if (!closed) onChange(state);
  }

  async function rebuild() {
    set({snapshot: null, cursor: null, epoch: state.epoch + 1});
    const snapshot = await client.snapshot();
    if (!closed) set({snapshot, cursor: snapshot.cursor, error: null});
  }

  async function catchUp() {
    if (!state.cursor) await rebuild();
    let rebuilt = false;
    let inconsistent = false;
    let needsRefresh = false;
    while (!closed) {
      const cursor = state.cursor;
      const page = await client.events(cursor, pageSize);
      if (closed) break;
      if (page.status === 'rebuild' && reasons.has(page.reason)) {
        if (rebuilt) throw new Error('直播事件历史正在变化，请重试。');
        rebuilt = true;
        await rebuild();
        continue;
      }
      const events = page.status === 'page' && page.events;
      const next = page.next_cursor;
      const fresh = events && events.filter(event => event.sequence > cursor.sequence);
      const last = fresh?.at?.(-1)?.sequence ?? cursor.sequence;
      if (!events || next?.database_generation !== cursor.database_generation ||
          !Number.isSafeInteger(page.high_watermark) || last > page.high_watermark ||
          last !== next.sequence || fresh.some((event, index) => event.sequence !== cursor.sequence + index + 1) ||
          (!fresh.length && last < page.high_watermark)) {
        if (!inconsistent) {
          inconsistent = true;
          continue;
        }
        if (rebuilt) throw new Error('直播事件顺序不一致，请重试。');
        rebuilt = true;
        await rebuild();
        continue;
      }
      inconsistent = false;
      if (fresh.length) {
        needsRefresh = true;
        set({cursor: next, version: state.version + 1});
      }
      if (last >= page.high_watermark) break;
    }
    if (!closed && (needsRefresh || state.error)) {
      const snapshot = await client.snapshot();
      if (!closed && snapshot.cursor.database_generation !== state.cursor.database_generation) {
        await rebuild();
        pending = true;
      } else if (!closed) {
        set({snapshot, error: null});
      }
    }
  }

  return {
    refresh() {
      if (closed) return Promise.resolve();
      pending = true;
      if (!inFlight) {
        inFlight = Promise.resolve().then(async () => {
          while (!closed && pending) {
            pending = false;
            try {
              await catchUp();
            } catch (error) {
              set({error});
            }
          }
        }).finally(() => {inFlight = undefined;});
      }
      return inFlight;
    },
    close() {closed = true;},
  };
}

export function useFollower(client, active, subscribeWake, canSubscribe) {
  const [state, setState] = useState(initial);
  const follower = useRef(null);

  useEffect(() => {
    const current = createFollower(client, setState);
    follower.current = current;
    const unsubscribe = canSubscribe && subscribeWake?.(() => current.refresh());
    current.refresh();
    return () => {
      if (typeof unsubscribe === 'function') unsubscribe();
      current.close();
      follower.current = null;
    };
  }, [client, subscribeWake, canSubscribe]);

  useEffect(() => {
    if (active) follower.current?.refresh();
    const timer = setInterval(() => follower.current?.refresh(), active ? 2500 : 10000);
    return () => clearInterval(timer);
  }, [active]);

  const refresh = useCallback(() => follower.current?.refresh(), []);
  return {...state, refresh};
}

export function useView(load, {enabled = true, version = 0, epoch = 0} = {}) {
  const [state, setState] = useState(null);
  const [attempt, retry] = useState(0);
  useEffect(() => {
    if (!enabled) return;
    let current = true;
    Promise.resolve().then(load).then(
      data => {if (current) setState({load, epoch, version, attempt, data, error: null});},
      error => {
        if (current) setState(prior => ({
          load, epoch, version, attempt, error,
          data: prior?.load === load && prior.epoch === epoch ? prior.data : undefined,
        }));
      },
    );
    return () => {current = false;};
  }, [load, enabled, version, epoch, attempt]);
  const result = enabled && state?.load === load && state.epoch === epoch ? state : null;
  return {
    data: result?.data, error: result?.error,
    loading: enabled && (!result || result.version !== version || result.attempt !== attempt),
    retry: () => retry(value => value + 1),
  };
}

export function useMedia(client, mediaId, query) {
  const load = useCallback(async () => {
    let after = null;
    // L1 exposes the media index in ID order, with no by-ID lookup.
    for (;;) {
      const rows = await client.media(1000, after);
      const found = rows.find(row => row.media_id === mediaId);
      if (found || rows.length < 1000 || rows.at(-1).media_id >= mediaId) return found ?? null;
      after = rows.at(-1).media_id;
    }
  }, [client, mediaId]);
  return useView(load, {...query, enabled: query.enabled && Boolean(mediaId)});
}

export function useAction(refresh) {
  const [feedback, setStatus, dismiss] = useFeedback(null, undefined, '录制与切片');
  const status = feedback ? {...feedback, dismiss} : {busy:false};
  const outstanding = useRef(false);
  const retryIntent = useRef(new Map());

  async function run(operation, success, {key, revision = 0} = {}) {
    if (outstanding.current) return;
    outstanding.current = true;
    const intent = key === undefined ? null : JSON.stringify([key, revision]);
    const prior = retryIntent.current.get(intent);
    const command = key === undefined ? null : {
      request_id: prior || globalThis.crypto.randomUUID(),
      expected_revision: revision,
    };
    retryIntent.current.delete(intent);
    setStatus({busy: true}, 0);
    try {
      const data = await operation(command);
      setStatus({busy: false, notice: typeof success === 'function' ? success(data) : success});
      refresh?.();
      return data;
    } catch (error) {
      if (command && (!error.code || error.retryable)) {
        retryIntent.current.set(intent, command.request_id);
      }
      setStatus({busy: false, error}, error.retryAtMs != null || ['revision_conflict','request_conflict'].includes(error.code) ? 0 : ERROR_MS);
      if (error.code === 'revision_conflict' || error.code === 'request_conflict') refresh?.();
    } finally {
      outstanding.current = false;
    }
  }

  return {status, run};
}
