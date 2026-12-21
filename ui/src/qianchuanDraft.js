export function draftSummary(report, accountIds, {includeVideos,pauseWhenEmpty,autoAccounts}) {
  if (!report) return {status:'待核对草稿',available:null,added:null};
  const selected = new Set(report.author_ids || report.selected_accounts || []);
  const exact = accountIds.length > 0 && selected.size === accountIds.length && accountIds.every(id=>selected.has(id));
  const matches = report.video_results || report.video_matches || [];
  const complete = exact && (report.all_videos_verified ?? report.videos_complete) === true && matches.length === accountIds.length
    && accountIds.every(id=>matches.filter(row=>row.account_id===id).length===1);
  const sum = key => complete && matches.every(row=>Number.isInteger(row[key]) && row[key]>=0)
    ? matches.reduce((n,row)=>n+row[key],0) : null;
  const available = sum('count'), added = sum('added');
  let status;
  if (report.stage!=='filled' || !exact || !report.budget_verified || !report.roi_verified ||
      (typeof autoAccounts==='boolean' && report.settings?.auto_accounts!==autoAccounts)) status='草稿需手动核对';
  else if (available===null && (includeVideos || pauseWhenEmpty)) status='主页视频待核对';
  else if (pauseWhenEmpty && available===0) status=report.pause_registered===true?'已登记，发布后核对暂停':'已确认无视频，暂停待登记';
  else if (includeVideos && (added===null || added<available)) status='素材添加待核对';
  else status='草稿已核对';
  return {status,available,added};
}
