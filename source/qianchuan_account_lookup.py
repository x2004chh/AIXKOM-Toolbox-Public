"""Look up selected Douyin accounts in existing plan-to-product relationships."""
import csv
import math
import re
import time
from collections import defaultdict
from pathlib import Path

from qianchuan_offline import COLUMNS, EMPTY_ID, _ids, _state
from qianchuan_product_file import _header, iter_sheets


ACCOUNTS = ()
HANDLE_HEADERS = {'抖音号','抖音账号','达人抖音号','投放抖音号','推广抖音号','抖音号列表','douyinhandle',
                  '抖音号id','抖音账户id','awemehandle'}
NICK_HEADERS = {'抖音号名称','抖音号昵称','抖音昵称','达人昵称','抖音账号名称','抖音账号昵称'}
ID = re.compile(r'[1-9][0-9]{5,19}')
LIVE = 'workbench_current_plans'
REPAIR_EVIDENCE_SECONDS = 120


def accounts(universe=None):
    """Return the registered lookup scope; an explicit empty list stays empty."""
    rows=ACCOUNTS if universe is None else universe
    if not isinstance(rows,(list,tuple)):
        raise ValueError('抖音号清单无效，请重新读取本机保存的抖音号。')
    result=[]
    seen=set()
    for row in rows:
        if (not isinstance(row,dict) or not isinstance(row.get('id'),str)
                or not re.fullmatch(r'[A-Za-z0-9_.-]{1,80}',row['id'])
                or row['id'].casefold() in seen):
            raise ValueError('抖音号清单包含无效或重复的抖音号，请重新核对。')
        seen.add(row['id'].casefold())
        result.append({**row,'name':row.get('name') or row['id']})
    return result


def inputs(payload,*,universe=None):
    if not isinstance(payload,dict):
        raise ValueError('请选择查询的抖音号和商品。')
    known=accounts(universe)
    allowed={entry['id'].casefold() for entry in known}
    selected = payload.get('account_ids')
    if (not isinstance(selected,list) or not selected or
            any(not isinstance(a,str) or a.casefold() not in allowed for a in selected)):
        raise ValueError('请勾选需要查询的抖音号。')
    raw = payload.get('shop_products') or payload.get('product_ids')
    if not isinstance(raw,list) or not raw:
        raise ValueError('请粘贴完整商品 ID，或先读取在售商品清单。')
    products = {}
    for item in raw:
        pid=item.get('id') if isinstance(item,dict) else item
        if not isinstance(pid,str) or not ID.fullmatch(pid):
            raise ValueError('商品 ID 须为完整数字文本，逐个粘贴或从在售清单选择。')
        name=item.get('name') if isinstance(item,dict) else ''
        products.setdefault(pid,str(name or pid))
    chosen={a.casefold() for a in selected}
    return products,[a for a in known if a['id'].casefold() in chosen]


def _normal_name(name):
    return ''.join(str(name or '').split()).casefold()


def _verified_name(account):
    name=_normal_name(account.get('official_name'))
    if not name or account.get('verified_name') is False:
        return ''
    if account.get('verified_name') is True or any(
            account['id'].casefold()==a['id'].casefold() and name==_normal_name(a['official_name']) for a in ACCOUNTS):
        return name
    return ''


def _actor_match(actor, account, name_conflicts, universe):
    if not isinstance(actor,dict):
        return None
    if account.get('platform_id'):
        identity=actor.get('id')
        return str(identity)==account['id'] if identity else None
    handle=str(actor.get('handle') or '').strip().removeprefix('@').casefold()
    internal=str(actor.get('id') or '').strip().casefold()
    # An unlabelled numeric platform UID is not proof of a numeric public handle.
    if not handle and not internal.isdigit() and internal in {a['id'].casefold() for a in universe}:
        handle=internal
    if handle:
        return handle==account['id'].casefold()
    name=_normal_name(actor.get('name'))
    if not name or name in name_conflicts:
        return None
    official=_verified_name(account)
    if not official or name not in {_verified_name(a) for a in universe}:
        return None
    return name==official


