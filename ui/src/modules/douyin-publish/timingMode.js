// Use the dispatcher's window and session state. Time alone is never a receipt.
export function timingMode(r) {
  if (r.checkingReceipt) return ['pending','核对中','正在核对抖音回执'];
  if (r.inFlight) return ['pending','提交中','等待平台回执，请勿重复提交'];
  if (r.retryReceipt) return ['pending','等待自动核对','仅核对作品管理，不会重新上传。'];
  if (r.waitingReceipt) return ['pending','等待核对','授权已保存，请核对相同作品、时间或账号异常。'];
  if (r.armed && r.queued) return ['local','已授权排队','授权已保存，重启后自动恢复。'];
  if (r.armed && r.deferAt) return ['local','待跨天续交',r.deferAt.slice(5).replace('T',' ')+' 起自动提交到抖音，保留原发布时间。请保持工作台运行。'];
  if (r.armed) return ['local','软件定时','已授权，到点由工具箱提交。请保持工作台打开、电脑联网且不休眠。'];
  if (r.uncertain || r.canResume) return ['pending',r.canResume?'待继续':'待核对','尚未确认定时，请到排期日历查看详情。'];
  if (r.delivery) {
    if (['平台提示定时成功','已自动核对定时','已自动核对定时 · 商品 ID 未核实','已人工核对定时'].includes(r.delivery))
      return ['platform','平台定时',r.delivery+'，无需保持工具箱运行。'];
    if (r.immediate) return ['local','软件定时','由工具箱到点提交 · '+r.delivery];
    return ['done','已发布',r.delivery];
  }
  if (r.forecast==='skip') return ['pending','名额不足','原定时间前没有可用挂车名额，软件定时也会占用名额。可调整日期。'];
  if (r.forecast==='unknown') return ['pending','档位待设置','请先在账号管理设置挂车档位。'];
  if (!r.time) return null;
  if (r.forecast==='defer') return ['local','预计跨天续交','今天额度不足，将在次日 00:05 起续交，原发布时间不变。'];
  if (r.forecast==='local'&&!r.localDue) return ['local','预计软件定时','明天恢复名额时已不足平台定时窗口，软件将在原定时间提交。'];
  if (r.expired) return ['pending','时间已过','未确认发布，请先核对记录再调整时间。'];
  if (r.localDue) return ['local','预计软件定时','尚未授权。距离发布不足 2 小时 5 分钟，授权后需保持工作台运行。'];
  return ['platform','预计平台定时','尚未提交。提交成功后由抖音定时发布，无需保持电脑开机。'];
}

// Mirror the two account budgets exposed by Rust for the selected scope only.
function allocate(v,rows,modes){
  return v.accounts.flatMap(({name,quota:q,cfg},i)=>{
    if (!cfg?.quota?.tier || !q || !v.rolloverAt) {
      for(const r of rows)if(r.linked&&r.a===i&&!r.delivery&&!r.armed&&!r.expired)modes.set(r.id,'unknown');
      return [];
    }
    const day=v.rolloverAt.slice(0,10);
    for(const r of rows)if(r.a===i&&r.linked&&!r.time&&!r.delivery&&!r.armed&&(r.noQuota||r.problem?.includes('挂车额度已满')))modes.set(r.id,'skip');
    const list=rows.filter(r=>r.a===i && r.linked && r.time && !r.expired && !r.removedAt &&
      !r.armed && !r.inFlight && (!r.delivery || r.canResume))
      .sort((a,b)=>a.time.localeCompare(b.time)||a.id-b.id);
    let today=q.freeNow, next=q.freeNext, send=0, defer=0, local=0, skip=0;
    const take=tomorrow=>{
      if(tomorrow && q.resetTomorrow){
        if(!next) return false;
        next--;
      }else{
        if(!today) return false;
        today--;
      }
      return true;
    };
    for(const r of list){
      const later=r.time.slice(0,10)>=day;
      const prev=[send,defer,local];
      if(r.localDue) {
        if(take(later)) local++; else skip++;
      }else if(take(false)) send++;
      else if(later && take(true)){
        if(r.localAfterReset) local++; else defer++;
      }else skip++;
      modes.set(r.id,send>prev[0]?'platform':defer>prev[1]?'defer':local>prev[2]?'local':'skip');
    }
    if(!defer && !skip && !local) return [];
    const parts=[name+' · 本次挂车 '+list.length+' 条'];
    if(send) parts.push('现在先提交 '+send+' 条');
    if(defer) parts.push(v.rolloverAt.slice(5).replace('T',' ')+' 起自动续交 '+defer+' 条');
    if(local) parts.push('软件到点提交 '+local+' 条');
    if(skip) parts.push(skip+' 条名额不足，保留排期，未授权');
    return [parts.join('，')+'。'+(defer||local?'点击发布后生效，原发布时间不变。请保持工作台运行、电脑联网且不休眠。':'')];
  });
}

export function quotaWarnings(v,rows){return allocate(v,rows,new Map())}
export function forecast(v,rows){
  const modes=new Map();
  allocate(v,rows,modes);
  return rows.map(r=>modes.has(r.id)?{...r,forecast:modes.get(r.id)}:r);
}
export function timersSummary(v){
  const count=v.rows.filter(r=>r.armed&&r.deferAt).length;
  const queued=v.rows.filter(r=>r.armed&&r.queued).length;
  const local=v.armedCount-count-queued;
  return [queued&&('排队中 '+queued+' 条'),count&&('待跨天续交 '+count+' 条'),local>0&&('软件定时 '+local+' 条')].filter(Boolean).join(' · ');
}
