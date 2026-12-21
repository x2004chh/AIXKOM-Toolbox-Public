import {planAccountGroups} from './qianchuanPlanGroups.js';

function handleIssue(candidate,duplicate) {
  if(duplicate || candidate?.issue==='duplicate')return {kind:'duplicate',reason:'同一公开抖音号出现多条候选记录，身份不唯一。'};
  if(!candidate)return {kind:'missing',reason:'本款完整候选名单中没有该号。'};
  if(candidate.issue==='conflict')return {kind:'conflict',reason:candidate.reason || '该号在本款的记录不一致。'};
  if(candidate.eligible===true)return null;
  if(candidate.eligible===false)return {kind:'unavailable',reason:candidate.reason || '官方显示该号在本款不可选。'};
  return {kind:'unknown',reason:candidate.reason || '官方尚未确认该号在本款的可投资格。'};
}

export function rosterSetKey(ids=[]) {
  return JSON.stringify([...new Set(ids)].sort());
}

export function scopedRosterJob(job,owner,productIds,handles) {
  if(!owner || !job?.job_id || job.advertiser_id!==owner || !Array.isArray(job.rows) ||
      !Array.isArray(job.account_ids) || rosterSetKey(job.account_ids)!==rosterSetKey(handles))return null;
  const requested=new Set(productIds);
  const rows=job.rows.filter(r=>requested.has(r.product_id) && (r.account_id===owner ||
    (!r.account_id && ['pending','reading','failed','cancelled'].includes(r.status) && !r.roster_complete && !r.accounts_complete)));
  if(!rows.length)return null;
  const processed=rows.filter(r=>!['pending','reading','cancelled'].includes(r.status)).length;
  return {...job,rows,total:rows.length,processed};
}

export function rosterQueue(rows) {
  const saved=[],read=[],pending=[],held=[],running=[];
  for(const row of rows) {
    const record=row.entry;
    if(!record || (record.status==='pending' && !record.inJob))pending.push(row.id);
    else if(record.inJob && ['pending','reading'].includes(record.status))running.push(row.id);
    else if(record.cache_source==='attempt' || row.needsRetry)held.push(row.id);
    else if(record.cache_source==='local' || record.cache_source==='legacy')saved.push(row.id);
    else read.push(row.id);
  }
  return {saved,read,pending,held,running};
}

function previousSelection(entry,pid,owner,selected,accounts,now) {
  if(!owner || entry.account_id!==owner || entry.product_id!==pid || entry.status!=='complete' ||
    entry.source!=='legacy_batch' || entry.cache_source!=='legacy' || entry.evidence_scope!=='selection' ||
    entry.selection_ready!==true || !selected.length || entry.requires_mall===true)return '';
  if(!Number.isFinite(entry.evidence_at) || !Number.isFinite(entry.expires_at) ||
    !(entry.evidence_at>0 && entry.evidence_at<=now && now<Math.min(entry.expires_at,entry.evidence_at+86400)))return '';
  const origin=entry.legacy_origin;
  if(!['official_selection','saved_selection'].includes(origin) || !Array.isArray(entry.evidence_handles) ||
    entry.evidence_handles.length!==selected.length || accounts.length!==selected.length ||
    new Set(selected.map(h=>h.toLowerCase())).size!==selected.length)return '';
  const group=rosterSetKey(selected);
  if(rosterSetKey(entry.evidence_handles)!==group || rosterSetKey(accounts.map(a=>a.id))!==group)return '';
  const expectedEligibility=origin==='saved_selection'?null:true;
  return accounts.every(a=>a.eligible===expectedEligibility && !a.issue)?origin:'';
}

