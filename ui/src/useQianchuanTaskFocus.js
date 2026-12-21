import {useCallback,useMemo,useRef,useState} from 'react';

const blank={mode:'new',id:'',revision:0,explicit:false};
const storageKey=owner=>'qc-workbench-task:'+owner;

function read(owner){
  if(!owner)return blank;
  try{
    const value=JSON.parse(window.localStorage.getItem(storageKey(owner)));
    if(value?.owner===owner && (value.mode==='new' || value.mode==='saved' && typeof value.id==='string' && value.id.length>0)){
      return {...blank,mode:value.mode,id:value.mode==='saved'?value.id:'',explicit:true};
    }
  }catch{}
  return blank;
}

export default function useQianchuanTaskFocus(owner){
  const [choices,setChoices]=useState({});
  const stored=useMemo(()=>read(owner),[owner]);
  const focus=choices[owner] || stored;
  const counter=useRef(0),current=useRef(null);
  current.current={owner,focus};
  const select=useCallback((accountId,id='',created=false)=>{
    if(!accountId || current.current.owner!==accountId)return;
    const prior=current.current.focus;
    const next={mode:id?'saved':'new',id,explicit:true,revision:created?prior.revision:++counter.current};
    current.current={owner:accountId,focus:next};
    setChoices(all=>({...all,[accountId]:next}));
    try{window.localStorage.setItem(storageKey(accountId),JSON.stringify({owner:accountId,mode:next.mode,id}));}catch{}
  },[]);
  return {focus,select};
}
