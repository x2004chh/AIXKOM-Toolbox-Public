// One store per toolbox WebView profile. Never retain raw action payloads.
let sequence = 0;
const KEY = 'aixkom.notification-center.v1';
export const LIMIT = 300;
const listeners = new Set();
let state = {items:[], volatile:false};
let initialized = false;

function safeText(value) {
  if (typeof value !== 'string') return '';
  const text = value.trim().replace(/\s+/g,' ');
  if (/(?:cookie|authorization|bearer|(?:api|access|secret)[_-]?key|password|sessionid|(?:access|refresh)?[_-]?token|签名|密码|验证码|令牌|密钥)["']?\s*[:：=\s]|(?:^|\s)sk-[\w-]{8,}/i.test(text))
    return '内容涉及登录或授权信息，详情已隐藏。';
  return text.replace(/(?:https?|rtmps?|file|blob|data):[^\s，。；]+/gi,'[链接]')
    .replace(/(?:[a-z]:[\\/]|\\\\)[^，。；\n]+/gi,'[本地路径]')
    .replace(/[\w.+-]+@[\w.-]+\.\w+/g,'[邮箱]')
    .replace(/(?<!\d)1[3-9]\d{9}(?!\d)/g,'[手机号]').slice(0,600);
}

export function startNotifications() {
  if (initialized) return;
  initialized = true;
  try {
    const saved = JSON.parse(localStorage.getItem(KEY) || '[]');
    if (!Array.isArray(saved)) throw new Error();
    const items = saved.filter(row => row && typeof row.id === 'string' &&
      typeof row.source === 'string' && typeof row.text === 'string' &&
      Number.isFinite(row.at) && Math.abs(row.at)<8.64e15).slice(0,LIMIT)
      .map(row => ({id:row.id, at:row.at, text:safeText(row.text), source:row.source.slice(0,24),
        read:row.read === true, error:row.error === true, count:Number.isSafeInteger(row.count) && row.count>0 ? row.count : 1}));
    state = {items, volatile:false};
  } catch {state = {items:[], volatile:true};}
}

export function subscribeNotices(listener) {
  listeners.add(listener);
  return () => listeners.delete(listener);
}
export const noticeSnapshot = () => state;

function save(items) {
  let volatile = false;
  try {
    if (items.length) localStorage.setItem(KEY, JSON.stringify(items));
    else localStorage.removeItem(KEY);
  } catch {volatile = true;}
  state = {items, volatile};
  listeners.forEach(listener => listener());
}

export function recordNotice(source, value, failed) {
  if (!initialized || !value || value.busy) return;
  if (typeof source !== 'string') source = '工具箱';
  const problems = Array.isArray(value.errors) ? value.errors : [];
  const issue = value.error;
  const summary = typeof value === 'string' ? value :
    value.text || value.notice || value.message || issue?.message || (typeof issue==='string' ? issue : '');
  const text = safeText([summary,...problems.slice(0,3)].filter(s=>typeof s==='string' && s).join(' · '));
  if (!text) return;
  const error = Boolean(failed || issue || value.type==='error' || problems.length);
  const at = Date.now();
  const first = state.items[0];
  const repeat = first && !first.read && first.source===source && first.text===text &&
    first.error===error && at>=first.at && at-first.at<15000;
  const row = {id:globalThis.crypto?.randomUUID?.() ?? (at+"-"+(++sequence)), source, text, error, at, read:false, count:repeat ? first.count+1 : 1};
  save([row, ...state.items.slice(repeat ? 1 : 0, LIMIT-1)]);
}

export function readNotices(id) {
  save(state.items.map(row => !row.read && (id===undefined || id===row.id) ? {...row,read:true} : row));
}
export function clearNotices(ids) {
  // Keep messages that arrive while the confirmation is open.
  save(state.items.filter(row => !ids.has(row.id)));
}
