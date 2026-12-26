import Feedback from '../../Feedback.jsx';
import {useFeedback, ERROR_MS} from '../../useFeedback.js';
import React, {useEffect, useRef, useState} from 'react';
import {ArrowUpRight, FolderOpen, LoaderCircle, Video} from 'lucide-react';
import {Button} from '@astryxdesign/core/Button';
import {isTauri} from '@tauri-apps/api/core';

const Workspace = React.lazy(() => import('./Workspace.jsx'));

export default function LiveclipPage(props) {
  const contract = props.moduleCapabilities?.liveclip;
  const modern = props.ready && isTauri() && ['available', 'deferred'].includes(contract?.state) && contract?.mode === 'builtin' && contract.ui_contract === 1;
  const [native, setNative] = useState(null);
  useEffect(() => {
    if (!modern || !props.active || contract.features || (contract.state === 'deferred' && !contract.reason_code)) return;
    let current = true;
    props.call('liveclip_status').then(reply => {
      if (current) setNative(reply);
    }).catch(() => {
      if (current) setNative({message: '无法读取直播工作台状态。'});
    });
    return () => {current = false;};
  }, [modern, props.active, props.call, contract?.features]);
  if (!modern || (contract.state === 'deferred' && !contract.reason_code)) return <LiveClip {...props}/>;
  const features = contract.features || native?.capabilities;
  if (!features) return <p role="status">{native?.message || '正在检查直播工作台…'}</p>;
  return <React.Suspense fallback={<p role="status">正在载入直播工作台…</p>}>
    <Workspace {...props} features={features}/>
  </React.Suspense>;
}

function LiveClip({active, ready, call}) {
  const [status, setStatus] = useState(null);
  const [busy, setBusy] = useState(false);
  const [notice, setNotice, dismissNotice] = useFeedback(null, undefined, '录制与切片');
  const pending = useRef(false);

  useEffect(() => {
    if (!active || !ready) return;
    let current = true;
    call('liveclip_status').then(data => {
      if (current) setStatus(data);
    }).catch(error => {
      if (current) setNotice({error: error.message, unavailable: error.code === 'not_migrated'},0);
    });
    return () => {current = false;};
  }, [active, ready, call]);

  async function open(action) {
    if (pending.current) return;
    pending.current = true;
    setBusy(true);
    setNotice(null);
    try {
      await call(action);
      if (action === 'launch_liveclip') setNotice({text: '已请求打开工作窗口。首次启动可能需要准备转写模型。'});
      setStatus(await call('liveclip_status'));
    } catch (error) {
      setNotice({error: error.message}, ERROR_MS);
    } finally {
      pending.current = false;
      setBusy(false);
    }
  }

  return <main className="uid-page page-in">
    <div className="uid-content">
      <header className="uid-heading">
        <span className="tool-icon"><Video size={25}/></span>
        <div><h1>直播录制与切片</h1><p>开播监控、直播录制、本地转写和商品剪辑。</p></div>
      </header>
      <section className="uid-result" aria-label="录制与切片工作区" aria-busy={busy}>
        {status?.available ? <>
          <h2>{status.existing_workspace ? '沿用已有直播工作区' : '直播工作区'}</h2>
          <p className="uid-note">{status.workspace}</p>
          <p className="uid-note">录制与剪辑在独立工作窗口操作。切换工具箱页面不会结束录像。</p>
          <div className="uid-actions">
            <Button label={busy ? '正在处理…' : '打开录制与切片'} variant="primary" isDisabled={!ready || busy}
              icon={busy ? <LoaderCircle className="spin" size={16}/> : <ArrowUpRight size={16}/>}
              onClick={() => open('launch_liveclip')}/>
            <Button label="打开录像文件夹" variant="secondary" isDisabled={!ready || busy || !status.videos_available}
              icon={<FolderOpen size={16}/>} onClick={() => open('open_liveclip_videos')}/>
          </div>
        </> : !notice?.unavailable && <p className="uid-empty">{status?.message || '正在检查直播组件…'}</p>}
        {notice?.error ? <p className="uid-error" role="alert">{notice.error}</p> :
          notice?.text && <p className="uid-note" role="status"><Feedback dismiss={dismissNotice}>{notice.text}</Feedback></p>}
      </section>
    </div>
  </main>;
}
