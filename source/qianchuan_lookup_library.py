"""Local product lists and lookup choices. Each advertising account has its own copy."""
import json
import re
import time

from qianchuan_account_lookup import ID
from qianchuan_account_registry import load_accounts
from qianchuan_product_styles import correct_codes, enrich_catalog, observe, read_codes

CAMPAIGN_SWITCHES = {'smart_coupon', 'aigc_creative', 'commission'}
SWITCH_VALUES = ('keep', 'on', 'off')
REVIEW_SOURCES = {'web', 'api', 'dual', 'import', 'legacy'}


def _review_source(value):
    # `scan` is the existing bridge action for a real workbench read. Never
    # derive provenance from a display label, timestamps, or completeness.
    if value == 'scan':
        return 'web'
    return value if isinstance(value, str) and value in REVIEW_SOURCES else 'legacy'


def _review_sources(record):
    """Keep each observation's origin when a later read supplements the list."""
    fallback = _review_source(record.get('source'))
    for row in record['items']:
        row['source'] = _review_source(row.get('source', fallback))
        row.setdefault('source_scope', record.get('scope', ''))
    sources = {row['source'] for row in record['items']}
    record['source'] = next(iter(sources)) if len(sources) == 1 else 'mixed'
    return record


def _scope(owner):
    if owner == '':
        return 'lookup:unassigned'
    if not isinstance(owner, str) or not re.fullmatch(r'[1-9][0-9]{0,19}',owner):
        raise ValueError('无法确认清单所属投放户，请重新选择账户。')
    return 'lookup:' + owner


def _ids(values):
    if not isinstance(values, list) or any(not isinstance(v, str) or not ID.fullmatch(v) for v in values):
        raise ValueError('请使用完整的数字商品 ID。')
    return list(dict.fromkeys(values))


def lookup_payload(database, data):
    """Apply the current local exclusions even if another open window changed them."""
    key = 'shop_products' if data.get('shop_products') else 'product_ids'
    rows = data.get(key)
    if not isinstance(rows,list) or not rows:
        return data
    with database() as db:
        excluded = {row[0] for row in db.execute('SELECT id FROM qc_excluded_products')}
    kept = [row for row in rows if str(row.get('id') if isinstance(row,dict) else row) not in excluded]
    if not kept:
        raise ValueError('所选商品均已排除。请在「放大商品清单」中恢复需要查漏的商品。')
    return {**data, key:kept}