def _evidence(plan,pid,account,name_conflicts,universe,allow_unreported=False):
    if plan.get('status')=='deleted':
        return 'unrelated'
    pids=plan.get('products') or []
    if plan.get('products_complete') is True and pid not in pids:
        return 'unrelated'
    actors=[_actor_match(a,account,name_conflicts,universe) for a in plan.get('accounts') or []]
    paired=[_actor_match(r.get('account'),account,name_conflicts,universe) for r in plan.get('relations') or [] if r.get('product_id')==pid]
    if True in paired:
        state=plan.get('status')
        valid=state in ('active','paused','current') or allow_unreported and state=='unreported'
        if not valid or not ID.fullmatch(str(plan.get('plan_id') or '')):
            return 'review'
        return 'covered'
    if None in paired:
        return 'review'
    if plan.get('relations_complete') is True:
        return 'unrelated'
    if plan.get('accounts_complete') is True and not any(match is not False for match in actors):
        return 'unrelated'
    return 'review'


def _handle(actor):
    if not isinstance(actor,dict):
        return ''
    value=actor.get('handle')
    return value.strip().removeprefix('@').casefold() if isinstance(value,str) else ''


def _product_plans(pid, plans, complete, allow_unreported):
    found=set()
    uncertain=not complete
    for plan in plans:
        if plan.get('status')=='deleted':
            continue
        listed=pid in (plan.get('products') or ()) or any(
            row.get('product_id')==pid for row in plan.get('relations') or ())
        current=plan.get('status') in ('active','paused','current') or allow_unreported and plan.get('status')=='unreported'
        plan_id=plan.get('plan_id')
        if listed and current and isinstance(plan_id,str) and ID.fullmatch(plan_id):
            found.add(plan_id)
        elif listed or plan.get('products_complete') is not True:
            uncertain=True
    return {'status':'listed' if found else 'review' if uncertain else 'none', 'plan_ids':sorted(found)}


def _live_scope(snapshot,plans):
    owner=snapshot.get('advertiser_id')
    captured=snapshot.get('captured_at')
    ids=[p.get('plan_id') for p in plans]
    return (snapshot.get('source')==LIVE and isinstance(owner,str) and ID.fullmatch(owner)
            and isinstance(captured,(int,float)) and not isinstance(captured,bool) and math.isfinite(captured) and captured>0
            and snapshot.get('complete') is True and snapshot.get('scope_verified') is True
            and snapshot.get('lookup') in ('plan_index','product_filter')
            and snapshot.get('total')==snapshot.get('read_count')==len(plans)
            and all(isinstance(pid,str) and ID.fullmatch(pid) for pid in ids)
            and len(set(ids))==len(ids) and all(p.get('advertiser_id')==owner for p in plans))


def _exact_accounts(plan,pid,conflicts,universe):
    """A repair uses actual current public handles on both the roster and the product row."""
    if (plan.get('status') not in ('active','paused') or plan.get('dynamic_products')
            or not all(plan.get(k) is True for k in ('products_complete','accounts_complete','relations_complete'))):
        return None
    products=plan.get('products') or []
    roster=plan.get('accounts') or []
    pairs=[r.get('account') for r in plan.get('relations') or [] if r.get('product_id')==pid]
    all_handles={_handle(a) for a in roster}
    handles={_handle(a) for a in pairs}
    if not roster or not pairs or '' in all_handles or '' in handles or not handles<=all_handles:
        return None
    if set(products)=={pid} and handles!=all_handles:
        return None
    official={a['id'].casefold():name for a in universe if (name:=_verified_name(a))}
    for a in roster+pairs:
        h,n=_handle(a),_normal_name(a.get('name'))
        if n and (n in conflicts or h in official and n!=official[h] or n in official.values() and n!=official.get(h)):
            return None
    return handles


