import React, {useEffect, useMemo, useRef, useState} from 'react';
import {invoke} from '@tauri-apps/api/core';
import {Bell, CheckCircle2, MessageCircle, Pause, Play, QrCode, RefreshCw, ShieldCheck, TriangleAlert} from 'lucide-react';
import qrcode from '../../vendor/qrcode-generator-2.0.4.mjs';
import './wechat-remote.css';

const call = (action, fields) => invoke('liveclip_douyin', {request:{action, ...fields}});
const scanning = phase => ['loading', 'waiting', 'scanned', 'verify'].includes(phase);
const headings = {
  disabled:'绑定你的微信', loading:'正在获取二维码…', waiting:'用微信扫一扫',
  scanned:'请在手机上确认绑定', verify:'微信需要验证', expired:'微信授权已过期',
  needsMessage:'已绑定，发送第一条消息', ready:'微信遥控已连接',
  reconnecting:'正在重新连接微信…', error:'微信暂时无法连接',
};
const commands = [
  ['查看状态', '菜单', '查看录制'],
  ['抖音自动发布', '一键发布 今天', '一键发布 明天 1', '取消发布', '发布进度', '今日排期', '明日排期', '挂车额度', '发布异常'],
  ['异常提醒', '开启提醒', '关闭提醒', '提醒状态'],
  ['查登录是否过期', '登录状态', '抖音登录状态'],
  ['新增房间', '添加直播 链接'],
  ['按编号控制', '启动 1', '暂停 1'],
  ['全部房间', '启动全部', '暂停全部'],
  ['抖音登录', '登录抖音', '重新登录抖音', '已完成登录', '取消登录'],
];

const alertLabels = {off:'已关闭', paused:'已暂停', waiting:'待激活', ready:'已开启', failed:'发送失败', sending:'发送中'};
const sentTime = new Intl.DateTimeFormat('zh-CN', {month:'numeric', day:'numeric', hour:'2-digit', minute:'2-digit', hour12:false});

function AlertSettings({alerts, enabled, busy, act}) {
  if (typeof alerts?.enabled !== 'boolean' || !Object.hasOwn(alertLabels, alerts.phase)) return null;
  const phase = !enabled && alerts.enabled ? 'paused' : alerts.phase;
  const pending = Number.isSafeInteger(alerts.pending) && alerts.pending > 0;
  const sent = alerts.last_sent_at > 0 ? new Date(alerts.last_sent_at * 1000) : null;
  const message = phase === 'waiting' && !alerts.message?.includes('菜单')
    ? '请在微信私聊给 ClawBot 发「菜单」，激活提醒。' : alerts.message;
  return <section className="lc-wx-alerts" data-phase={phase} aria-label="提醒设置">
    <div className="lc-wx-alert-head">
      <h4><Bell size={16} aria-hidden="true"/>微信异常提醒与发布结果</h4>
      <button type="button" role="switch" aria-label="微信异常提醒" aria-checked={alerts.enabled}
        disabled={busy || !enabled} onClick={() => act('wechat_alerts', {enabled:!alerts.enabled})}>
        <span aria-hidden="true"/>
      </button>
    </div>
    <p>发「一键发布 明天」预览全部账号，末尾加空格和账号编号可指定账号。核对后 2 分钟内回复「确认发布 六位码」。仅提交未来已排期的作品，请保持工具箱运行。「取消发布」只撤回未确认的预览。</p>
    <p>抖音登录失效、录制中断、录像文件停止增长、画质下降、磁盘空间不足、转录或剪辑失败时提醒你。也会通知定时提交、发布成功、失败和待核对结果。一键发布本轮处理结束后，按账号汇总成功、失败原因、软件定时和跨天续交。</p>
    <div className="lc-wx-alert-info" role="status" aria-label="提醒状态">
      <div className="lc-wx-alert-line">
        <strong>{alertLabels[phase]}</strong>
        {enabled && alerts.enabled && pending && <span>待确认 {alerts.pending} 条{alerts.oldest ? " · 最早 "+new Date(alerts.oldest*1000).toLocaleString("zh-CN"):""}</span>}
        {sent && Number.isFinite(sent.getTime()) && <span>上次发送 <time dateTime={sent.toISOString()}>{sentTime.format(sent)}</time></span>}
      </div>
      {message && <p>{message}</p>}
      {alerts.last_event && <p>最近动态 · {alerts.last_event}</p>}
    </div>
  </section>;
}