def save_review(database,result,captured_at=None,*,imported=False,supplement=False):
    owner=result.get('advertiser_id')
    if not isinstance(owner,str) or not ID.fullmatch(owner):
        return
    rows=[]
    source='import' if imported else _review_source(result.get('source'))
    for p in result.get('items',[]):
        if not isinstance(p.get('id'),str) or not ID.fullmatch(p['id']):
            return
        actors=[{'id':m['id'],'status':m['status'],'plan_ids':_ids(m['plan_ids'])}
                for m in p.get('accounts',[]) if m.get('status') in ('covered','missing','review')]
        product=p.get('product_plans') or {}
        pids=sorted(set(_ids(product.get('plan_ids',[]))) | {plan for m in actors for plan in m['plan_ids']})
        rows.append({'id':p['id'],'name':p.get('name') or p['id'],'status':p['status'],
                     'accounts':actors,'plan_ids':pids,'product_status':'listed' if pids else product.get('status','review'),
                     'source':'import' if imported else _review_source(p.get('source',source)),
                     'source_scope':p.get('source_scope',result.get('scope',''))})
        if p.get('coverage_accounts'):
            rows[-1]['coverage_accounts']=[{'id':a['id'],'status':a['status'],'plan_ids':_ids(a.get('plan_ids',[]))}
                                            for a in p['coverage_accounts'] if a.get('status') in ('covered','missing','review')]
        if isinstance(p.get('coverage_account_ids'),list) and all(isinstance(h,str) for h in p['coverage_account_ids']):
            rows[-1]['coverage_account_ids']=list(p['coverage_account_ids'])
        if p.get('action_blocked') or product.get('conflict'):
            rows[-1]['blocked']=True
    if not rows or not (imported or supplement or any(r['plan_ids'] or r['status']!='review' for r in rows)):
        return
    record={'owner':owner,'at':int(captured_at or time.time()),'scope':result.get('scope',''),'source':source,
            'accounts':[{'id':a['id'],'name':a['name']} for a in result['accounts']],'items':rows}
    scope=_scope(owner)
    key='plan_import' if imported else 'last_review'
    with database() as db:
        db.execute('BEGIN IMMEDIATE')
        prior=db.execute("SELECT value FROM qc_preferences WHERE account=? AND name=?", (scope,key)).fetchone()
        if prior:
            previous=_review_sources(json.loads(prior[0]))
            excluded={r[0] for r in db.execute('SELECT id FROM qc_excluded_products')}
            old_ids={r['id'] for r in previous['items']}-excluded
            new_ids={r['id'] for r in rows}
            if previous['at']>record['at']:
                return
            if supplement and not imported and previous['accounts']==record['accounts']:
                by_id={r['id']:{**r,'checked_at':r.get('checked_at',previous['at'])}
                       for r in previous['items'] if r['id'] not in excluded}
                by_id.update((r['id'],{**r,'checked_at':record['at']}) for r in rows)
                record['items']=list(by_id.values())
            elif (not imported and new_ids==old_ids and previous['accounts']==record['accounts'] and any(r['status']=='review' for r in rows)
                    and all(r['status']!='review' for r in previous['items'] if r['id'] in new_ids)):
                return
            elif not imported and new_ids<old_ids:
                catalog=db.execute("SELECT value FROM qc_preferences WHERE account=? AND name='catalog'",(scope,)).fetchone()
                if not catalog or {p['id'] for p in json.loads(catalog[0])['items']}-excluded!=new_ids:
                    return
        db.execute("INSERT OR REPLACE INTO qc_preferences(account,name,value) VALUES(?,?,?)",
                   (scope,key,json.dumps(_review_sources(record),ensure_ascii=False)))