export function batchRoster(products,catalog,chosen,requireAll=false,expectedOwner='',independentIds=[]) {
  const selected=[...new Set(chosen)];
  const people=new Map(),owners=new Set(),now=Date.now()/1000;
  const rows=products.map(product=>{
    const targets=Array.isArray(product.target_account_ids)?selected.filter(id=>product.target_account_ids.includes(id)):selected;
    const intendedGroups=planAccountGroups(targets,independentIds);
    const entry=catalog[product.id];
    const productOutcome=entry?.product_id===product.id && entry?.account_id && entry?.status==='skipped' &&
      ['product_unavailable','product_no_match'].includes(entry.product_outcome)?entry.product_outcome:'';
    const accounts=Array.isArray(entry?.accounts)?entry.accounts:[];
    const identitiesValid=!!entry?.account_id && typeof entry.account_id==='string' && (!expectedOwner || entry.account_id===expectedOwner) && Array.isArray(entry.accounts)
      && accounts.every(a=>typeof a?.id==='string' && /^[\w.-]+$/.test(a.id) && !a.id.includes('...'));
    const attempted=entry?.cache_source==='attempt' || ['failed','cancelled','pending','reading'].includes(entry?.status);
    const complete=identitiesValid && !attempted && entry.evidence_scope!=='selection' && entry.source!=='legacy_batch' &&
      entry.cache_source!=='legacy' && (entry.roster_complete ?? entry.accounts_complete)===true;
    // A saved batch can establish its exact pair without enumerating other available accounts.
    const provenGroup=identitiesValid && !complete?intendedGroups.find(group=>
      previousSelection(entry,product.id,expectedOwner,group.ids,accounts,now)):null;
    const proof=provenGroup?entry.legacy_origin:'';
    const selectedProof=!!proof,previewOnly=proof==='saved_selection';
    const eligible=[],issues=[],missing=[];
    const byId=new Map(),identities=new Set(),duplicates=new Set();
    if(complete || selectedProof) {
      owners.add(entry.account_id);
      for(const actor of accounts) {
        const key=actor.id.toLowerCase();
        if(identities.has(key))duplicates.add(key);
        identities.add(key);
        byId.set(actor.id,actor);
      }
      for(const actor of byId.values()) {
        const person=people.get(actor.id) || {id:actor.id,name:actor.name || actor.id,count:0,previousCount:0};
        if(previewOnly)person.previousCount++;
        else if(!handleIssue(actor,duplicates.has(actor.id.toLowerCase()))) {
          eligible.push(actor);
          person.count++;
        }
        people.set(actor.id,person);
      }
      if(!previewOnly) {
        for(const id of provenGroup?.ids || targets) {
          const issue=handleIssue(byId.get(id),duplicates.has(id.toLowerCase()));
          if(issue){issues.push({id,...issue});missing.push(id);}
        }
      }
    }
    let missingMall=false;
    const groups=intendedGroups.map(group=>{
      const usable=complete || group===provenGroup?group.ids.filter(id=>!missing.includes(id)):[];
      const needsMall=entry?.requires_mall===true && !!usable.length && !usable.some(id=>byId.get(id).mall===true);
      if(needsMall){
        missingMall=true;
        for(const id of usable){
          const actor=byId.get(id);
          issues.push({id,kind:actor.mall===false?'mall_denied':'mall_unknown',
            reason:actor.mall_reason || (actor.mall===false?'官方显示不可投商城。':'官方尚未确认可投商城。')});
        }
      }
      const effective=attempted || productOutcome || needsMall || (requireAll && usable.length!==group.ids.length)?[]:usable;
      return {...group,effective};
    });
    const usableIds=new Set(groups.flatMap(group=>group.effective));
    const effective=targets.filter(id=>usableIds.has(id));
    const needsRetry=!productOutcome && (attempted || (!complete && (!selectedProof || groups.length>1)) || issues.some(i=>['unknown','duplicate','conflict','mall_unknown'].includes(i.kind)));
    return {...product,complete,selectedProof,previewOnly,eligible,effective,targets,groups,missing,missingMall,issues,needsRetry,productOutcome,entry};
  });
  return {rows,people:[...people.values()],eligibleProducts:rows.filter(r=>r.effective.length).length,
    owner:owners.size===1?[...owners][0]:'',ownerConflict:owners.size>1,
    productAccounts:Object.fromEntries(rows.map(r=>[r.id,r.effective]))};
}