function CommandGuide() {
  return <details className="lc-wx-guide">
    <summary>微信指令和抖音登录说明</summary>
    <dl>{commands.map(([name, ...examples]) => <div key={name}>
      <dt>{name}</dt><dd>{examples.map(text => <code key={text}>{text}</code>)}</dd>
    </div>)}</dl>
    <p>先发「查看录制」获取编号。添加直播时，把「链接」换成抖音直播间或主播主页链接。</p>
    <p>提醒通过 ClawBot 私聊发送。重复异常会合并，恢复时也会通知。暂停遥控会同时暂停提醒，电脑上的监控继续运行。</p>
    <p>发「登录状态」可在线核验抖音登录。遇到网络异常或安全验证会单独提示，查询不会清除原登录。</p>
    <p>「登录抖音」会在这台电脑打开抖音专窗。已有登录时会提示状态，需要更换时再发「重新登录抖音」。</p>
    <p>请本人在电脑官方窗口扫码并完成安全验证，5 分钟内发「已完成登录」保存，或发「取消登录」退出。期间监控检查可能短暂停顿。</p>
    <p>抖音登录凭据只保存在本机。请勿在微信发送密码、验证码或登录二维码。</p>
  </details>;
}

// Encode locally. Binding text must never be sent to a QR service or put into the DOM as a link.
function BindingCode({content}) {
  const src = useMemo(() => {
    if (typeof content !== 'string' || !content) return '';
    if (/^data:image\/(?:png|jpeg|gif);base64,[A-Za-z0-9+/=]+$/i.test(content)) return content;
    if (content.length > 2400) return '';
    try {
      const qr = qrcode(0, 'M');
      qr.addData(String.fromCharCode(...new TextEncoder().encode(content)));
      qr.make();
      return qr.createDataURL(5, 20);
    } catch { return ''; }
  }, [content]);
  if (!src) return <p role="alert">无法显示二维码，请刷新后重试。</p>;
  return <div className="lc-wx-code">
    <img width="188" height="188" draggable={false} src={src} alt="用本人微信扫描，绑定 ClawBot"/>
    <small>只用本人微信扫码，请勿转发</small>
  </div>;
}

function VerifyPin({submit, busy}) {
  const [pin, setPin] = useState('');
  return <form className="lc-wx-pin" autoComplete="off" onSubmit={e => {
    e.preventDefault();
    if (busy || !pin) return;
    submit('wechat_verify', {pin});
    setPin('');
  }}>
    <label>输入微信手机端显示的数字验证码
      <input type="password" autoComplete="one-time-code" inputMode="numeric" autoFocus required
        disabled={busy} placeholder="微信验证码" maxLength={12} value={pin}
        onChange={event => setPin(event.target.value.replace(/\D/g, ''))}/>
    </label>
    <button className="lc-primary" type="submit" disabled={busy || !pin}>提交验证</button>
  </form>;
}