def _repairs(pid,targets,related,owner,conflicts,universe):
    candidates=[]
    rows=[]
    for plan in related:
        if plan.get('status')=='deleted':
            continue
        observed=_exact_accounts(plan,pid,conflicts,universe)
        if observed is None:
            return []
        rows.append((plan,observed))
    for target in targets:
        if target['status']!='missing' or any(target['id'].casefold() in observed for _,observed in rows):
            continue
        for plan,observed in rows:
            source=next((a for a in universe if a['id'].casefold()!=target['id'].casefold()
                         and a['id'].casefold() in observed),None)
            if (source is not None and set(plan['products'])=={pid}
                    and all(r.get('product_id')==pid for r in plan.get('relations') or [])):
                candidates.append({'plan_id':plan['plan_id'],'advertiser_id':owner,
                                   'source_account_id':source['id'],'source_name':source['name'],
                                   'target_account_id':target['id'],'target_name':target['name']})
    return candidates


def _compare_product_results(products, selected, snapshot, universe):
    owner=snapshot.get('advertiser_id') or ''
    children=snapshot['product_results']
    if not isinstance(children,dict):
        raise ValueError('按商品 ID 查询未返回逐款计划记录。')
    items=[]
    complete=True
    for pid,name in products.items():
        child=children.get(pid)
        if not (isinstance(child,dict) and isinstance(owner,str) and ID.fullmatch(owner)
                and child.get('advertiser_id')==owner and child.get('source')==LIVE and child.get('lookup')=='product_filter'
                and child.get('filter_product_ids')==[pid] and 'product_results' not in child):
            child=dict(plans=[],complete=False,advertiser_id=owner,source=LIVE,lookup='product_filter',filter_product_ids=[],
                       warnings=['该商品尚未取得当前投放户的独立查询结果。'])
        elif snapshot.get('scope_verified') is not True or child.get('scope_info')!=snapshot.get('scope_info'):
            child=dict(child,complete=False,scope_verified=False)
        answer=compare({pid:name},selected,child,universe=universe)
        row=answer['items'][0]
        reason=child.get('exact_search_error') or next(iter(child.get('warnings') or []),'')
        if reason and not answer['complete']:
            for member in row['accounts']:
                if member['status']=='review':
                    member['reason']=reason
        if child.get('captured_at'):
            row['checked_at']=child['captured_at']
        row['source_scope']=child.get('scope','')
        items.append(row)
        complete=complete and answer['complete'] and row['status']!='review'
    return dict(accounts=selected,items=items,scope=snapshot.get('scope',''),complete=complete,
                advertiser_id=owner,warnings=list(snapshot.get('warnings') or []),total=len(items),
                plans_read=snapshot.get('read_count',0))


