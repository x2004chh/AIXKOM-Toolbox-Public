(e,blocking=false,released=false)=>{
 if(!e || e.closest('[hidden],[aria-hidden=true],[inert]') || !e.getClientRects().length)return false;
 const root=e.closest('.ovui-drawer,.aurora-qc-drawer,.arco-drawer,.auxo-drawer,.ant-drawer,.ovui-modal,.ovui-dialog,.aurora-qc-modal,.arco-modal,.auxo-modal,.ant-modal')||e;
 const style=getComputedStyle(root),r=root.getBoundingClientRect();
 if(root.closest('[hidden],[aria-hidden=true],[inert]') || style.display==='none' || style.visibility==='hidden' ||
    style.visibility==='collapse' || !(r.width>0 && r.height>0))return false;
 const inView=r.left<innerWidth && r.right>0 && r.top<innerHeight && r.bottom>0;
 const classes=[...root.classList];
 const entering=classes.some(s=>s.endsWith('-enter-active'));
 const leaving=classes.some(s=>s.endsWith('-leave-active')||s.endsWith('-leave-to'));
 if(leaving){
   if(!blocking || !inView)return false;
   if(released && style.pointerEvents==='none'){
     const hit=node=>{
       const box=node.getBoundingClientRect(),x=(Math.max(box.left,0)+Math.min(box.right,innerWidth))/2,
             y=(Math.max(box.top,0)+Math.min(box.bottom,innerHeight))/2,target=document.elementFromPoint(x,y);
       return target && root.contains(target);
     };
     if(!hit(root) && ![...root.querySelectorAll('button,[role=button],input')].some(hit))return false;
   }
   return true;
 }
 if(entering)return true;
 return inView;
}