function RemoteDialog({Dialog, onClose, onStatus}) {
  const [status, setStatus] = useState(null);
  const [busy, setBusy] = useState('');
  const [failed, setFailed] = useState(false);
  const [problem, setProblem] = useState('');
  const [confirm, setConfirm] = useState(false);
  const generation = useRef(0);
  const pending = useRef(false);
  const lock = useRef(false);

  function accept(result) {
    if (!result || !Object.hasOwn(headings, result.phase)) throw new Error();
    pending.current = scanning(result.phase) || (pending.current && result.phase === 'error');
    setStatus(result);
    setFailed(false);
    onStatus(result.bound ? (result.enabled ? '已绑定' : '已暂停') : '');
  }

  // A slow status read must not overwrite a newer QR code or revive a paused binding.
  useEffect(() => {
    let timer;
    let disposed = false;
    async function poll() {
      const current = generation.current;
      let delay = 1800;
      try {
        if (lock.current) return;
        const next = await call('wechat_status');
        if (disposed || current !== generation.current) return;
        accept(next);
        delay = scanning(next.phase) || next.phase === 'needsMessage' ? 1200 : 4500;
      } catch {
        if (!disposed && current === generation.current) setFailed(true);
      } finally {
        if (!disposed) timer = setTimeout(poll, delay);
      }
    }
    poll();
    return () => {
      disposed = true;
      generation.current++;
      clearTimeout(timer);
      if (pending.current) void call('wechat_cancel').catch(() => {});
    };
  }, []);

  async function act(action, fields) {
    if (lock.current) return;
    const current = ++generation.current;
    lock.current = true;
    if (action === 'wechat_bind') pending.current = true;
    setBusy(action);
    setProblem('');
    try {
      const result = await call(action, fields);
      if (current !== generation.current) return;
      accept(result);
      setConfirm(false);
      if (action === 'wechat_cancel') {
        pending.current = false;
        onClose();
      }
    } catch {
      if (current === generation.current) {
        setProblem(action === 'wechat_alerts' ? '未能确认提醒设置，请核对开关后重试。'
          : action === 'wechat_cancel' ? '未能确认取消，请重试。' : '未能完成操作，请检查微信连接并重试。');
      }
    } finally {
      lock.current = false;
      if (current === generation.current) setBusy('');
    }
  }

  function close() {
    if (lock.current) return;
    if (pending.current) void act('wechat_cancel');
    else onClose();
  }

  const {phase, message, bound, enabled} = status || {};
  const paused = bound && !enabled && phase === 'disabled';
  const pairing = scanning(phase);
  const retry = phase === 'expired' || (phase === 'error' && !bound);
  const Icon = phase === 'ready' ? CheckCircle2 : paused ? Pause : retry ? TriangleAlert : pairing ? QrCode : MessageCircle;
  const working = Boolean(busy);
  return <Dialog title="微信遥控 · ClawBot" onClose={close} busy={working}>
    <div className="lc-wx-body">
      {confirm ? <div className="lc-wx-state" data-phase="unbind" role="alert">
        <TriangleAlert aria-hidden="true"/>
        <div><h4>确认解除本机的微信绑定？</h4>
          <p>解绑后，这台电脑不再接收微信指令。抖音登录、监控和录像都会保留。再次使用需重新扫码。</p>
        </div>
      </div> : <>
        <div className="lc-wx-state" data-phase={phase} role="status">
          <Icon aria-hidden="true"/>
          <div><h4>{paused ? '微信遥控已暂停' : status ? headings[phase] : '正在读取微信状态…'}</h4>
            {message && <p>{message}</p>}
          </div>
        </div>
        {phase === 'waiting' && busy !== 'wechat_bind' && <BindingCode content={status.qr_content}/>}
        {phase === 'verify' && <VerifyPin submit={act} busy={working}/>}
        {phase === 'needsMessage' && status?.alerts?.phase !== 'waiting' && <p className="lc-wx-first">在微信中打开与 ClawBot 的私聊，发送 <strong>菜单</strong>。收到回复后，发送「查看录制」获取房间编号。</p>}
        {phase === 'ready' && status?.alerts?.phase !== 'waiting' && <p>在微信私聊发送「菜单」查看指令，或发「查看录制」获取房间编号。</p>}
        {phase === 'disabled' && !bound && <p>扫码绑定后，给 ClawBot 发「菜单」，就能在微信里查看、添加和启停直播录制。</p>}
        {bound && !pairing && <AlertSettings alerts={status.alerts} enabled={enabled} busy={working || failed} act={act}/>}
        <div className="lc-wx-note"><ShieldCheck size={16} aria-hidden="true"/>工具箱运行时，只在绑定微信的私聊中接收指令和发送提醒。</div>
        <CommandGuide/>
      </>}
      {(problem || failed) && <p role="alert">{problem || '暂时无法读取微信状态，正在重试…'}</p>}
    </div>
    <footer className="lc-wx-actions">
      {confirm ? <>
        <button disabled={working} onClick={() => setConfirm(false)}>返回</button>
        <button className="lc-wx-remove" disabled={working} onClick={() => act('wechat_unbind')}>确认解绑</button>
      </> : <>
        {bound && !pairing && <button className="lc-wx-unbind" disabled={working} onClick={() => setConfirm(true)}>解除绑定</button>}
        <button disabled={working} onClick={close}>{pending.current ? '取消绑定' : '关闭'}</button>
        {bound && !pairing && !retry && <button disabled={working} className={enabled ? '' : 'lc-primary'}
          onClick={() => act(enabled ? 'wechat_disable' : 'wechat_enable')}>
          {enabled ? <><Pause/>暂停遥控</> : <><Play/>恢复遥控</>}
        </button>}
        {(retry || pairing || (phase === 'disabled' && !bound)) &&
          <button className={pairing ? '' : 'lc-primary'} disabled={working || phase === 'loading'} onClick={() => act('wechat_bind')}>
            {pairing || retry ? <><RefreshCw/>刷新二维码</> : <><QrCode/>微信扫码绑定</>}
          </button>}
      </>}
    </footer>
  </Dialog>;
}

export default function WechatRemote({Dialog}) {
  const [open, setOpen] = useState(false);
  const [summary, setSummary] = useState('');
  return <>
    <button className="lc-wx-entry" title="用微信 ClawBot 遥控直播录制" aria-haspopup="dialog"
      onClick={() => setOpen(true)}>
      <MessageCircle aria-hidden="true"/>微信遥控{summary && <small>{summary}</small>}
    </button>
    {open && <RemoteDialog Dialog={Dialog} onClose={() => setOpen(false)} onStatus={setSummary}/>}
  </>;
}
