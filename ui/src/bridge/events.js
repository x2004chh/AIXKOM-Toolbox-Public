export const TASK_EVENT = 'bridge-task';
export const SHUTDOWN_EVENT = 'bridge-shutdown';

function streamError(message) {
  return Object.assign(new Error(message), {code: 'event_stream_gap'});
}

// Call apply synchronously. A cursor advances only after its event is applied.
export function subscribeTaskEvents({listen, command, initialCursor = 0, apply, onError}) {
  let cursor = initialCursor;
  let closed = false;
  let reading = true;
  let unlisten;
  const pending = new Map();

  function close() {
    closed = true;
    pending.clear();
    unlisten?.();
    unlisten = undefined;
  }

  function stop(error) {
    close();
    onError(error, cursor);
  }

  function drain() {
    while (!closed && pending.has(cursor + 1)) {
      const next = pending.get(cursor + 1);
      apply(next);
      cursor = next.sequence;
      pending.delete(cursor);
    }
  }

  function receive({payload}) {
    if (closed) return;
    try {
      const sequence = payload?.sequence;
      if (!Number.isSafeInteger(sequence) || sequence < 1) {
        throw streamError('任务事件序号无效。');
      }
      if (sequence <= cursor) return;
      pending.set(sequence, payload);
      if (!reading) {
        drain();
        if (pending.size) void catchUp();
      }
    } catch (error) {
      stop(error);
    }
  }

  async function catchUp() {
    reading = true;
    try {
      const snapshot = await command('bridge_snapshot', {cursor});
      if (closed) return;
      const end = snapshot?.cursor;
      const events = snapshot?.events;
      if (!Number.isSafeInteger(end) || end < cursor || !Array.isArray(events) ||
          events.length !== end - cursor ||
          events.some((event, index) => event?.sequence !== cursor + index + 1)) {
        throw streamError('任务事件快照不完整，需要重新同步。');
      }
      for (const event of events) pending.set(event.sequence, event);
      drain();
      if (pending.size) throw streamError('任务事件缺少中间记录，需要重新同步。');
    } catch (error) {
      if (!closed) stop(error);
    } finally {
      reading = false;
    }
  }

  async function start() {
    try {
      if (!Number.isSafeInteger(cursor) || cursor < 0) {
        throw streamError('任务事件游标无效。');
      }
      unlisten = await listen(TASK_EVENT, receive);
      if (closed) {
        close();
        return;
      }
      await catchUp();
    } catch (error) {
      if (!closed) stop(error);
    }
  }

  return {close, getCursor: () => cursor, ready: start()};
}

export function subscribeShutdown({listen, command, confirm, onStatus, onError}) {
  let active = true;
  let unlisten;
  let lastConfirmation = 0;
  const ready = listen(SHUTDOWN_EVENT, async ({payload}) => {
    if (!active) return;
    if (payload.state !== 'confirm_required') {
      onStatus(payload);
      return;
    }
    const confirmationId = payload.confirmation_id;
    if (confirmationId <= lastConfirmation) return;
    lastConfirmation = confirmationId;
    try {
      const accepted = await confirm(payload);
      if (!active) return;
      const status = await command('shutdown_confirm', {confirmationId, accepted: !!accepted, keepMonitor: accepted==='monitor'});
      if (active) onStatus(status);
    } catch (error) {
      if (active) onError(error);
    }
  }).then(dispose => {
    if (active) unlisten = dispose;
    else dispose();
  }).catch(error => {if (active) onError(error);});
  return {ready, close() {active = false; unlisten?.();}};
}