def compare(products, selected, snapshot, *, universe=None):
    """An unscanned page never proves absence. Positive current pairs remain useful."""
    universe=accounts(universe)
    selected=accounts(selected)
    known={a['id'].casefold():a for a in universe}
    if not selected or any(a['id'].casefold() not in known for a in selected):
        raise ValueError('所选抖音号不在本次登记清单中，请重新读取抖音号。')
    selected=[known[a['id'].casefold()] for a in selected]
    if snapshot.get('source')==LIVE and 'product_results' in snapshot:
        return _compare_product_results(products,selected,snapshot,universe)
    plans=snapshot.get('plans')
    if not isinstance(plans,list) or not all(isinstance(p,dict) for p in plans):
        raise ValueError('计划明细没有返回有效列表。')
    live=snapshot.get('source')==LIVE
    owner=snapshot.get('advertiser_id') if live else ''
    owner=owner if isinstance(owner,str) and ID.fullmatch(owner) else ''
    repair_scope=bool(_live_scope(snapshot,plans))
    complete=snapshot.get('complete') is True
    warnings=list(snapshot.get('warnings') or [])
    if live:
        scoped=[p for p in plans if owner and p.get('advertiser_id')==owner]
        if len(scoped)!=len(plans):
            complete=False
            warnings.append('部分计划的广告账户无法与当前登录账户核实。')
        plans=scoped
        if complete and not repair_scope:
            complete=False
            warnings.append('未能完整核实本次登录态查询的计划范围、条数或快照。')
    by_product=defaultdict(list)
    unassigned=[]
    handles_by_name=defaultdict(set)
    for account in universe:
        if name:=_verified_name(account):
            handles_by_name[name].add(account['id'].casefold())
    for plan in plans:
        for a in plan.get('accounts') or []:
            if a.get('name') and a.get('handle'):
                handles_by_name[_normal_name(a['name'])].add(str(a['handle']).strip().removeprefix('@').casefold())
        if plan.get('products_complete') is not True and 'lookup_product_ids' in plan:
            for pid in plan['lookup_product_ids']:
                by_product[pid].append(plan)
        elif plan.get('products_complete') is True:
            for pid in set(plan.get('products') or []):
                by_product[pid].append(plan)
        else:
            unassigned.append(plan)
    items=[]
    selected_ids={account['id'].casefold() for account in selected}
    conflicts={n for n,h in handles_by_name.items() if len(h)>1}
    multiple_export_owners=snapshot.get('source')=='plan_export' and len(snapshot.get('advertiser_ids') or [])>1
    changed = set(snapshot.get('changed_product_ids', []))
    for pid,name in products.items():
        in_scope=(snapshot.get('lookup')!='product_filter' or pid in (snapshot.get('filter_product_ids') or []))
        related=[*by_product[pid],*unassigned]
        product_owners={p.get('advertiser_id','') for p in related}
        ambiguous_owner=multiple_export_owners and (len(product_owners)!=1 or '' in product_owners)
        coverage=[]
        for account in universe:
            hits,uncertain=set(),False
            for plan in ([] if ambiguous_owner else related):
                result=_evidence(plan,pid,account,conflicts,universe,allow_unreported=snapshot.get('source')=='plan_export')
                if result=='covered':
                    hits.add(plan['plan_id'])
                elif result=='review':
                    uncertain=True
            if hits:
                status,reason='covered','已按商品 ID 和抖音号匹配现有计划，暂停计划计入。'
            elif ambiguous_owner:
                status,reason='review','请按同一广告账户核对该商品的全部计划。'
            elif pid in changed:
                status,reason='review','两次读取之间计划列表有变化，请重新核对这个商品。'
            elif uncertain or not complete or not in_scope:
                if snapshot.get('rate_limited'):
                    status,reason='review','千川接口限流，本商品与该抖音号的计划关系还没有核实。'
                else:
                    status,reason='review','有关计划的商品与抖音号关系尚未读全。' if uncertain else '本次未读全该商品的计划范围。'
            else:
                status,reason='missing','本次查询范围内，未找到同时包含本商品和这个抖音号的计划。'
            coverage.append({**account,'status':status,'reason':reason,'plan_ids':sorted(hits)})
        members=[a for a in coverage if a['id'].casefold() in selected_ids]
        states={member['status'] for member in members}
        status='review' if 'review' in states else next(iter(states)) if len(states)==1 else 'partial'
        options=_repairs(pid,members,related,snapshot['advertiser_id'],conflicts,universe) if repair_scope and in_scope else []
        product=_product_plans(pid,[] if ambiguous_owner else related,
                               complete and in_scope and pid not in changed and not ambiguous_owner,
                               snapshot.get('source')=='plan_export')
        item={'id':pid,'name':name,'status':status,'accounts':members,'repair_options':options,'product_plans':product}
        item['coverage_accounts']=[{k:a[k] for k in ('id','status','plan_ids')} for a in coverage]
        item['coverage_account_ids']=[a['id'] for a in universe]
        export_candidate=(snapshot.get('source') in ('plan_export','authorized_plans') and any(a['status']=='missing' for a in members)
                          and any(a['status']=='covered' for a in coverage))
        if export_candidate:
            item['repair_hint']='请用登录态查询核实当前计划及广告账户后补号。'
        items.append(item)
    return {'accounts':selected,'items':items,'scope':snapshot.get('scope',''),'complete':complete,'advertiser_id':owner,
            'warnings':warnings,'total':len(items),'plans_read':len(plans)}


