import {planAccountGroups} from './qianchuanPlanGroups.js';
import {validLookupHandle} from './qianchuanLookupAccounts.js';

const handleKey=id=>typeof id==='string'?id.toLowerCase():'';

export function selectedCoverage(item,selected) {
  const accounts=selected.map(account=>{
    const key=handleKey(account.id);
    let hits=Array.isArray(item?.accounts)?item.accounts.filter(row=>key && handleKey(row?.id)===key):[];
    if(!hits.length && Array.isArray(item?.coverage_accounts))hits=item.coverage_accounts.filter(row=>key && handleKey(row?.id)===key);
    const row=hits.length===1?hits[0]:null;
    const ids=Array.isArray(row?.plan_ids)?row.plan_ids:[];
    const planIds=[...new Set(ids.filter(id=>typeof id==='string' && /^[1-9]\d{5,19}$/.test(id)))];
    const status=row?.status==='covered' && planIds.length?'covered':
      row?.status==='missing' && Array.isArray(row.plan_ids) && !ids.length?'missing':'review';
    return {...account,status,plan_ids:planIds,reason:row?.reason || ''};
  });
  const states=new Set(accounts.map(a=>a.status));
  const status=!accounts.length || states.has('review')?'review':states.size===1?[...states][0]:'partial';
  let layout='';
  if(status==='covered' && accounts.length>1){
    const common=accounts[0].plan_ids.filter(id=>accounts.every(a=>a.plan_ids.includes(id)));
    layout=common.length?'有共同覆盖的计划':'分属不同计划';
  }
  return {accounts,status,layout};
}

function allRegisteredMissing(item,authors,registeredIds) {
  const scope=item.coverage_account_ids;
  if(!Array.isArray(scope) || !scope.length || !scope.every(validLookupHandle))return false;
  const expected=new Set(scope.map(handleKey));
  if(expected.size!==scope.length || !authors.every(a=>expected.has(handleKey(a.id))))return false;
  if(registeredIds && !registeredIds.every(id=>expected.has(handleKey(id))))return false;
  const absent=new Set();
  for(const row of [...(item.accounts || []),...(item.coverage_accounts || [])]){
    const id=handleKey(row?.id);
    if(!expected.has(id))continue;
    if(row.status!=='missing' || !Array.isArray(row.plan_ids) || row.plan_ids.length)return false;
    absent.add(id);
  }
  return absent.size===expected.size;
}

export function planAction(item,authors,registeredIds) {
  if(!item || item.blocked || item.productPlans?.conflict)return 'review';
  const {status}=selectedCoverage(item,authors);
  if(status==='review')return 'review';
  if(status==='covered')return 'skip';
  if(status==='partial')return 'repair';
  const productStatus=item.productPlans?.status ?? item.product_status;
  const ids=item.productPlans?.ids ?? item.plan_ids ?? [];
  const selected=new Set(authors.map(a=>handleKey(a.id)));
  const other=[...(item.accounts || []),...(item.coverage_accounts || [])].filter(a=>a && !selected.has(handleKey(a.id)));
  if(item.repairs?.length || item.repairHint || other.some(a=>a.status==='covered' && a.plan_ids?.length))return 'repair';
  if(productStatus==='none' && !ids.length)return 'new';
  if(productStatus==='listed' && ids.length && allRegisteredMissing(item,authors,registeredIds))return 'new';
  return 'review';
}

function routePlans(item,authors,independentIds,registeredIds) {
  const create=[],repair=[];
  const action=planAction(item,authors,registeredIds);
  if(action==='new')return {create:authors.map(a=>a.id),repair,pending:false,covered:false};
  if(action==='skip')return {create,repair,pending:false,covered:true};
  if(!item || item.blocked || item.productPlans?.conflict || !authors.length)return {create,repair,pending:true,covered:false};
  const byId=new Map(authors.map(a=>[a.id,a]));
  const separate=authors.some(a=>independentIds.includes(a.id));
  let pending=false;
  for(const group of planAccountGroups(authors.map(a=>a.id),independentIds)){
    const members=group.ids.map(id=>byId.get(id));
    const vote=planAction(item,members,registeredIds);
    if(vote==='review'){pending=true;continue;}
    if(vote==='skip')continue;
    const evidence=selectedCoverage(item,members);
    const missing=evidence.accounts.filter(a=>a.status==='missing').map(a=>a.id);
    if(vote==='new' || separate && evidence.status==='missing')create.push(...missing);
    else repair.push(...missing);
  }
  return {create,repair,pending,covered:!create.length && !repair.length && !pending};
}

export function newPlanProducts(items,authors,independentIds=[],registeredIds) {
  if(!independentIds.length)return items.filter(item=>planAction(item,authors,registeredIds)==='new');
  return items.flatMap(item=>{
    const {create}=routePlans(item,authors,independentIds,registeredIds);
    return create.length?[{...item,target_account_ids:create}]:[];
  });
}

