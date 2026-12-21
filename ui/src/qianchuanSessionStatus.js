export const sessionKey=kind=>kind==='shop'||kind==='catalog'?'catalog':kind==='qianchuan'?'qianchuan':null;
export const sessionName=kind=>sessionKey(kind)==='catalog'?'抖店商品管理':'千川';

export function sessionProfileBusy(value) {
  return value?.code==='session_busy' && (typeof value.profile_busy==='boolean'?value.profile_busy:
    /另一份工具箱|其他工具箱实例|另一(?:个|份)工具箱实例/.test(value.message || value.reason || ''));
}

export function sessionStatus(data,kind) {
  const key=sessionKey(kind);
  const verification=data?.verification?.[key];
  const opened=Boolean(data?.login_open && sessionKey(data.login_kind)===key);
  const message=verification?.message || data?.reasons?.[key] || '';
  const profileBusy=sessionProfileBusy({...verification,message});
  const expired=!profileBusy && data?.expired?.[key]===true;
  const pending=verification?.pending===true;
  const ready=data?.ready?.[key]===true && !profileBusy && !pending && !expired && !opened;
  return {key,opened,expired,pending,ready,message,profileBusy,code:verification?.code || '',
    configured:data?.configured?.[key]===true,verifiedAt:Number(data?.verified_at?.[key]) || 0};
}

export function webConnectionLabel(state,advertiser,expectedOwner) {
  if(state?.profileBusy)return '登录窗口由另一份工具箱使用';
  if(state?.ready && advertiser)return expectedOwner && expectedOwner!==advertiser?'已登录其他投放户 '+advertiser:'已就绪 · 投放户 '+advertiser;
  if(state?.opened)return '官方登录窗口已打开';
  if(state?.pending)return '正在恢复已有登录';
  if(state?.code==='status_unavailable')return '暂时无法核实网页登录';
  if(state?.expired)return '登录已过期';
  if(state?.configured)return '已保存登录，等待核对';
  return state?'尚未核实登录':'正在读取登录状态';
}

export function sessionFault(info,kind,data,confirmations) {
  const key=sessionKey(kind);
  if(!key || !['login_required','session_expired','login_expired','login_verification','shop_selection','account_selection','page_loading'].includes(info?.code) || info.write_state==='unknown')return null;
  const initial=sessionStatus(data,key);
  return {key,wasReady:initial.ready,verifiedAt:initial.verifiedAt,confirmed:confirmations[key] || 0};
}

export function resolvedSessionFault(fault,data,confirmations) {
  if(!fault)return false;
  const current=sessionStatus(data,fault.key);
  return current.ready && (!fault.wasReady || current.verifiedAt>fault.verifiedAt || (confirmations[fault.key] || 0)>fault.confirmed);
}
