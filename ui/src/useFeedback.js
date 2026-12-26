import {recordNotice} from './notificationStore.js';
import {useCallback, useEffect, useState} from 'react';

export const NOTICE_MS = 4000;
export const ERROR_MS = 8000;

// State belongs to the action which produced the feedback, not a render or a
// polling snapshot. Equal text from a second action still gets a fresh timer.
export function useFeedback(empty = '', duration = NOTICE_MS, source = '工具箱') {
  const [event, setEvent] = useState(null);
  const show = useCallback((value, ms = duration) => {
    if (value !== empty) recordNotice(value?.source || source, value, ms === ERROR_MS);
    setEvent(value === empty ? null : {value, ms});
  }, [empty, duration, source]);
  const dismiss = useCallback(() => setEvent(null), []);
  useEffect(() => {
    if (!event?.ms) return;
    const timer = setTimeout(() => setEvent(current => current === event ? null : current), event.ms);
    return () => clearTimeout(timer);
  }, [event]);
  return [event ? event.value : empty, show, dismiss];
}