def plan_action(row, *, separate_group=False):
    """Choose one action from product/handle relationships, across all plans for this ID."""
    product=row.get('product_plans') or {}
    members=row.get('accounts') or []
    if row.get('action_blocked') or product.get('conflict') or not members:
        return 'review'
    hits={a['id'] for a in members if a.get('status')=='covered' and a.get('plan_ids')}
    absent={a['id'] for a in members if a.get('status')=='missing' and not a.get('plan_ids')}
    if len(hits)+len(absent)!=len(members):
        return 'review'
    if hits:
        return 'repair' if absent else 'skip'
    if separate_group and product.get('status')=='listed' and product.get('plan_ids'):
        # All members of this requested plan were positively classified as missing.
        # Plans belonging exclusively to other groups may coexist on the same product.
        return 'new'
    others=[a for a in row.get('coverage_accounts') or [] if a['id'] not in absent]
    if any(a.get('status')=='covered' and a.get('plan_ids') for a in others):
        return 'repair'
    if product.get('status')=='none' and not product.get('plan_ids'):
        return 'new'
    known_absent=absent | {a['id'] for a in others if a.get('status')=='missing' and not a.get('plan_ids')}
    scope=row.get('coverage_account_ids')
    if (product.get('status')=='listed' and product.get('plan_ids') and isinstance(scope,list) and scope
            and all(isinstance(a,str) and a in known_absent for a in scope)
            and {a['id'] for a in members}<=set(scope)):
        return 'new'
    return 'review'


def _authorized_snapshot(client,batch,*,use_ids=False):
    plans = []
    for entry in batch['items']:
        if entry.get('status') in ('DELETE','DELETED') or entry.get('opt_status') in ('DELETE','DELETED'):
            continue
        profiles = entry.get('account_profiles', {})
        def profile(aid):
            if use_ids and aid:
                return {'id':str(aid)}
            return profiles.get(aid,{})
        pairs = [dict(product_id=p['product_id'], account=profile(p['account_id']))
                 for p in entry.get('coverage', []) if p.get('account_id')]
        state, opt = entry.get('status'), entry.get('opt_status')
        status = ('ended' if state=='TIME_DONE' else 'paused' if state=='DISABLE' or opt=='DISABLE' else
                  'current' if opt=='ENABLE' or state in ('ENABLE','DELIVERY_OK','AUDIT','NO_SCHEDULE') else 'unknown')
        pids, aids = entry.get('products') or [], entry.get('accounts') or []
        exact = entry.get('detail_complete') is True and not entry.get('whole_shop')
        # For multi-product, multi-author plans the detail may only pair a subset of the roster.
        explicit = exact and bool(pairs) and (len(pids)==1 or len(aids)==1) and all(p['account'] for p in pairs)
        if use_ids and explicit:
            expected={(pid,str(aid)) for pid in pids for aid in aids}
            explicit=expected=={(p['product_id'],p['account']['id']) for p in pairs}
        plans.append(dict(plan_id=entry['id'], products=pids, products_complete=exact, status=status,
                          accounts=[profile(a) for a in aids], accounts_complete=exact and bool(aids),
                          relations=pairs, relations_complete=explicit))
        if not exact and 'lookup_product_ids' in entry:
            plans[-1]['lookup_product_ids']=entry['lookup_product_ids']
    return dict(source='authorized_plans', scope='千川开放平台 · 投放户 '+client.advertiser_id,
                        complete=batch.get('index_complete',batch['complete'] is True and batch.get('history_complete') is True),
                        rate_limited=batch.get('rate_limited',False), changed_product_ids=batch.get('changed_product_ids',[]),
                        warnings=batch.get('warnings',[]), plans=plans)


def authorized_id_lookup(client,products,account_ids,batch):
    accounts=[{'id':aid,'name':aid,'platform_id':True} for aid in account_ids]
    return compare(dict.fromkeys(products,''),accounts,_authorized_snapshot(client,batch,use_ids=True),universe=accounts)


