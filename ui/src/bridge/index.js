import {useEffect, useRef} from 'react';
import {invoke, isTauri} from '@tauri-apps/api/core';
import {listen} from '@tauri-apps/api/event';
import {createBridge, NOT_MIGRATED} from './runtime.js';
import {subscribeShutdown, subscribeTaskEvents} from './events.js';

export const bridge = createBridge({host: window, isTauri, invoke});
export const {call} = bridge;
export {NOT_MIGRATED};

export function listenForShutdown(handlers) {
  return subscribeShutdown({listen, command: bridge.command, ...handlers});
}

// Reopening a subscription resumes at the last applied event. Change streamKey
// and provide a new initialCursor after rebuilding state from an authoritative baseline.
export function useTaskEvents({enabled = true, streamKey, initialCursor = 0, onEvent, onError}) {
  const callbacks = useRef({onEvent, onError});
  const resume = useRef({streamKey, cursor: initialCursor});
  useEffect(() => {callbacks.current = {onEvent, onError};}, [onEvent, onError]);
  useEffect(() => {
    if (!bridge.tauri || !enabled) return;
    if (resume.current.streamKey !== streamKey) resume.current = {streamKey, cursor: initialCursor};
    const subscription = subscribeTaskEvents({
      listen, command: bridge.command, initialCursor: resume.current.cursor,
      apply(event) {
        callbacks.current.onEvent(event);
        resume.current.cursor = event.sequence;
      },
      onError(error, cursor) {callbacks.current.onError(error, cursor);},
    });
    return subscription.close;
  }, [enabled, streamKey, initialCursor]);
}