def dispatch(database, action, data):
    scope = _scope(data.get('owner'))
    with database() as db:
        def read(key, name):
            row = db.execute('SELECT value FROM qc_preferences WHERE account=? AND name=?', (key, name)).fetchone()
            return json.loads(row[0]) if row else None

        def save(name, value):
            db.execute('INSERT OR REPLACE INTO qc_preferences(account,name,value) VALUES(?,?,?)',
                       (scope, name, json.dumps(value, ensure_ascii=False)))

        def exclusions():
            return [dict(row) for row in db.execute('SELECT id,name,product_code FROM qc_excluded_products ORDER BY id')]

        def catalog_reply(value):
            value = enrich_catalog(db, value)
            if data.get('include_exclusions') is True:
                return {**value, 'excluded_products': exclusions()}
            return value

        if action == 'codes':
            return {'styles':read_codes(db, _ids(data.get('product_ids')))}
        if action == 'correct_codes':
            return {'styles':correct_codes(db, data.get('changes'))}
        if action == 'campaign_switches':
            changes=data.get('changes')
            stamp=data.get('selected_at')
            if not data.get('owner'):
                raise ValueError('请先选定要记住设置的投放户。')
            if (not isinstance(changes,dict) or not changes or not changes.keys()<=CAMPAIGN_SWITCHES
                    or any(value not in SWITCH_VALUES for value in changes.values())):
                raise ValueError('请选择智能优惠券、AIGC 动态创意或含达人佣金出价的有效选项。')
            if stamp is not None and (type(stamp) is not int or not 0 < stamp < 2**53):
                raise ValueError('无法核实本次投放设置的选择顺序。')
            db.execute('BEGIN IMMEDIATE')
            prior=read(scope,'campaign_switches')
            clocks=read(scope,'campaign_switch_times') or {}
            if prior is None or data.get('if_absent') is not True:
                if stamp is None:stamp=max(time.time_ns()//1000,max(clocks.values(),default=0)+1)
                applied={k:v for k,v in changes.items() if stamp>=clocks.get(k,0)}
                if applied:
                    prior={**(prior or {}),**applied}
                    clocks.update(dict.fromkeys(applied,stamp))
                    save('campaign_switches',prior)
                    save('campaign_switch_times',clocks)
            return {'campaign_switches':prior or {},'campaign_revision':max(clocks.values(),default=0)}
        if action == 'load':
            others = db.execute("""SELECT account, json_extract(value,'$.label'), json_extract(value,'$.updated_at'),
                                          json_array_length(value,'$.items') FROM qc_preferences
                                   WHERE name='catalog' AND account LIKE 'lookup:%' AND account!=?
                                   ORDER BY 3 DESC""", (scope,))
            recent=read(scope,'last_review')
            if not recent and not data.get('owner'):
                last=db.execute("""SELECT value FROM qc_preferences WHERE name='last_review' AND account LIKE 'lookup:%'
                                   ORDER BY json_extract(value,'$.at') DESC LIMIT 1""").fetchone()
                recent=json.loads(last[0]) if last else None
            return dict(catalog=enrich_catalog(db, read(scope, 'catalog')), authors=read(scope, 'authors'), excluded_products=exclusions(),
                        last_review=recent, plan_import=read(scope,'plan_import'),
                        campaign_switches=read(scope,'campaign_switches') or {},
                        campaign_revision=max((read(scope,'campaign_switch_times') or {}).values(),default=0),
                        product_ids=read(scope, 'product_ids') or [],
                        other_lists=[dict(owner='' if k=='lookup:unassigned' else k[7:],label=label,updated_at=t,count=n)
                                     for k,label,t,n in others if n])
        if action in ('exclude', 'restore'):
            ids = _ids(data.get('product_ids'))
            if not ids:
                raise ValueError('请勾选商品或粘贴商品 ID。')
            db.execute('BEGIN IMMEDIATE')
            if action == 'exclude':
                catalog = read(scope, 'catalog') or {}
                rows = {row['id']: row for row in catalog.get('items', [])}
                changes = db.executemany('INSERT OR IGNORE INTO qc_excluded_products VALUES(?,?,?)',
                    ((pid, rows.get(pid, {}).get('name', ''), rows.get(pid, {}).get('product_code', '')) for pid in ids))
            else:
                changes = db.executemany('DELETE FROM qc_excluded_products WHERE id=?', ((pid,) for pid in ids))
            return dict(excluded_products=exclusions(), changed=changes.rowcount)
        if action == 'authors':
            values=data.get('authors')
            allowed={a['id'] for a in load_accounts(database,data.get('owner'),connection=db)}
            if not isinstance(values,list) or any(not isinstance(v,str) or v not in allowed for v in values):
                raise ValueError('请选择本店可核对的抖音号。')
            save('authors', list(dict.fromkeys(values)))
        elif action == 'product_ids':
            save('product_ids', _ids(data.get('product_ids')))
        elif action in ('catalog', 'reuse'):
            seed=action=='catalog' and data.get('if_absent') is True
            db.execute('BEGIN IMMEDIATE')
            if seed:
                existing=read(scope,'catalog')
                if existing is not None:
                    return catalog_reply(existing)
            if action == 'reuse':
                catalog = read(_scope(data.get('from_owner')), 'catalog')
                if not catalog:
                    raise ValueError('这份清单已不可用，请重新选择。')
            else:
                rows, label = data.get('items'), data.get('label')
                if not isinstance(rows, list) or not isinstance(label,str) or not label.strip():
                    raise ValueError('未取得完整的商品清单。')
                items = {}
                for row in rows:
                    if not isinstance(row,dict) or not isinstance(row.get('id'),str) or not ID.fullmatch(row['id']):
                        raise ValueError('商品清单里有无法识别的 ID，上次清单已保留。')
                    items[row['id']] = {key:row[key] for key in ('id','name','product_code','product_code_issue')
                                        if isinstance(row.get(key),str)}
                now=int(time.time())
                captured=data.get('captured_at',now)
                if type(captured) is not int or not 0 < captured <= now:
                    raise ValueError('无法确认商品清单的读取时间。')
                catalog = dict(items=list(items.values()), label=label, updated_at=captured)
            observe(db,catalog['items'])
            save('catalog',catalog)
            if not seed:
                save('product_ids',[])
            return catalog_reply(catalog)
        else:
            raise ValueError('无法识别这项清单操作。')
        return {}
