export const maxLookupSelection=30;
const maxAccounts=100;
const handlePattern=/^[A-Za-z0-9_.-]{1,80}$/;
export const validLookupHandle=id=>typeof id==='string' && handlePattern.test(id) && !id.includes('...');

export function checkedLookupAccounts(rows){
  if(!Array.isArray(rows) || rows.length>maxAccounts)throw Error('本机抖音号列表不完整，请重新读取。');
  const seen=new Set();
  return rows.map(row=>{
    if(!validLookupHandle(row?.id) || seen.has(row.id.toLowerCase()) || typeof row.name!=='string')
      throw Error('本机抖音号列表中有重复或无效的账号，请重新读取。');
    seen.add(row.id.toLowerCase());
    return {...row,name:row.name.trim() || row.id};
  });
}

export function appendLookupAccounts(existing,text){
  const result=existing.map(({id,name})=>({id,name})),seen=new Set(result.map(a=>a.id.toLowerCase()));
  for(const [index,raw] of text.split(/\r?\n/).entries()){
    const line=raw.trim();
    if(!line)continue;
    const [,handle,rest='']=line.match(/^(\S+)(?:\s+(.+))?$/u) || [];
    const id=handle?.replace(/^@/,''),name=rest.trim() || id;
    if(!validLookupHandle(id))throw Error('第 '+(index+1)+' 行的抖音号无效，请填写主页上的完整抖音号。');
    if([...name].length>100 || /\p{Cc}/u.test(name))throw Error('第 '+(index+1)+' 行的名称含有控制字符或超过 100 字。');
    if(seen.has(id.toLowerCase()))throw Error('第 '+(index+1)+' 行的抖音号 '+id+' 已在列表中。');
    seen.add(id.toLowerCase());result.push({id,name});
  }
  if(result.length>maxAccounts)throw Error('每个列表最多保存 '+maxAccounts+' 个抖音号。');
  return result;
}

export function selectedLookupAccounts(accounts,stored){
  const selected=Array.isArray(stored)?new Set(stored.filter(s=>typeof s==='string').map(s=>s.toLowerCase())):null;
  return accounts.filter(a=>!selected || selected.has(a.id.toLowerCase())).slice(0,maxLookupSelection).map(a=>a.id);
}

export function selectionAfterDirectorySave(previous,currentIds,next){
  const existing=new Set(previous.map(a=>a.id.toLowerCase())),selected=new Set(currentIds.map(id=>id.toLowerCase()));
  const keep=next.filter(a=>selected.has(a.id.toLowerCase()));
  const added=next.filter(a=>!existing.has(a.id.toLowerCase()) && !selected.has(a.id.toLowerCase()));
  return [...keep,...added].slice(0,maxLookupSelection).map(a=>a.id);
}
