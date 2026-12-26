import Feedback from './Feedback.jsx';
import {useFeedback, ERROR_MS} from './useFeedback.js';
import React, {useRef, useState} from 'react';
import {Check, ContactRound, Copy, LoaderCircle, Search} from 'lucide-react';
import {Button} from '@astryxdesign/core/Button';

export default function UidLookup({ready, call}) {
  const [input, setInput] = useState('');
  const [busy, setBusy] = useState(false);
  const [result, setResult] = useState(null);
  const [error, setError] = useState('');
  const [copyStatus, setCopyStatus, dismissCopy] = useFeedback('', undefined, '达人 UID 查询');
  const pending = useRef(false);
  const revision = useRef(0);
  const uidField = useRef(null);

  function edit(value) {
    revision.current++;
    setInput(value);
    setResult(null);
    setError('');
    setCopyStatus('');
  }

  async function submit(event) {
    event.preventDefault();
    if (!ready || pending.current || !input.trim()) return;
    pending.current = true;
    const current = ++revision.current;
    setBusy(true);
    setResult(null);
    setError('');
    setCopyStatus('');
    try {
      const data = await call('query_uid', input.trim());
      if (current === revision.current) setResult(data);
    } catch (err) {
      if (current === revision.current) setError(err.message);
    } finally {
      pending.current = false;
      setBusy(false);
    }
  }

  async function copy() {
    const current = revision.current;
    try {
      await call('copy_uid', result.uid);
      if (current === revision.current) setCopyStatus('已复制');
    } catch (err) {
      if (current !== revision.current) return;
      uidField.current?.select();
      setCopyStatus(err.message, ERROR_MS);
    }
  }

  return <main className="uid-page page-in">
    <div className="uid-content">
      <header className="uid-heading">
        <span className="tool-icon"><ContactRound size={25}/></span>
        <div><h1>达人 UID 查询</h1><p>查询抖音公开账号信息，取得精选联盟使用的数字 UID。</p></div>
      </header>
      <form className="uid-form" onSubmit={submit}>
        <label htmlFor="uid-input">抖音号或主页链接</label>
        <textarea id="uid-input" rows={2} maxLength={4096} spellCheck={false} value={input}
          placeholder="输入抖音号，或粘贴达人主页的整段分享消息"
          onChange={event => edit(event.target.value)}
          onKeyDown={event => {
            if (event.key === 'Enter' && !event.shiftKey && !event.nativeEvent.isComposing && event.keyCode !== 229) {
              event.preventDefault();
              event.currentTarget.form.requestSubmit();
            }
          }}/>
        <div className="uid-actions"><span>在抖音的达人主页点「分享」即可复制链接。</span>
          <Button type="submit" label={busy ? '查询中…' : '查询 UID'} variant="primary"
            isDisabled={!ready || busy || !input.trim()} icon={busy ? <LoaderCircle size={16} className="spin"/> : <Search size={16}/>}/>
        </div>
      </form>

      <section className="uid-result" aria-label="查询结果" aria-live="polite" aria-busy={busy}>
        <h2>查询结果</h2>
        {error ? <p className="uid-error" role="alert">{error}</p> :
          result ? <>
            <dl className="uid-identity"><div><dt>昵称</dt><dd>{result.nickname || '平台未提供'}</dd></div>
              <div><dt>抖音号</dt><dd>{result.douyin_id || '平台未提供'}</dd></div></dl>
            {result.uid ? <div className="uid-number">
              <label htmlFor="uid-number">数字 UID</label>
              <input id="uid-number" ref={uidField} value={result.uid} readOnly spellCheck={false}/>
              <Button label={copyStatus === '已复制' ? '已复制' : '复制 UID'} variant="secondary" size="sm"
                onClick={copy} icon={copyStatus === '已复制' ? <Check size={15}/> : <Copy size={15}/>}/>
            </div> : <p className="uid-unavailable">已找到账号，公开资料未返回数字 UID。</p>}
            <p className="uid-note">{result.uid ? '来源：' + result.source + '。请在精选联盟核对识别出的账号。' : '可在精选联盟后台核验该达人。'}</p>
            {copyStatus && <span className="uid-copy-status" role="status"><Feedback dismiss={dismissCopy}>{copyStatus === '已复制' ? 'UID 已复制到剪贴板。' : copyStatus}</Feedback></span>}
          </> :
          <p className="uid-empty">{busy ? '正在向抖音查询账号信息…' : '查询后可在这里核对昵称、抖音号和数字 UID。'}</p>}
      </section>
    </div>
  </main>;
}
