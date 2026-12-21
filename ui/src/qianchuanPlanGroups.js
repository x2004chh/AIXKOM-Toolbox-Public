export function planAccountGroups(accountIds,independentIds=[]) {
  const solo=new Set(independentIds);
  const selected=[...new Set(accountIds)];
  const shared=selected.filter(id=>!solo.has(id));
  const groups=shared.length?[{kind:'shared',ids:shared}]:[];
  for(const id of selected)if(solo.has(id))groups.push({kind:'independent',ids:[id]});
  return groups;
}

export function groupPlanName(base,group) {
  if(!base || !group)return '';
  return group.kind==='independent'?base+' @'+group.ids[0]:base;
}