def authorized_lookup(client, payload, *, batch=None, fresh=False, universe=None):
    """Match IDs in the authorized account's plans, including paused plans."""
    products, selected = inputs(payload,universe=universe)
    single_product_only=payload.get('single_product_only') is True
    if single_product_only and len(products)!=1:
        raise ValueError('提交前核对需要一个完整商品 ID。')
    if batch is None:
        options={'refresh_details':True} if fresh else {}
        if single_product_only:
            options.update(single_product_only=True,refresh_details=True)
        batch = client.plans(lookup_products=list(products),**options)
    result=compare(products,selected,_authorized_snapshot(client,batch),universe=universe)
    result['advertiser_id']=client.advertiser_id
    result['complete']=batch['complete'] is True and batch.get('history_complete') is True
    result['rate_limited']=batch.get('rate_limited',False)
    if single_product_only and batch.get('exact_search_error'):
        result['exact_search_error']=batch['exact_search_error']
    return result


def revalidate_repair(snapshot,product_id,selected_account_ids,option,*,not_before=None,now=None,universe=None):
    """Recheck the candidate against a freshly read, locally owned workbench snapshot."""
    captured=snapshot.get('captured_at')
    now=time.time() if now is None else now
    if (not isinstance(captured,(int,float)) or not math.isfinite(captured) or
            not 0<=now-captured<=REPAIR_EVIDENCE_SECONDS or not_before is not None and captured<not_before):
        raise ValueError('计划关系已过期，请重新读取登录工作台核对补号。')
    if not isinstance(option,dict):
        raise ValueError('请选择要补号的现有计划。')
    products,picks=inputs({'product_ids':[product_id],'account_ids':selected_account_ids},universe=universe)
    result=compare(products,picks,snapshot,universe=universe)
    row=result['items'][0]
    if result['advertiser_id']==option.get('advertiser_id'):
        for member in row['accounts']:
            if member['id']==option.get('target_account_id') and member['status']=='covered':
                raise ValueError('该商品的目标抖音号已在计划 '+'、'.join(member['plan_ids'])+' 中，无需补号。')
    available=row['repair_options']
    keys=('plan_id','advertiser_id','source_account_id','target_account_id')
    for current in available:
        if all(option.get(k)==current[k] for k in keys) and all(
                k not in option or option[k]==current[k] for k in ('source_name','target_name')):
            return current
    raise ValueError('当前广告账户、计划、原号或目标号覆盖情况已改变，请重新查询。')


def _actors(value, nickname=False):
    results=[]
    for token in re.split(r'[,，、;；|\n]+',value):
        token=token.strip()
        if token in EMPTY_ID:
            continue
        if not nickname:
            match=re.fullmatch(r'(.+?)\s*[(（]\s*@?([A-Za-z0-9._-]+)\s*[）)]',token)
            if match:
                results.append({'handle':match[2],'name':match[1].strip()})
                continue
            if re.fullmatch(r'@?[A-Za-z0-9._-]+',token):
                results.append({'handle':token.removeprefix('@')})
                continue
        results.append({'name':token})
    return results


def scope_export(snapshot, advertiser_id):
    if not advertiser_id:
        return snapshot
    owners = snapshot.get('advertiser_ids') or []
    if not owners:
        return {**snapshot, 'complete': False,
                'warnings': [*snapshot['warnings'], '文件未注明投放账户，已有匹配仅供核对，无法据此确认当前户未建计划。']}
    if advertiser_id not in owners:
        raise ValueError('此文件属于其他投放账户，请导入当前投放账户的计划明细。')
    rows = snapshot['plans']
    unknown = any(not row.get('advertiser_id') for row in rows)
    warnings = [*snapshot['warnings']]
    if unknown:
        warnings.append('部分行未注明投放账户，已跳过，请核对当前户的完整明细。')
    return {**snapshot, 'plans': [row for row in rows if row.get('advertiser_id') == advertiser_id],
            'advertiser_ids': [advertiser_id], 'scope': snapshot['scope'] + ' · 投放账户 ' + advertiser_id,
            'complete': snapshot['complete'] and not unknown, 'warnings': warnings}


