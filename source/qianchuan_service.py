"""Store-level reconciliation and confirmed operations for Qianchuan product campaigns."""
from __future__ import annotations

import json
import math
import re
import sqlite3
import threading
import time
import uuid
from contextlib import contextmanager
from decimal import Decimal, InvalidOperation
from datetime import datetime, timedelta, timezone

from qianchuan_read import QianchuanRead
from qianchuan_plan_groups import group_plan_name, plan_groups, validate_independent
from qianchuan_creation_claims import (confirm_api_creation, release_api_creation, reserve_api_creation,
                                       unresolved_products, verified_api_handles, workbench_conflicts)
from qianchuan_product_roster import api_product_roster, candidate_eligibility
from qianchuan_write import QianchuanWrite, WriteRejected, delivery_schedule
from doudian_catalog import DoudianCatalog


PLAN_ACTION_REASON={
    'skip':'所选抖音号均已在该商品的计划中',
    'repair':'该商品已有一个店铺号投放，请在原投放户的「处理补号」中添加缺少的抖音号',
    'review':'商品与所选抖音号的计划关系尚未读全',
}


def identifier(value):
    value = str(value).strip()
    if not re.fullmatch(r'[1-9][0-9]{0,19}', value):
        raise ValueError('账户、商品和计划 ID 须为完整的数字文本。')
    return value


def identifiers(values):
    if not isinstance(values, list):
        raise ValueError('请选择明细后再继续。')
    return list(dict.fromkeys(identifier(value) for value in values))


def amount(value, label):
    try:
        parsed = Decimal(str(value))
        if not parsed.is_finite() or parsed <= 0 or parsed != parsed.quantize(Decimal('.01')):
            raise ValueError
        return float(parsed)
    except (InvalidOperation, ValueError, OverflowError):
        raise ValueError(label + '须为正数，最多保留两位小数。') from None


def full(result, label):
    if not result['complete']:
        raise ValueError(label + '未读全。' + ' '.join(result.get('warnings', [])))
    return result['items']


