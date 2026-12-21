import {restoreSuccess} from './shapes.js';

export const NOT_MIGRATED = '该功能在 Rust 开发版尚未迁移，请使用 1.11.0。';
const DISCONNECTED = '本机服务尚未连接，请从桌面程序打开。';

function replyError(result, message) {
  const error = new Error(message);
  if (result?.diagnostic) error.diagnostic = result.diagnostic;
  if (result?.code !== undefined) error.code = result.code;
  return error;
}

export function commandError(reason) {
  if (reason instanceof Error && reason.code !== 'not_migrated') return reason;
  const message = reason?.code === 'not_migrated' ? NOT_MIGRATED :
    reason?.error || reason?.message || (typeof reason === 'string' && reason) || DISCONNECTED;
  return replyError(reason, message);
}

export function createBridge({host, isTauri, invoke, requestId = () => host.crypto.randomUUID()}) {
  const tauri = isTauri();

  async function command(name, args) {
    try {
      return await invoke(name, args);
    } catch (reason) {
      throw commandError(reason);
    }
  }

  return {
    tauri,
    isReady: () => !tauri && !!host.pywebview?.api,
    onReady(onReady, onError) {
      if (tauri) {
        let active = true;
        command('ping').then(value => {
          if (!active) return;
          if (value !== 'pong') onError(new Error(DISCONNECTED));
          else onReady();
        }, error => {if (active) onError(error);});
        return () => {active = false;};
      }

      host.addEventListener('pywebviewready', onReady);
      // The native event can fire before React installs its effect.
      if (host.pywebview?.api) onReady();
      return () => host.removeEventListener('pywebviewready', onReady);
    },
    command,
    async call(name, ...args) {
      if (tauri) {
        const result = await command('bridge_call', {
          request: {method: name, args, request_id: requestId()},
        });
        if (!result?.ok || result.error) throw commandError(result);
        return restoreSuccess(name, result);
      }

      const method = host.pywebview?.api?.[name];
      if (!method) throw new Error(DISCONNECTED);
      const result = await method(...args);
      if (result?.error) throw replyError(result, result.error);
      return result;
    },
  };
}