def read_export(filename, *, allow_product_only=False):
    path=Path(filename)
    plans={}
    owners=set()
    have_header=have_authors=False
    try:
        for sheet,rows in iter_sheets(path):
            columns=None
            for line,cells in rows:
                labels={c:_header(v) for c,(v,_) in cells.items()}
                def column(names):
                    found=[c for c,name in labels.items() if name in names]
                    if len(found)>1:
                        raise ValueError(f'{sheet}第 {line} 行有重名的关系字段。')
                    return found[0] if found else None
                if any(v in COLUMNS['plan'] for v in labels.values()):
                    columns=(column(COLUMNS['plan']),column(COLUMNS['product']),column(HANDLE_HEADERS),
                             column(NICK_HEADERS),column(COLUMNS['status']),column(COLUMNS['type']),column(COLUMNS['account']))
                    have_header |= columns[1] is not None
                    have_authors |= columns[1] is not None and (columns[2] is not None or columns[3] is not None)
                    continue
                if not columns or not any(v.strip() for v,_ in cells.values()):
                    continue
                plan_col,prod_col,handle_col,nick_col,status_col,kind_col,owner_col=columns
                cell=lambda col:cells.get(col,('','text'))
                if '直播' in cell(kind_col)[0]:
                    continue
                location=f'{sheet}第 {line} 行'
                plan_ids=_ids(cell(plan_col),location+'计划 ID')
                pids=_ids(cell(prod_col),location+'商品 ID',multiple=True)
                if not plan_ids and not pids and not cell(handle_col)[0].strip() and not cell(nick_col)[0].strip():
                    continue
                if any(not ID.fullmatch(v) for v in plan_ids+pids):
                    raise ValueError(location+'的商品或计划 ID 不完整。')
                advertiser=_ids(cell(owner_col),location+'广告账户 ID')
                if advertiser and not ID.fullmatch(advertiser[0]):
                    raise ValueError(location+'的广告账户 ID 不完整。')
                owners.add(advertiser[0] if advertiser else '')
                status=_state(cell(status_col)[0]) if cell(status_col)[0].strip() else 'unreported'
                pid=plan_ids[0] if plan_ids else ''
                owner=advertiser[0] if advertiser else ''
                key=(owner,pid) if pid else (sheet,line)
                plan=plans.setdefault(key,{'plan_id':pid,'states':set(),'products':set(),'accounts':[],'relations':[],
                                           'advertiser_id':owner,'products_complete':True,'accounts_complete':True,'relations_complete':True})
                actors=_actors(cell(handle_col)[0])
                nicks=_actors(cell(nick_col)[0],nickname=True)
                if len(actors)==len(nicks)==1 and actors[0].get('handle'):
                    actors[0]['name']=nicks[0]['name']
                if not actors:
                    actors=nicks
                plan['states'].add(status)
                plan['products'].update(pids)
                plan['accounts'].extend(actors)
                if not pids:
                    plan['products_complete']=False
                if not actors:
                    plan['accounts_complete']=False
                if pids and actors and (len(pids)==1 or len(actors)==1):
                    plan['relations'].extend({'product_id':p,'account':a} for p in pids for a in actors)
                else:
                    plan['relations_complete']=False
    except csv.Error as exc:
        raise ValueError('无法读取计划关系明细，请重新导出。') from exc
    if not have_header or not (have_authors or allow_product_only):
        raise ValueError('请选择含「商品 ID、计划 ID、抖音号或抖音号名称」的已有计划明细。')
    known_owners=sorted(owners-{''})
    for plan in plans.values():
        states=plan.pop('states')
        plan['status']=(next(iter(states)) if len(states)==1 else
                        'unknown_history' if states & {'deleted','ended'} else 'current')
        plan['products']=sorted(plan['products'])
    warnings=['未建仅限本次导出的账号、日期与计划范围。新增抖音号按完整抖音号匹配；仅有昵称且未核实身份、或存在同名冲突时保留待核对。']
    if not have_authors:
        warnings.append('这份表仅列出商品与计划，尚未核实其余商品在所选抖音号下的状态。')
    if len(known_owners)>1:
        warnings.append('导入明细含多个广告账户。对于跨账户商品，请分别查询广告账户 '+'、'.join(known_owners)+' 的计划。')
    return {'plans':list(plans.values()),'complete':have_authors,'scope':'导入的计划明细 · '+path.name,'source':'plan_export',
            'advertiser_ids':known_owners,'warnings':warnings}
