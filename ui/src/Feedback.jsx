import React from 'react';
import {X} from 'lucide-react';

// Plain button inside the existing status region. Inline styling keeps the
// control usable in both the regular document and the publisher shadow root.
export default function Feedback({dismiss, children}) {
  return <button type="button" className="inline-feedback" title="点击关闭提示"
    style={{display:'inline-flex',alignItems:'center',gap:6,whiteSpace:'normal',overflowWrap:'anywhere',
      textAlign:'left',maxWidth:'100%',minWidth:0,minHeight:0,height:'auto',font:'inherit',
      color:'inherit',background:'none',border:0,boxShadow:'none',padding:'2px 0',cursor:'pointer'}}
    onClick={e=>{e.stopPropagation(); dismiss();}}>
    <span>{children}</span><X aria-label="关闭提示" size={15} style={{flex:'none',opacity:0.75}}/>
  </button>;
}
