(expected,actual,known)=>{
    const want=new URL(expected),now=new URL(actual);
    if(now.origin!==want.origin||now.username!==want.username||now.password!==want.password||
       now.pathname!==want.pathname||now.searchParams.toString()!==want.searchParams.toString())return false;
    if(now.hash===want.hash)return true;
    if(!known||!now.hash.startsWith('#?'))return false;
    const decode=s=>decodeURIComponent(s.replace(/\+/g,' '));
    const pairs=raw=>raw.split('&').map(s=>{
      const i=s.indexOf('=');if(i<1)throw Error();
      return [decode(s.slice(0,i)),decode(s.slice(i+1))];
    });
    try{
      return JSON.stringify(pairs(now.search.slice(1)))===JSON.stringify(pairs(want.search.slice(1)))&&
             JSON.stringify(pairs(now.hash.slice(2)))===JSON.stringify(known);
    }catch{return false}
}