import React, {Suspense, useEffect, useState} from 'react';
import {ArrowUpRight, Search} from 'lucide-react';
import {tools, toolById} from './toolRegistry';

const searchText = value => value.toLowerCase().replace(/\s+/g, '');

export function ToolDirectory({onOpen, onHover}) {
  const [query, setQuery] = useState('');
  const key = searchText(query);
  const visible = tools.filter(tool =>
    [tool.label, tool.title, tool.category, tool.description, ...(tool.keywords || [])].some(value => searchText(value).includes(key))
  );
  return <section className="home-tools">
    <div className="home-section-heading">
      <h2>全部工具 <span>{tools.length}</span></h2>
      <label className="tool-search">
        <Search size={15} aria-hidden="true"/>
        <input type="search" aria-label="搜索工具" placeholder="搜索工具或分类" value={query} onChange={event => setQuery(event.target.value)}/>
      </label>
    </div>
    <div className="tool-grid">
      {visible.map(({id, title, category, icon: Icon, description, mode}) =>
        <button key={id} className="tool-card" onClick={() => onOpen(id)} onMouseMove={onHover}>
          <div className="card-water"/>
          <div className="card-top"><span className="tool-icon"><Icon size={25}/></span><span className="card-tag">{category}</span></div>
          <div className="card-copy"><h3>{title}</h3><p>{description}</p></div>
          <div className="card-bottom"><span>{mode}</span><ArrowUpRight size={19}/></div>
        </button>
      )}
    </div>
    {!visible.length && <div className="tool-search-empty" role="status">没有匹配的工具。<button className="text-button" onClick={() => setQuery('')}>显示全部</button></div>}
  </section>;
}

// Keep each tool’s current working state when changing tools.
export function ToolPages({activeId, ...shared}) {
  const [visited, setVisited] = useState([]);
  const active = toolById.get(activeId);
  useEffect(() => {
    if (active?.Page) setVisited(ids => ids.includes(activeId) ? ids : [...ids, activeId]);
  }, [active, activeId]);
  return tools.filter(tool => tool.Page && (tool.id === activeId || visited.includes(tool.id))).map(({id, Page}) =>
    <div key={id} className="standalone-tool" hidden={id !== activeId}>
      <Suspense fallback={<p className="tool-loading" role="status">正在载入工具…</p>}>
        <Page active={id === activeId} {...shared}/>
      </Suspense>
    </div>
  );
}
