"""Combine independent read-only evidence for one advertiser and exact product IDs."""
from concurrent.futures import ThreadPoolExecutor
from qianchuan_account_lookup import ID, accounts


def _member(account, observations):
    covered = {source:ids for source,member in observations.items()
               if member.get('status')=='covered'
               and (ids:=[p for p in member.get('plan_ids',[]) if isinstance(p,str) and ID.fullmatch(p)])}
    missing = [source for source,member in observations.items() if member.get('status')=='missing' and not member.get('plan_ids')]
    ids = sorted({pid for values in covered.values() for pid in values})
    conflict = bool(covered and missing)
    if conflict:
        status,reason = 'review', '两路结果不一致。'+'、'.join(covered)+'查到下列计划，'+'、'.join(missing)+'未查到。'
    elif covered:
        status,reason = 'covered','、'.join(covered)+'已核实商品和抖音号。'
    elif missing:
        status,reason = 'missing','、'.join(missing)+'已查完本次范围，未找到匹配计划。'
    else:
        status='review'
        reason=' '.join(f"{s}：{m['reason']}" for s,m in observations.items() if m.get('reason')) or '两路均未核实该商品和抖音号。'
    return {**account,'status':status,'plan_ids':ids,'reason':reason,'conflict':conflict}


def parallel_lookup(products, selected, owner, api, web, *, universe=None):
    if not isinstance(owner,str) or not ID.fullmatch(owner):
        raise ValueError('同步核对前请先确认投放户。')
    universe=accounts(universe)
    selected=accounts(selected)
    known={a['id'].casefold():a for a in universe}
    if not selected or any(a['id'].casefold() not in known for a in selected):
        raise ValueError('所选抖音号不在本次登记清单中，请重新读取抖音号。')
    selected=[known[a['id'].casefold()] for a in selected]
    picks={a['id'].casefold() for a in selected}
    sources, warnings, labels = {}, [], []
    with ThreadPoolExecutor(max_workers=2) as pool:
        jobs={'API':pool.submit(api),'千川后台':pool.submit(web)}
        for label, job in jobs.items():
            try:
                result=job.result()
                if result.get('advertiser_id')!=owner:
                    raise ValueError('返回的投放户与本次选择不同。')
                rows=result['items']
                by_id={p['id']:p for p in rows}
                if len(by_id)!=len(rows) or set(by_id)!=set(products):
                    raise ValueError('返回的商品范围与本次选择不同。')
                sources[label]=(result,by_id)
                state='接口限流' if result.get('rate_limited') else '已读取' if result.get('complete') else '部分读取'
                labels.append(label+' · '+state)
                warnings.extend(f'{label}：{w}' for w in result.get('warnings',[]))
            except (ValueError,RuntimeError,OSError) as exc:
                labels.append(label+' · 未完成')
                warnings.append(f'{label}：{exc}')
            except Exception:
                labels.append(label+' · 未完成')
                warnings.append(label+'：返回的计划记录无法核实。')
    if not sources:
        raise ValueError('两路都未完成核对。'+' '.join(warnings))
    items=[]
    for pid,name in products.items():
        rows={src:index[pid] for src,(_,index) in sources.items()}
        evidence={}
        for src,row in rows.items():
            evidence[src]={a['id'].casefold():a for a in row.get('coverage_accounts',[])}
            evidence[src].update({a['id'].casefold():a for a in row['accounts']})
        coverage=[_member(a,{s:members[a['id'].casefold()] for s,members in evidence.items()
                            if a['id'].casefold() in members}) for a in universe]
        members=[a for a in coverage if a['id'].casefold() in picks]
        states={a['status'] for a in members}
        product_reads=[row.get('product_plans') or {} for row in rows.values()]
        plan_ids={p for reading in product_reads if reading.get('status')=='listed'
                  for p in reading.get('plan_ids',[]) if isinstance(p,str) and ID.fullmatch(p)}
        plan_ids.update(p for a in coverage for p in a['plan_ids'])
        none=any(reading.get('status')=='none' for reading in product_reads)
        product_conflict=bool(plan_ids and none)
        product={'plan_ids':sorted(plan_ids),'status':'listed' if plan_ids else 'none' if none else 'review',
                 'conflict':product_conflict}
        blocked=product_conflict or any(a['conflict'] for a in coverage)
        status='review' if blocked or 'review' in states else next(iter(states)) if len(states)==1 else 'partial'
        missing={a['id'] for a in members if a['status']=='missing'}
        repairs=[o for o in rows.get('千川后台',{}).get('repair_options',[])
                 if not blocked and o['target_account_id'] in missing and o['advertiser_id']==owner]
        item=dict(id=pid,name=name,accounts=members,status=status,coverage_accounts=coverage,repair_options=repairs,
                  coverage_account_ids=[a['id'] for a in universe],action_blocked=blocked,product_plans=product)
        if missing and not repairs and any(a['status']=='covered' for a in coverage):
            item['repair_hint']='本商品已有计划，请先在千川后台核实可补号的计划。'
        items.append(item)
    return dict(items=items,accounts=selected,advertiser_id=owner,total=len(items),scope=' · '.join(labels),
                source_scopes={label:result.get('scope','') for label,(result,_) in sources.items()},
                complete=all(p['status']!='review' and not p['action_blocked'] for p in items),
                warnings=warnings,rate_limited=any(result.get('rate_limited') for result,_ in sources.values()),
                web_captured_at=sources['千川后台'][0].get('captured_at',0) if '千川后台' in sources else 0)
