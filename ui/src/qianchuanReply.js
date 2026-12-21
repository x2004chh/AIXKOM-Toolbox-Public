export function bridgeError(reply,fallback) {
  const error=new Error(reply?.error || fallback);
  error.diagnostic=reply?.diagnostic;
  return error;
}

export const staleReply = Symbol('stale reply');

export function checkedReply(reply, fallback) {
  if (reply?.stale === true) return staleReply;
  if (!reply?.ok) throw bridgeError(reply, fallback);
  return reply;
}

export function scanResult(data) {
  if (data === staleReply) return null;
  if (!Array.isArray(data?.items) || !Array.isArray(data?.plans)) throw Error('扫描结果不完整，请重新扫描。');
  return data;
}