export function restrictNewPlanDraft(batch,selection) {
  if(!batch?.owner || batch.owner!==selection?.owner || !selection.authors?.length)return null;
  const handles=new Set(selection.authors.map(a=>a.id));
  if(handles.size!==batch.authors.length || !batch.authors.every(a=>handles.has(a.id)))return null;
  const selected=new Map(selection.rows.map(row=>[row.id,row]));
  const rows=batch.rows.flatMap(row=>{
    const previous=selected.get(row.id);
    if(!previous)return [];
    if(!previous.target_account_ids || !row.target_account_ids)return [row];
    const targets=row.target_account_ids.filter(id=>previous.target_account_ids.includes(id));
    return targets.length?[{...row,target_account_ids:targets}]:[];
  });
  return {owner:batch.owner,authors:batch.authors,rows,independent_account_ids:batch.independent_account_ids || []};
}

function hasPlan(row) {
  return row?.productPlans?.status==='listed' || row?.product_status==='listed' ||
    !!(row?.productPlans?.ids?.length || row?.plan_ids?.length || row?.accounts?.some(a=>a.plan_ids?.length));
}

function evidenceSource(match){
  return match?.row.source || match?.review.source || 'legacy';
}

/** Pick only evidence for this advertiser and product, within the current catalog / explicit ID selection. */
export function batchFromReviews({owner,products,excluded,authors,current,saved,imported,independentIds=[],registeredIds}) {
  const reviews=[current,saved,imported].filter(r=>owner && r?.owner===owner && Array.isArray(r.items));
  const records=reviews.map(r=>({review:r,byId:new Map(r.items.map(row=>[row.id,row]))}));
  const fullReview=reviews.find(r=>r===current && !r.supplement) ||
    reviews.filter(r=>r!==current).sort((a,b)=>(b.at || 0)-(a.at || 0))[0];
  const relevant=products ?? fullReview?.items ?? reviews[0]?.items ?? [];
  const rows=[],repairs=[],pendingIds=[],sources=new Set(),findings=[];
  let covered=0;
  const seen=new Set();
  for(const product of relevant){
    const id=product.id;
    if(seen.has(id) || excluded.has(id))continue;
    seen.add(id);
    const matches=records.flatMap(({review,byId})=>byId.has(id)?[{review,row:byId.get(id)}]:[]);
    matches.sort((a,b)=>(b.row.checked_at ?? b.review.at ?? 0)-(a.row.checked_at ?? a.review.at ?? 0) ||
      Number(!!(hasPlan(b.row) || b.row.blocked))-Number(!!(hasPlan(a.row) || a.row.blocked)));
    let match=matches[0];
    let combinedWith=null;
    if(evidenceSource(match)==='import'){
      // An export can add confirmed pairs but cannot erase earlier positive plan IDs.
      const prior=matches.find(m=>evidenceSource(m)!=='import' && (hasPlan(m.row) || m.row.blocked));
      if(prior){
        if(!hasPlan(match.row) || prior.row.blocked)match=prior;
        else {
          const old=new Map([...(prior.row.coverage_accounts || []),...(prior.row.accounts || [])].filter(a=>a.status==='covered' && a.plan_ids?.length).map(a=>[a.id,a]));
          const people=new Map([...(match.row.coverage_accounts || []),...(match.row.accounts || [])].map(a=>[a.id,a]));
          for(const [id,a] of old){
            const entry=people.get(id);
            people.set(id,{...entry,...a,plan_ids:[...new Set([...(entry?.plan_ids || []),...a.plan_ids])]});
          }
          if(old.size)combinedWith=prior;
          match={...match,row:{...match.row,accounts:[...people.values()]}};
        }
      }
    }
    if(match)sources.add(match.review);
    const route=routePlans(match?.row,authors,independentIds,registeredIds);
    const evidenceSources=[match,combinedWith].filter(Boolean).map(evidenceSource);
    findings.push({id,product,evidence:match?.row || null,sources:[...new Set(evidenceSources)],
      scope:match?.row.source_scope || match?.review.scope || '',...route});
    if(route.create.length)rows.push({...match.row,...product,target_account_ids:route.create});
    if(route.repair.length){
      const members=selectedCoverage(match.row,authors).accounts;
      const known=new Map([...(match.row.coverage_accounts || []),...(match.row.accounts || []),...members].map(a=>[a.id,a]));
      const separate=authors.some(a=>independentIds.includes(a.id));
      const shared=authors.filter(a=>!independentIds.includes(a.id));
      repairs.push({...product,id,accounts:members,repair_account_ids:route.repair,
        existingAccounts:[...known.values()].filter(a=>a.status==='covered' && a.plan_ids?.length && (!separate || shared.some(h=>h.id===a.id)))});
    }
    if(route.covered)covered++;
    if(route.pending)pendingIds.push(id);
  }
  return {owner,authors,rows,repairs,covered,total:seen.size,pendingIds,findings,independent_account_ids:authors.map(a=>a.id).filter(id=>independentIds.includes(id)),
    sources:[...sources].map(r=>({source:r.source,at:r.at,scope:r.scope}))};
}
