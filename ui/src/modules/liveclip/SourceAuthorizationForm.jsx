import React, {useState} from 'react';
import {invoke} from '@tauri-apps/api/core';

// Mounted only by an authorized host. The direct IPC path bypasses generic bridge diagnostics.
export default function SourceAuthorizationForm({action, roomId, expectedRevision, onReceipt}) {
  const [pending, setPending] = useState(false);
  const [error, setError] = useState('');
  const takesUrl = action === 'grant' || action === 'reauthorize';

  async function submit(event) {
    event.preventDefault();
    if (pending) return;
    const field = event.currentTarget.elements.namedItem('source-url');
    const request = action === 'list'
      ? {action}
      : {action, room_id: roomId, command: {
          request_id: crypto.randomUUID(),
          expected_revision: expectedRevision,
        }};
    if (takesUrl) {
      request.url = field.value;
      field.value = '';
    }
    setPending(true);
    setError('');
    try {
      const reply = await invoke('liveclip_authorization', request);
      if (reply.ok) {
        onReceipt(reply.data);
      } else {
        setError(reply.diagnostic?.code === 'liveclip_source_provider_unavailable'
          ? '当前无法验证授权直链。'
          : '授权操作未完成。');
      }
    } catch {
      setError('授权操作未完成。');
    } finally {
      setPending(false);
    }
  }

  const label = {
    grant: '授予会话授权',
    reauthorize: '重新授权',
    revoke: '撤销授权',
    list: '查看授权',
  }[action];
  return (
    <form autoComplete="off" onSubmit={submit}>
      {takesUrl && (
        <label>
          已确认房间的授权直链
          <input name="source-url" type="password" required autoComplete="off" />
        </label>
      )}
      <button type="submit" disabled={pending}>{label}</button>
      {error && <p role="alert">{error}</p>}
    </form>
  );
}