class QianchuanService:
    def __init__(self, root, reader=QianchuanRead, writer=QianchuanWrite, clock=time.time):
        self.db_path = root / 'qianchuan.sqlite3'
        self.reader, self.writer, self.clock = reader, writer, clock
        self.lock = threading.RLock()
        self.clients = {}
        self.primary = ''
        self._connection_token = ''
        self.shop = None
        self.sheet = {}
        self.preview = None
        self.latest = {}
        self.initialized = False

    @contextmanager
    def database(self):
        db = sqlite3.connect(self.db_path, timeout=12)
        db.row_factory = sqlite3.Row
        if not self.initialized:
            db.executescript('''
              CREATE TABLE IF NOT EXISTS qc_creations (
                account TEXT, product TEXT, name TEXT NOT NULL, plan TEXT, stage TEXT NOT NULL,
                pause INTEGER NOT NULL, PRIMARY KEY(account,product));
              CREATE TABLE IF NOT EXISTS qc_creation_history (
                account TEXT, product TEXT, name TEXT NOT NULL, plan TEXT NOT NULL, stage TEXT NOT NULL,
                pause INTEGER NOT NULL, PRIMARY KEY(account,product,plan));
              CREATE TABLE IF NOT EXISTS qc_api_plan_groups (
                account TEXT NOT NULL, product TEXT NOT NULL, actors TEXT NOT NULL, name TEXT NOT NULL,
                plan TEXT, stage TEXT NOT NULL, pause INTEGER NOT NULL, PRIMARY KEY(account,product,actors));
              CREATE TABLE IF NOT EXISTS qc_api_creation_scopes (
                account TEXT NOT NULL,product TEXT NOT NULL,actors TEXT NOT NULL,name TEXT NOT NULL,
                plan TEXT NOT NULL,handles TEXT NOT NULL,PRIMARY KEY(account,product,actors,name,plan));
              CREATE TABLE IF NOT EXISTS qc_roi (
                account TEXT, plan TEXT, changed REAL NOT NULL, seen REAL, PRIMARY KEY(account,plan));
              CREATE TABLE IF NOT EXISTS qc_preferences (
                account TEXT, name TEXT, value TEXT NOT NULL, PRIMARY KEY(account,name));
              CREATE TABLE IF NOT EXISTS qc_excluded_products (
                id TEXT PRIMARY KEY, name TEXT NOT NULL, product_code TEXT NOT NULL);
              CREATE TABLE IF NOT EXISTS qc_product_styles (
                product TEXT PRIMARY KEY, code TEXT NOT NULL DEFAULT '', issue TEXT NOT NULL DEFAULT '',
                checked_at INTEGER NOT NULL DEFAULT 0, correction TEXT NOT NULL DEFAULT '');
              CREATE TABLE IF NOT EXISTS qc_workbench_roi (
                plan TEXT PRIMARY KEY, changed REAL NOT NULL);
              CREATE TABLE IF NOT EXISTS qc_workbench_receipts (
                account TEXT NOT NULL, product TEXT NOT NULL, name TEXT PRIMARY KEY,
                authors TEXT NOT NULL, created REAL NOT NULL, plan TEXT,
                stage TEXT NOT NULL, message TEXT NOT NULL, UNIQUE(account,plan));
              CREATE TABLE IF NOT EXISTS qc_workbench_batches (
                batch TEXT PRIMARY KEY,account TEXT NOT NULL,config TEXT NOT NULL,
                created REAL NOT NULL,started INTEGER NOT NULL);
              CREATE TABLE IF NOT EXISTS qc_workbench_batch_items (
                batch TEXT NOT NULL,position INTEGER NOT NULL,account TEXT NOT NULL,product TEXT NOT NULL,
                name TEXT PRIMARY KEY NOT NULL,stage TEXT NOT NULL,plan TEXT NOT NULL,message TEXT NOT NULL);
              CREATE INDEX IF NOT EXISTS qc_workbench_batch_product ON qc_workbench_batch_items(account,product,stage);
              CREATE TABLE IF NOT EXISTS qc_workbench_plan_names(
                tracking TEXT PRIMARY KEY, display TEXT NOT NULL, submitted REAL, official_id TEXT);
              CREATE TABLE IF NOT EXISTS qc_workbench_preflight(
                tracking TEXT PRIMARY KEY, proof TEXT NOT NULL);
              CREATE TABLE IF NOT EXISTS qc_workbench_item_progress(
                tracking TEXT PRIMARY KEY, batch TEXT NOT NULL, retried INTEGER NOT NULL DEFAULT 0,
                halted INTEGER NOT NULL DEFAULT 0);
              CREATE TABLE IF NOT EXISTS qc_existing_edits (
                ticket TEXT PRIMARY KEY,advertiser TEXT NOT NULL,product TEXT NOT NULL,target TEXT NOT NULL,
                request TEXT NOT NULL,proof TEXT NOT NULL,stage TEXT NOT NULL,message TEXT NOT NULL);
              CREATE UNIQUE INDEX IF NOT EXISTS qc_existing_inflight ON qc_existing_edits(advertiser,product,target)
                WHERE stage IN ('sending','unknown');
            ''')
            try:
                with db:
                    # Detect the legacy unique product key after taking the write lock. Another
                    # process may have finished migrating while this connection was opening.
                    db.execute('BEGIN IMMEDIATE')
                    keys=[r['name'] for r in db.execute('PRAGMA table_info(qc_workbench_batch_items)') if r['pk']]
                    if keys==['batch','product']:
                        db.execute('ALTER TABLE qc_workbench_batch_items RENAME TO qc_workbench_batch_items_before_groups')
                        db.execute("""CREATE TABLE qc_workbench_batch_items (
                            batch TEXT NOT NULL,position INTEGER NOT NULL,account TEXT NOT NULL,product TEXT NOT NULL,
                            name TEXT PRIMARY KEY NOT NULL,stage TEXT NOT NULL,plan TEXT NOT NULL,message TEXT NOT NULL)""")
                        db.execute("""INSERT INTO qc_workbench_batch_items(batch,position,account,product,name,stage,plan,message)
                            SELECT batch,position,account,product,name,stage,plan,message FROM qc_workbench_batch_items_before_groups""")
                        db.execute('DROP TABLE qc_workbench_batch_items_before_groups')
                    elif keys!=['name']:
                        raise sqlite3.DatabaseError('批次数据表结构无法识别，未变更原记录。')
                    db.execute('CREATE INDEX IF NOT EXISTS qc_workbench_batch_product ON qc_workbench_batch_items(account,product,stage)')
                    db.execute('CREATE INDEX IF NOT EXISTS qc_workbench_batch_order ON qc_workbench_batch_items(batch,position)')
                    db.execute("""CREATE TABLE IF NOT EXISTS qc_workbench_item_groups (
                        tracking TEXT PRIMARY KEY,targets TEXT NOT NULL,handles TEXT NOT NULL,kind TEXT NOT NULL,
                        separate_group INTEGER NOT NULL,ordinal INTEGER NOT NULL,base_name TEXT)""")
            except BaseException:
                db.close()
                raise
            self.initialized = True
        try:
            with db:
                yield db
        finally:
            db.close()

    def dispatch(self, action, payload):
        with self.lock:
            if action in ('manual_roi_status', 'manual_roi_record'):
                return self.workbench_roi(payload, record=action == 'manual_roi_record')
            if action == 'status':
                return {'connected':bool(self.clients),'advertiser_id':self.primary,
                        'shop_catalog_enabled':self.shop is not None,
                        'palette':self._preference('', 'palette') or 'orange',
                        'template':self._preference(self.primary, 'template') if self.primary else None,
                        'compare_ids':[key for key in self.clients if key != self.primary]}
            if action == 'save_palette':
                palette = payload.get('palette')
                if palette not in ('orange', 'blue'):
                    raise ValueError('请选择暖橙或亮蓝。')
                self._save_preference('', 'palette', palette)
                return {'palette':palette}
            if action == 'connect':
                return self.connect(payload)
            if not self.clients:
                raise ValueError('请先连接已授权的千川账户。')
            expected = payload.get('expected_advertiser_id')
            if expected is not None and identifier(expected) != self.primary:
                raise ValueError('当前投放账户已经切换，请在新账户重新核对后再操作。')
            if action == 'lookup_plans':
                from qianchuan_account_lookup import authorized_lookup
                from qianchuan_account_registry import accounts_for_handles
                from qianchuan_lookup_library import lookup_payload
                return authorized_lookup(self.clients[self.primary],lookup_payload(self.database,payload),
                                         fresh=payload.get('fresh_details') is True,
                                         universe=accounts_for_handles(self.database,self.primary,payload.get('account_ids') or []))
            if action == 'product_roster':
                return api_product_roster(self.clients[self.primary],payload.get('product_id'),expected)
            handlers = {'scan':self.scan,'accounts':self.accounts,'preview':self.build_preview,
                        'publish':self.publish,'roi_preview':self.roi_preview,'roi_apply':self.roi_apply,
                        'pause_retry':self.pause_retry,'save_template':self.save_template}
            if action not in handlers:
                raise ValueError('未知的千川操作。')
            return handlers[action](payload)

    def connect(self, data):
        aid = identifier(data.get('advertiser_id'))
        token = str(data.get('token') or '').strip()
        if not token:
            raise ValueError('请输入已授权的 Access Token。')
        peers = identifiers(data.get('compare_ids', []))
        clients = {}
        for key in dict.fromkeys([aid, *peers]):
            client = self.reader(token, key)
            client.validate()
            if key == aid and data.get('verify_account_access') is True:
                client.validate_account_access()
            clients[key] = client
        shop = None
        if data.get('shop_credentials'):
            creds = data['shop_credentials']
            shop = DoudianCatalog(creds.get('app_key'),creds.get('app_secret'),creds.get('token'))
        template = self._preference(aid, 'template')
        self.clients, self.primary, self.shop = clients, aid, shop
        self._connection_token = token
        self.sheet, self.latest, self.preview = {}, {}, None
        return {'advertiser_id':aid,'compare_ids':[key for key in clients if key != aid],
                'template':template,
                'shop_catalog_enabled':self.shop is not None}

    def disconnect_if_token(self, token):
        with self.lock:
            if not token or token != self._connection_token:
                return False
            self.clients, self.primary, self.shop = {}, '', None
            self._connection_token = ''
            self.sheet, self.latest, self.preview = {}, {}, None
            return True

    def replace_connection_token(self, previous, renewed):
        with self.lock:
            if not self.clients or self._connection_token != previous:
                return False
            self.clients = {key: self.reader(renewed, key) for key in self.clients}
            self._connection_token = renewed
            return True

    def _preference(self, account, name):
        with self.database() as db:
            row = db.execute('SELECT value FROM qc_preferences WHERE account=? AND name=?',
                             (account,name)).fetchone()
        return json.loads(row['value']) if row else None

    def _save_preference(self, account, name, value):
        with self.database() as db:
            db.execute('INSERT OR REPLACE INTO qc_preferences VALUES (?,?,?)',
                       (account,name,json.dumps(value,ensure_ascii=False)))

    def save_template(self, data):
        template = {key:data.get(key) is True for key in ('include_videos','pause_when_empty','commission','aigc')}
        for key, label in [('budget','预算'),('roi','ROI')]:
            value = data.get(key)
            template[key] = ''
            if value not in (None,''):
                amount(value,label)
                template[key] = format(Decimal(str(value)), 'f')
        template['timing'] = 'range' if data.get('timing') == 'range' else 'long'
        for key in ('start_date','end_date'):
            value = data.get(key) or ''
            if value and (not isinstance(value,str) or not re.fullmatch(r'[0-9]{4}-[0-9]{2}-[0-9]{2}',value)):
                raise ValueError('请输入有效的投放日期。')
            template[key] = value if template['timing'] == 'range' else ''
        template['account_ids'] = identifiers(data.get('account_ids',[]))
        template['independent_account_ids']=validate_independent(template['account_ids'],data.get('independent_account_ids',[]))
        self._save_preference(self.primary, 'template', template)
        return {'template':template}

    def workbench_roi(self, data, record=False):
        plan = identifier(data.get('plan_id'))
        now = self.clock()
        with self.database() as db:
            db.execute('BEGIN IMMEDIATE')
            row = db.execute('SELECT changed FROM qc_workbench_roi WHERE plan=?',(plan,)).fetchone()
            changed = float(row['changed']) if row else 0
            if record and (not changed or changed + 3600 <= now):
                changed = now
                db.execute('INSERT OR REPLACE INTO qc_workbench_roi VALUES (?,?)',(plan,changed))
        unlock = changed + 3600 if changed else 0
        return {'plan_id':plan,'changed_at':changed,'unlock_at':unlock,
                'remaining_seconds':max(0,math.ceil(unlock-now))}

    def _creations(self):
        with self.database() as db:
            return {row['product']:dict(row) for row in db.execute(
                'SELECT * FROM qc_creations WHERE account=?',(self.primary,))}

    def _remember_plans(self, plans):
        """Recover IDs from unique official rows for the generated submission names."""
        by_name={}
        for plan in plans:
            by_name.setdefault(plan['name'],[]).append(plan)
        with self.database() as db:
            db.execute('BEGIN IMMEDIATE')
            for matches in by_name.values():
                if len(matches)!=1:
                    continue
                plan=matches[0]
                products=plan.get('products')
                if not products or len(products)!=1:
                    continue
                pid=products[0]
                confirm_api_creation(db,self.primary,pid,plan['name'],plan['id'],from_inventory=True)
                if plan.get('detail_complete') and plan.get('accounts'):
                    actors=json.dumps(sorted(plan['accounts']))
                    confirm_api_creation(db,self.primary,pid,plan['name'],plan['id'],actors,from_inventory=True)

    def _catalog_sources(self):
        primary = self.clients[self.primary]
        catalog = primary.catalog()
        candidates = {item['id']:item for item in catalog['items']}
        shop_items={s['id']:s for s in self.shop.catalog()} if self.shop else self.sheet or candidates
        return catalog,candidates,shop_items

    def _inventory_sources(self, query):
        catalog,candidates,shop_items=self._catalog_sources()
        results = {aid:client.plans(**query) for aid,client in self.clients.items()}
        return catalog,candidates,results,shop_items

    def _inventory(self, selected=None, lookup_handles=None, *, group_ids=None, sources=None):
        query={'lookup_products':sorted(selected)} if group_ids or lookup_handles else {}
        catalog,candidates,results,shop_items=sources or self._inventory_sources(query)
        actions={}
        if lookup_handles or group_ids:
            from qianchuan_account_lookup import authorized_id_lookup, authorized_lookup, plan_action
            from qianchuan_account_registry import accounts_for_handles
            for aid,client in self.clients.items():
                if group_ids:
                    review=authorized_id_lookup(client,selected,group_ids,results[aid])
                else:
                    review=authorized_lookup(client,{'product_ids':sorted(selected),'account_ids':lookup_handles},batch=results[aid],
                                             universe=accounts_for_handles(self.database,self.primary,lookup_handles))
                actions[aid]={r['id']:plan_action(r,separate_group=bool(group_ids)) for r in review['items']}
        warnings = list(catalog.get('warnings', []))
        by_product = {}
        plan_lists_complete = True
        unknown_shop = set()
        for aid, result in results.items():
            warnings.extend(f'{aid} · {msg}' for msg in result.get('warnings', []))
            plan_lists_complete &= result['complete']
            for plan in result['items']:
                if plan.get('status') in ('DELETE', 'DELETED'):
                    continue
                if plan.get('whole_shop'):
                    unknown_shop.add(aid)
                for pid in plan['products']:
                    by_product.setdefault(pid, []).append((aid,plan))
        primary_result = results[self.primary]
        primary_plans = [p for p in primary_result['items'] if p.get('status') not in ('DELETE', 'DELETED')]
        deleted = [p['id'] for p in primary_result.get('deleted_items', [])]
        deleted.extend(p['id'] for p in primary_result['items'] if p.get('status') in ('DELETE', 'DELETED'))
        present = {p['id'] for p in primary_plans}
        if deleted:
            with self.database() as db:
                deleted_keys=[(self.primary,pid) for pid in deleted if pid not in present]
                db.executemany('DELETE FROM qc_creations WHERE account=? AND plan=?',deleted_keys)
                db.executemany('DELETE FROM qc_api_plan_groups WHERE account=? AND plan=?',deleted_keys)
        self._remember_plans(primary_plans)
        local = self._creations()
        items = []
        with self.database() as db:
            saved_groups=[dict(r) for r in db.execute('SELECT * FROM qc_api_plan_groups WHERE account=?',(self.primary,))]
        receipts_by_product={}
        for saved in saved_groups:
            receipts_by_product.setdefault(saved['product'],[]).append(saved)
        for pid, item in shop_items.items():
            if selected is not None and pid not in selected:
                continue
            plans = by_product.get(pid, [])
            evidence = [pair for _,plan in plans for pair in plan.get('coverage',[]) if pair['product_id']==pid]
            decisions={rows.get(pid,'review') for rows in actions.values()}
            rec=local.get(pid)
            other_plan=(rec['plan'] if decisions=={'new'} and rec and rec['stage'] in ('created','paused')
                        and any(aid==self.primary and plan['id']==rec['plan'] for aid,plan in plans) else None)
            status, reason = 'missing', '所查账户未见该商品的商品计划'
            blocked_action=next((action for action in PLAN_ACTION_REASON if action in decisions),None)
            if blocked_action:
                status='review' if blocked_action=='review' else 'covered'
                reason=PLAN_ACTION_REASON[blocked_action]
            elif not actions and any(pair.get('mall') is True for pair in evidence):
                status,reason = 'covered','已有覆盖商城的计划（含暂停计划）'
            elif rec and not other_plan:
                status = 'covered' if rec['plan'] else 'review'
                reason = {'pending':'上次创建回执待核实，请核对后台计划','pending_named':'上次创建回执待核实，请按商品 ID 和计划名核对官方记录',
                          'pause_pending':'计划已建，暂停待完成','paused':'已建，因无可选主页视频已暂停'
                          }.get(rec['stage'],'本工具已创建计划')
                if rec['plan'] and not plans and results[self.primary]['complete']:
                    status,reason = 'review','已记录计划 ID，当前查询未返回该计划，请核实后台状态'
            elif not actions and plans:
                status,reason = 'review','已存在商品计划，需核对商城资格、账号或全域占用'
            elif not catalog['complete'] or (not actions and not plan_lists_complete):
                status,reason = 'review','商品或计划列表未读全'
            elif pid not in candidates:
                status,reason = 'review','店铺在售清单内，当前广告账户未返回可选商品'
            elif (candidates[pid].get('eligible') is False or candidates[pid].get('reasons')
                  or candidates[pid].get('stock') == 0):
                status,reason = 'review','商品库存为零或平台返回了商品不可投原因'
            elif candidates[pid].get('channel_id') not in (None,'','0',0) or candidates[pid].get('is_channel'):
                status,reason = 'review','渠道商品需核对主品和投放账号'
            elif not actions and unknown_shop:
                status,reason = 'review','存在全店托管计划，需核对该商品实际覆盖'
            elif actions:
                reason='已按商品 ID 核实所选抖音号均未建计划'
            else:
                for aid, result in results.items():
                    if result.get('history_complete') is True:
                        continue
                    # A reporting window alone cannot establish that a paused or older plan is absent.
                    try:
                        bound = self.clients[aid].accounts(pid)
                    except (RuntimeError,ValueError) as exc:
                        status,reason = 'review', f'{aid} 商品占用读取失败。{exc}'
                        break
                    known = [a for a in bound['items'] if a.get('authorized') is not False]
                    if not bound['complete'] or not known or any(a.get('occupied') is not False or a.get('limited') is True
                                                               or a.get('reasons') for a in known):
                        status,reason = 'review', f'{aid} 当前计划占用不为空或无法核实'
                        break
                if status == 'missing':
                    reason='在所查广告账户内未发现计划或已授权抖音号占用'
            ids = [p['id'] for _,p in plans]
            if pid in local and local[pid]['plan'] and local[pid]['plan'] not in ids:
                ids.append(local[pid]['plan'])
            items.append({'id':pid,'name':item.get('name') or pid,'status':status,'reason':reason,'plan_ids':list(dict.fromkeys(ids))})
            if other_plan:
                items[-1]['verified_other_plan']=other_plan
            for recorded in receipts_by_product.get(pid,[]):
                if group_ids and set(group_ids).isdisjoint(json.loads(recorded['actors'])):
                    continue
                if recorded['plan'] and recorded['plan'] not in items[-1]['plan_ids']:
                    items[-1]['plan_ids'].append(recorded['plan'])
                if items[-1]['status']=='missing':
                    items[-1].update(status='covered' if recorded['plan'] else 'review',
                                     reason='所选抖音号已有本机创建回执' if recorded['plan'] else '所选抖音号的上次提交待核实')
        pending = {r['plan']:r for r in [*local.values(),*saved_groups] if r['stage']=='pause_pending' and r['plan']}
        shown = []
        for plan in ([] if group_ids else primary_plans):
            shown.append(self._plan_row(plan, pending))
        seen = {p['id'] for p in shown}
        for plan_id, rec in pending.items():
            if plan_id not in seen:
                shown.append({'id':plan_id,'name':rec['name'],'status':'暂停待处理','pause_pending':True,
                              'roi':None,'budget':None,'remaining_seconds':0,'unlock_at':0})
        self.latest = {item['id']:item for item in items}
        source = '抖店接口在售商品' if self.shop else '导入的抖店在售清单' if self.sheet else '千川候选商品'
        scope = source + f' · 主投账户 {self.primary} · 已核对 {len(results)} 个账户'
        return {'items':items,'plans':shown,'warnings':list(dict.fromkeys(warnings)),'scope':scope}

    def _plan_row(self, plan, pending):
        row = dict(plan)
        if not row.get('roi'):
            unlock = 0
        else:
            with self.database() as db:
                db.execute('BEGIN IMMEDIATE')
                changed = self._observe_roi(db, row)
                bound = max(changed,self._modified_at(row))
                unlock = bound + 3600 if bound else 0
        row.update(remaining_seconds=max(0,math.ceil(unlock-self.clock())),unlock_at=unlock,
                   pause_pending=row['id'] in pending)
        return row

    def scan(self, data):
        if 'shop_products' in data:
            self.sheet = {identifier(item['id']):{'id':identifier(item['id']),'name':str(item.get('name') or item['id'])}
                          for item in data['shop_products']}
        return self._inventory()

    def accounts(self, data):
        union = {}
        for pid in identifiers(data.get('product_ids')):
            for acc in full(self.clients[self.primary].accounts(pid),'可投抖音号'):
                if candidate_eligibility(acc) is not True:
                    continue
                row = union.setdefault(acc['id'],{'id':acc['id'],'name':acc['name'],'eligible':[],'mall':False})
                if acc.get('show_id'):
                    handle=str(acc['show_id']).strip()
                    row['show_id']=handle if row.get('show_id',handle)==handle else ''
                row['eligible'].append(pid)
                row['mall'] |= acc.get('mall') is True
        return {'items':list(union.values())}

    def _build_row(self, item, accounts, options):
        row = dict(id=item['id'],name=item['name'],action='skip',reason=item['reason'],accounts=accounts,videos=0)
        if item['status'] != 'missing':
            return row, {}
        client, pid = self.clients[self.primary], item['id']
        with self.database() as db:
            if pid in unresolved_products(db,self.primary):
                row['reason']='同商品已有待核实的提交回执，核对原回执后再处理其他分组'
                return row,{}
        candidates=options.get('candidate_roster')
        if candidates is None:
            candidates=full(client.accounts(pid),'可投抖音号')
        by_id={}
        for candidate in candidates:
            by_id.setdefault(candidate['id'],[]).append(candidate)
        eligible={aid:records[0] for aid,records in by_id.items() if len(records)==1 and candidate_eligibility(records[0]) is True}
        for aid in accounts:
            if aid in eligible:
                continue
            records=by_id.get(aid,[])
            label=options.get('handle_by_id',{}).get(aid,aid)
            if len(records)!=1:
                row['reason']=f'{label} · 千川返回本商品对应的账号记录 {len(records)} 条，请重新核对选号'
            else:
                person=records[0]
                reasons=[text for flag,text in ((person.get('authorized') is False,'未获授权'),(person.get('occupied') is True,'已有投放占用'),
                         (person.get('limited') is True,'有投放限制')) if flag]
                reasons+=list(map(str,person.get('reasons') or []))
                row['reason']=(person.get('show_id') or label)+' · '+('、'.join(reasons) or
                              ('千川标记本款不可投' if person.get('eligible') is False else '千川尚未确认本款可投资格'))
            return row,{}
        if not any(eligible[a].get('mall') is True for a in accounts):
            row['reason']='本组抖音号均未获得本款的商城可投资格' if all(eligible[a].get('mall') is False for a in accounts) else '千川尚未确认本组抖音号的商城可投资格'
            return row, {}
        row['public_handles']=verified_api_handles(candidates,accounts)
        expected=options.get('lookup_handles') or []
        if expected and [h.casefold() for h in row['public_handles']]!=[h.casefold() for h in expected]:
            row['reason']='本款授权列表中的公开抖音号与所选账号未能唯一对应，请核对选号'
            return row,{}
        with self.database() as db:
            if workbench_conflicts(db,self.primary,pid,row['public_handles']):
                row['reason']='网页登录已登记同款相关抖音号的发布，请先核对该批回执'
                return row, {}
        videos = {}
        if options['include_videos'] or options['pause_when_empty']:
            for aid in accounts:
                batch = full(client.videos(pid, aid),'主页视频')
                videos[aid]=list(dict.fromkeys(identifier(v['id']) for v in batch))
        count = sum(map(len,videos.values()))
        pause = options['pause_when_empty'] and count == 0
        row.update(videos=count,action='pause' if pause else 'active',
                   reason='所选号均无该商品的可选主页视频' if pause else '建后保持开启')
        return row, videos if options['include_videos'] else {}

    def _ticket(self, kind, state):
        key = uuid.uuid4().hex
        self.preview = (key,kind,state)
        return key

    def _consume(self, data, kind):
        ticket = self.preview
        if not ticket or (ticket[0],ticket[1]) != (data.get('preview_id'),kind):
            raise ValueError('预览已失效，请重新预览。')
        self.preview = None
        return ticket[2]

    def _planning_inventory(self, targets, options):
        products={pid for pid,_,_ in targets}
        if not options['grouped']:
            self._inventory(products,options.get('lookup_handles'))
            return {(pid,tuple(actors)):self.latest[pid] for pid,_,actors in targets if pid in self.latest}
        sources=self._inventory_sources({'lookup_products':sorted(products)})
        by_group={}
        for pid,_,actors in targets:
            by_group.setdefault(tuple(actors),set()).add(pid)
        rows={}
        for actors,group_products in by_group.items():
            result=self._inventory(group_products,group_ids=actors,sources=sources)
            rows.update({(r['id'],actors):r for r in result['items']})
        return rows

    def _row_options(self, options, actors):
        handles=options.get('handle_by_id',{})
        return dict(options,lookup_handles=[handles[a] for a in actors] if handles else [])

    def build_preview(self, data):
        pids, aids = identifiers(data.get('product_ids')), identifiers(data.get('account_ids'))
        if not pids or not 1 <= len(aids) <= 30:
            raise ValueError('请选择商品及 1 至 30 个已授权抖音号。')
        options = {key:data.get(key,False) is True for key in ('commission','aigc','include_videos','pause_when_empty')}
        independent=validate_independent(aids,data.get('independent_account_ids',[]))
        options['grouped']=bool(independent)
        if 'lookup_handles' in data:
            from qianchuan_account_lookup import inputs
            from qianchuan_account_registry import load_accounts
            handles=data['lookup_handles']
            _,checked=inputs({'product_ids':pids,'account_ids':handles},universe=load_accounts(self.database,self.primary))
            if len(handles)!=len(aids) or len(checked)!=len(aids):
                raise ValueError('计划核对的抖音号与所选授权账号数量不一致。')
            options['lookup_handles']=list(handles)
            options['handle_by_id']=dict(zip(aids,handles))
        options.update(roi=amount(data.get('roi'),'ROI'),budget=amount(data.get('budget'),'预算'))
        for key in ('start_date','end_date'):
            if data.get(key):
                options[key]=data[key]
        delivery_schedule(options)
        names={}
        if 'naming' in data:
            from qianchuan_plan_names import preview_names
            names={r['product_id']:r for r in preview_names(data['naming'])['rows']}
            if set(names)!=set(pids):
                raise ValueError('名称预览与所选商品不一致，请重新核对。')
        per_product=data.get('product_target_accounts',{})
        if not isinstance(per_product,dict) or any(pid not in pids for pid in per_product):
            raise ValueError('各款的目标账号与本批商品不一致。')
        targets=[]
        for pid in pids:
            actors=validate_independent(aids,per_product[pid]) if pid in per_product else aids
            if not actors:
                continue
            targets.extend((pid,kind,members) for kind,members in plan_groups(actors,independent))
        if not targets:
            raise ValueError('这些商品本次需创建的抖音号都已取消勾选。')
        with self.database() as db:
            held=unresolved_products(db,self.primary)
        available=[t for t in targets if t[0] not in held]
        inventory=self._planning_inventory(available,options) if available else {}
        rows, materials = [], {}
        rosters={}
        for pid,kind,actors in targets:
            key=pid,tuple(actors)
            item=inventory.get(key,dict(id=pid,name=pid,status='review',reason='商品已不在当前清单'))
            if pid in held:
                item={**item,'status':'review','reason':'同商品已有待核实的提交回执，核对原回执后再处理其他分组'}
            row_options=self._row_options(options,actors)
            try:
                if options['grouped'] and item['status']=='missing':
                    if pid not in rosters:
                        try:
                            rosters[pid]=self.clients[self.primary].accounts(pid)
                        except (OSError,ValueError,RuntimeError) as exc:
                            rosters[pid]={'complete':False,'warnings':[str(exc)]}
                    row_options['candidate_roster']=full(rosters[pid],'可投抖音号')
                row,vids=self._build_row(item,actors,row_options)
            except (OSError,ValueError,RuntimeError) as exc:
                row,vids=dict(id=pid,name=item['name'],action='skip',reason=str(exc),accounts=actors,videos=0),{}
            row['group_kind']=kind
            labels={a['id']:str(a.get('show_id') or a['id']) for a in row_options.get('candidate_roster',[])}
            row['account_labels']=[options.get('handle_by_id',{}).get(a) or labels.get(a,a) for a in actors]
            if pid in names:
                try:
                    row['plan_name']=group_plan_name(names[pid]['plan_name'],actors,kind,display=row['account_labels'][0])
                except ValueError as exc:
                    row.update(action='skip',reason=str(exc))
                if names[pid]['status']!='ready':
                    row.update(action='skip',reason=names[pid]['reason'])
            rows.append(row)
            materials[key]=vids
        ticket=self._ticket('create',(rows,materials,options))
        return {'preview_id':ticket,'rows':rows,'daily_total':round(sum(row['action']=='active' for row in rows)*options['budget'],2),
                'created_daily_total':round(sum(row['action']!='skip' for row in rows)*options['budget'],2)}

    def _latest_create_blocker(self,pid,handles):
        from qianchuan_account_lookup import authorized_lookup,plan_action
        from qianchuan_account_registry import accounts_for_handles
        check={'product_ids':[pid],'account_ids':handles}
        for account in self.clients.values():
            result=authorized_lookup(account,check,fresh=True,universe=accounts_for_handles(self.database,self.primary,handles))
            decision=plan_action(result['items'][0])
            if decision!='new':
                return PLAN_ACTION_REASON[decision]
        return ''

    def _last_group_inventory(self,pid,actors,catalog_data):
        """This exact-product read is the only plan query for this group on confirmation."""
        snapshots={}
        for advertiser,client in self.clients.items():
            page=client.plans(lookup_products=[pid],refresh_details=True,single_product_only=True)
            if page.get('rate_limited'):
                return {'status':'review','reason':'千川计划查询已限流，本轮剩余计划暂缓提交','rate_limited':True}
            if page.get('exact_search_error') or not page.get('complete'):
                return {'status':'review','reason':page.get('exact_search_error') or '本款计划未能读全，请稍后核对这一组'}
            snapshots[advertiser]=page
        catalog,candidates,shop=catalog_data
        result=self._inventory({pid},group_ids=actors,sources=(catalog,candidates,snapshots,shop))
        return result['items'][0] if result['items'] else {'status':'review','reason':'商品已不在当前清单'}

    def _claim_api_row(self,db,row,name,item,grouped,handles):
        return reserve_api_creation(db,self.primary,row,name,item,grouped,handles)

    def publish(self, data):
        rows, materials, options = self._consume(data,'create')
        client = self.clients[self.primary]
        writer = self.writer(client)
        pending=[(r['id'],r['group_kind'],r['accounts']) for r in rows if r['action']!='skip']
        grouped=options['grouped']
        catalog_data=self._catalog_sources() if pending and grouped else None
        inventory=self._planning_inventory(pending,options) if pending and not grouped else {}
        limit_message=''
        receipts = []
        for row in rows:
            pid = row['id']
            receipt = dict(id=pid,name=row['name'],plan_name=row.get('plan_name'),accounts=row['account_labels'],
                           plan_id='',status='skipped',message=row['reason'])
            receipts.append(receipt)
            if row['action']=='skip':
                continue
            if limit_message:
                receipt['message']=limit_message
                continue
            key=pid,tuple(row['accounts'])
            item=inventory.get(key)
            if grouped and pid in catalog_data[2]:
                item=dict(id=pid,name=row['name'],status='missing',reason=row['reason'])
            if not item or item['status']!='missing':
                receipt['message']=item['reason'] if item else '商品已不在当前清单，请重新核对'
                continue
            try:
                row_options=self._row_options(options,row['accounts'])
                fresh, vids = self._build_row(item,row['accounts'],row_options)
                if fresh['action'] != row['action'] or materials[key] != vids:
                    receipt['message']=fresh['reason'] if fresh['action']=='skip' else '本款主页视频或建后状态已变，请重新预览'
                    continue
                if grouped:
                    item=self._last_group_inventory(pid,row['accounts'],catalog_data)
                    if item['status']!='missing':
                        receipt['message']=item['reason']
                        if item.get('rate_limited'):
                            limit_message=item['reason']
                        continue
                elif options.get('lookup_handles'):
                    try:
                        blocker=self._latest_create_blocker(pid,row_options['lookup_handles'])
                    except (OSError,RuntimeError,ValueError) as exc:
                        blocker='提交前未能核实本款所选号的计划。'+str(exc)
                    if blocker:
                        receipt['message']=blocker
                        continue
                name=row.get('plan_name') or f"商品乘方·{pid}·{uuid.uuid4().hex[:10]}"
                will_pause = row['action']=='pause'
                prior_plan=item.get('verified_other_plan')
                actors=json.dumps(sorted(row['accounts'])) if grouped else ''
                with self.database() as db:
                    db.execute('BEGIN IMMEDIATE')
                    blocked=self._claim_api_row(db,row,name,item,grouped,fresh['public_handles'])
                    if blocked:
                        receipt['message']=blocked
                        continue
                settings = {k:options[k] for k in ('budget','roi','commission','aigc','start_date','end_date') if k in options}
                try:
                    reply=writer.create(pid,row['accounts'],vids,settings,name)
                except Exception as exc:
                    if isinstance(exc,WriteRejected):
                        with self.database() as db:
                            release_api_creation(db,self.primary,pid,name,actors,prior_plan)
                        raise
                    receipt.update(status='unknown',plan_name=name,message='创建回执待核实，请按商品 ID 和计划名称核对。')
                    continue
                try:
                    plan_id=identifier(reply)
                    with self.database() as db:
                        db.execute('BEGIN IMMEDIATE')
                        if not confirm_api_creation(db,self.primary,pid,name,plan_id,actors):
                            raise ValueError('回执与本机占用不一致。')
                except (ValueError,sqlite3.Error):
                    receipt.update(status='unknown',plan_name=name,message='创建回执未能确认，请按商品 ID 和计划名称核对。')
                    continue
                receipt.update(plan_id=plan_id,status='created',message='已取得平台计划 ID')
                if will_pause:
                    receipt.update(self._pause(plan_id))
            except Exception as exc:
                receipt.update(status='failed',message=str(exc))
        return {'rows':receipts}

    def _pause(self, plan_id):
        try:
            self.writer(self.clients[self.primary]).pause(plan_id)
        except Exception as exc:
            return {'status':'pause_pending','message':'已建，暂停尚未确认，请重试暂停。'+str(exc)}
        with self.database() as db:
            db.execute("UPDATE qc_creations SET stage='paused' WHERE account=? AND plan=?",(self.primary,plan_id))
            db.execute("UPDATE qc_api_plan_groups SET stage='paused' WHERE account=? AND plan=?",(self.primary,plan_id))
        return {'status':'paused','message':'已建，平台已接受暂停'}

    def pause_retry(self, data):
        pid=identifier(data.get('plan_id'))
        with self.database() as db:
            record=db.execute("""SELECT product,name FROM qc_creations WHERE account=? AND plan=? AND stage='pause_pending'
                        UNION ALL SELECT product,name FROM qc_api_plan_groups WHERE account=? AND plan=? AND stage='pause_pending'""",
                              (self.primary,pid,self.primary,pid)).fetchone()
        if not record:
            raise ValueError('没有此计划的待暂停记录。')
        return {'rows':[dict(id=record['product'],name=record['name'],plan_id=pid,**self._pause(pid))]}

    @staticmethod
    def _modified_at(plan):
        modified = plan.get('modify_time')
        modified_at = 0
        if isinstance(modified, (float,int)) and 0 < modified < 1e11:
            modified_at = float(modified)
        elif isinstance(modified, str) and modified:
            try:
                parsed = datetime.fromisoformat(modified)
                modified_at = (parsed if parsed.tzinfo else parsed.replace(tzinfo=timezone(timedelta(hours=8)))).timestamp()
            except ValueError:
                pass
        return modified_at

    def _observe_roi(self, db, plan):
        pid, value = plan['id'], float(plan['roi'])
        record = db.execute('SELECT * FROM qc_roi WHERE account=? AND plan=?',(self.primary,pid)).fetchone()
        changed = float(record['changed']) if record else 0
        if record and record['seen'] != value:
            changed = self.clock()
        manual = db.execute('SELECT changed FROM qc_workbench_roi WHERE plan=?',(pid,)).fetchone()
        changed=max(changed,float(plan.get('roi_modified_at') or 0),float(manual['changed']) if manual else 0)
        db.execute('INSERT OR REPLACE INTO qc_roi VALUES (?,?,?,?)',(self.primary,pid,changed,value))
        return changed

    def _roi_rows(self, pids, target):
        plans = {p['id']:p for p in full(self.clients[self.primary].plans(),'商品计划')}
        rows=[]
        for pid in pids:
            plan=plans.get(pid)
            row=dict(id=pid,name=plan['name'] if plan else pid,action='skip',reason='未取得商品乘方 ROI')
            if (plan and plan.get('plan_type')=='OVERALL_PROJECT' and plan.get('roi') and not plan.get('whole_shop')
                    and plan.get('smart_bid_type')=='SMART_BID_CUSTOM'
                    and plan.get('deep_external_action')=='AD_CONVERT_TYPE_LIVE_PURE_PAY_ROI'
                    and plan.get('status') not in ('DELETE','DELETED','TIME_DONE')):
                with self.database() as db:
                    db.execute('BEGIN IMMEDIATE')
                    changed=self._observe_roi(db,plan)
                row['old']=float(plan['roi'])
                if target==row['old']:
                    row['reason']='目标值相同'
                else:
                    try:
                        remote=self.writer(self.clients[self.primary]).roi_last_changed(pid)
                    except RuntimeError:
                        remote=self._modified_at(plan)
                        if not remote:
                            row['reason']='无法从后台核实最近一小时的修改记录'
                            rows.append(row)
                            continue
                    changed=max(changed,remote)
                    if changed + 3600 > self.clock():
                        row['reason']=f'距离上次修改不足一小时，还需 {math.ceil((changed+3600-self.clock())/60)} 分钟'
                    else:
                        row.update(action='change',reason='可修改')
            rows.append(row)
        return rows

    def roi_preview(self, data):
        target = amount(data.get('roi'),'ROI')
        pids = identifiers(data.get('plan_ids'))
        if not pids:
            raise ValueError('请选择要修改的计划。')
        rows = self._roi_rows(pids,target)
        return {'preview_id':self._ticket('roi',(rows,target)),'rows':rows}

    def roi_apply(self, data):
        before, target = self._consume(data,'roi')
        current = {r['id']:r for r in self._roi_rows([r['id'] for r in before],target)}
        results=[]
        for prior in before:
            pid = prior['id']
            row = current[pid]
            receipt=dict(id=pid,name=prior['name'],status='skipped',message=prior['reason'])
            results.append(receipt)
            if prior['action']!='change':
                continue
            if row['action']!='change' or row['old']!=prior['old']:
                receipt['message']=row['reason'] if row['action']=='skip' else '原目标值已变化'
                continue
            stamp=self.clock()
            with self.database() as db:
                locked = db.execute('UPDATE qc_roi SET changed=? WHERE account=? AND plan=? AND changed<=? AND seen=?',
                                    (stamp,self.primary,pid,stamp-3600,row['old'])).rowcount
            if not locked:
                receipt['message']='其他任务已锁定该计划'
                continue
            try:
                self.writer(self.clients[self.primary]).update_roi(pid,target)
            except Exception as exc:
                if isinstance(exc,ValueError):
                    with self.database() as db:
                        db.execute('UPDATE qc_roi SET changed=0 WHERE account=? AND plan=? AND changed=?',
                                   (self.primary,pid,stamp))
                    receipt.update(status='failed',message=str(exc))
                else:
                    receipt.update(status='unknown',message='平台回执待核实，一小时内保留锁定。'+str(exc))
                continue
            with self.database() as db:
                db.execute('UPDATE qc_roi SET changed=?,seen=? WHERE account=? AND plan=?',
                           (self.clock(),target,self.primary,pid))
            receipt.update(status='updated',message='已修改，60 分钟后可再改')
        return {'rows':results}
