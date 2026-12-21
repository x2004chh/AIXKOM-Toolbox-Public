"""Local desktop bridge. UI pages share files, jobs and durable session state."""
from __future__ import annotations

import base64
import copy
import hashlib
import io
import json
import math
import os
import re
import sqlite3
import subprocess
import sys
import tempfile
import threading
import time
import uuid
from contextlib import contextmanager, nullcontext
from dataclasses import fields
from datetime import datetime
from functools import partial
from pathlib import Path

import webview
from PIL import Image, ImageOps

import uid_lookup
from qianchuan_service import QianchuanService
from qianchuan_plan_repair import ExistingPlanRepairs
from qianchuan_batch_accounts import BatchAccountJobs
from qianchuan_workbench_batch import BatchPublishProgress
from qianchuan_roster_legacy import legacy_roster
from windows_task_notice import notify_task
from qianchuan_dedicated import DedicatedSession, DedicatedReader
from qianchuan_errors import failure_response, public_reason
from qianchuan_step_progress import with_wait_progress
from qianchuan_web_catalog import LatestRead
from app_version import APP_VERSION
from liveclip_tool import LiveClipTool, has_liveclip_app
from watermark_core import Entry, Settings, SUPPORTED_EXTENSIONS, apply_watermark, export_one, open_source, prepare_watermark, watermark_layout, watermark_dimensions

APP_NAME = 'AIXKOM 电商工具箱'
ROOT = Path(getattr(sys, '_MEIPASS', Path(__file__).resolve().parent))
PROJECT = Path(__file__).resolve().parent.parent
BUILTIN = ROOT / 'assets' / '默认水印.png'
IS_MAC = sys.platform == 'darwin'


def default_data_root():
    from portable_data import portable_data_root
    portable = portable_data_root()
    if portable is not None:
        return portable
    app_data = Path.home() / 'Library' / 'Application Support' if IS_MAC else Path(os.environ.get('LOCALAPPDATA', str(Path.home())))
    return app_data / 'AIXKOM电商工具箱'


def bundled_tool(folder, name):
    executable = name if IS_MAC else name + '.exe'
    packaged = ROOT / folder / executable
    if packaged.is_file() or getattr(sys, 'frozen', False):
        return packaged
    if IS_MAC:
        import platform
        arch = 'arm64' if platform.machine() == 'arm64' else 'x64'
        return PROJECT / 'runtime' / ('mac-' + arch) / folder / executable
    return PROJECT / 'runtime' / folder / executable


def atomic_json(path: Path, value):
    path.parent.mkdir(parents=True, exist_ok=True)
    temp = path.with_name(path.name + '.' + uuid.uuid4().hex + '.tmp')
    try:
        temp.write_text(json.dumps(value, ensure_ascii=False, indent=2), encoding='utf-8')
        os.replace(temp, path)
    finally:
        temp.unlink(missing_ok=True)


def read_json(path, default):
    try:
        return json.loads(Path(path).read_text(encoding='utf-8'))
    except (OSError, ValueError):
        return copy.deepcopy(default)


def safe_folder_name(value, fallback='未分类'):
    """A single readable Windows path component, with collision-safe sanitization."""
    raw = str(value or '').strip() or fallback
    clean = re.sub(r'[<>:"/\\|?*\x00-\x1f]', '_', raw).rstrip(' .')
    if not clean or clean in ('.', '..'):
        clean = fallback
    if re.match(r'^(CON|PRN|AUX|NUL|COM[1-9¹²³]|LPT[1-9¹²³])(?:\.|$)', clean, re.I):
        clean = '_' + clean
    clean = clean[:70].rstrip(' .')
    if clean != raw:
        clean += '_' + hashlib.sha256(raw.encode()).hexdigest()[:8]
    return clean


def safe_import_folder_group(value):
    """Keep generated suffixes intact when reloading an already-safe component."""
    value = str(value or '')
    if (value and len(value) <= 120 and value not in ('.', '..') and value == value.rstrip(' .')
            and not re.search(r'[<>:"/\\|?*\x00-\x1f]', value)
            and not re.match(r'^(CON|PRN|AUX|NUL|CLOCK\$|COM[1-9¹²³]|LPT[1-9¹²³])(?:\.|$)', value, re.I)):
        return value
    return safe_folder_name(value, '导入文件夹')


class AppApi:
    def __init__(self, data_root=None, engine_path=None, rules_path=None):
        self._window = None
        self._root = Path(data_root) if data_root is not None else default_data_root()
        if data_root is None:
            from portable_data import initialize_portable_data
            initialize_portable_data(self._root)
        self._root.mkdir(parents=True, exist_ok=True)
        self._qianchuan = QianchuanService(self._root)
        from qianchuan_grant_store import GrantStore
        from qianchuan_local_oauth import LocalOAuth
        self._local_oauth = LocalOAuth(self._qianchuan, store=GrantStore(self._root) if os.name=='nt' else None)
        self._dedicated = DedicatedSession(self._root / '千川专用会话')
        self._dedicated_reader = DedicatedReader(self._dedicated)
        self._latest_read = LatestRead()
        self._existing_edits = ExistingPlanRepairs(
            self._qianchuan.database, reader=self._repair_snapshot,
            independent_reader=lambda request, _: self._repair_snapshot(request))
        self._account_jobs = BatchAccountJobs(self._workbench_access,self._notify,
                                             reader=self._dedicated_reader.accounts,api_reader=self._api_product_roster,
                                             database=self._qianchuan.database,
                                             legacy_roster=partial(legacy_roster,self._qianchuan.database))
        self._workbench_active = threading.Event()
        self._batch_progress = BatchPublishProgress()
        self._rules_path = self._root / 'platform_rules.json'
        rules_source = Path(rules_path) if rules_path else ROOT / 'assets' / 'platform_rules.json'
        if not rules_source.exists():
            rules_source = PROJECT / 'engine' / 'rules' / 'platform_rules.json'
        if not self._rules_path.exists() and rules_source.exists():
            atomic_json(self._rules_path, read_json(rules_source, {}))
        self._engine = Path(engine_path) if engine_path else bundled_tool('engine', 'Aixkom.Engine')
        portable = False
        if data_root is None:
            # 显式传入数据目录（测试、自检、bots）时不检查便携标记，避免触及真实环境。
            from portable_data import portable_data_root
            portable = portable_data_root() is not None
        self._liveclip = LiveClipTool(ROOT / 'liveclip', self._root, portable=portable)
        self._lock = threading.RLock()
        self._cache_lock = threading.Lock()
        self._grade_services = {}
        self._preview_media = None
        self._grade_export_lock = threading.Lock()
        self._preview_lock = threading.Lock()
        self._preview_revision = 0
        self._estimate_lock = threading.Lock()
        self._estimate_revision = 0
        self._estimate_cache = {}
        self._cache = {}
        self._thumbnail_cache = {}
        self._import_folder_map = read_json(self._root / 'import_folders.json', {})
        if not isinstance(self._import_folder_map, dict):
            self._import_folder_map = {}
        self._library = read_json(self._root / 'watermarks.json', [])
        if not any(w.get('id') == 'builtin' for w in self._library):
            self._library.insert(0, {'id': 'builtin', 'name': 'AIXKOM', 'file': '__builtin__'})
        self._presets = read_json(self._root / 'watermark_presets.json', [])
        self._items = []
        saved = read_json(self._root / 'session.json', {})
        self._output = str(saved.get('output', ''))
        self._session = self._migrate_session(saved.get('session', {}))
        self._preferences = read_json(self._root / 'preferences.json', {'theme': 'light', 'reduce_motion': False})
        self._history = read_json(self._root / 'history.json', [])
        self._status = {'running': False, 'total': 0, 'done': 0, 'success': 0, 'failures': [], 'results': [], 'cancelled': False}
        self._cancel = threading.Event()
        self._cancel_file = None
        self._worker = None
        self._process = None
        self._last_job = None
        self._retry_snapshot = None
        self._retry_watermark_plan = None
        self._closing = False
        imported_sources_changed = False
        for entry in saved.get('items', []):
            if isinstance(entry, dict) and entry.get('path'):
                entry.setdefault('category', '')
                imported_sources_changed = self._restore_import_source(entry) or imported_sources_changed
                if not Path(entry['path']).exists():
                    entry['error'] = '文件已移动或不存在，请重新导入。'
                self._items.append(entry)
        previous = read_json(self._root / 'last_job.json', {})
        if previous.get('running'):
            previous.update(running=False, interrupted=True, cancelled=True)
            self._status = previous
            atomic_json(self._root / 'last_job.json', previous)
        if imported_sources_changed or self._session != saved.get('session', {}):
            self._save()

    def _notify(self, title, message):
        notify_task(title, message, theme=self._preferences.get('theme', 'light'))

    def _workbench_error(self, exc, stage, payload=None, *, notice='', write_state='none'):
        result = failure_response(exc, stage, payload, write_state=write_state)
        if notice:
            diagnostic = result['diagnostic']
            self._notify(notice, diagnostic['reason'] + (' ' + diagnostic['recovery'] if diagnostic['recovery'] else ''))
        return result

    def _repair_snapshot(self, request):
        from qianchuan_account_registry import accounts_for_handles
        actors=accounts_for_handles(self._qianchuan.database,request['advertiser_id'],
                                    [request['source_account_id'],request['target_account_id']])
        return self._dedicated_reader.plan_relations(actors, [request['product_id']], request.get('advertiser_id'))

    @contextmanager
    def _owned_window(self, slot, account=None, product_id=None):
        from qianchuan_owned_surface import use_owned_surface
        with self._dedicated.workbench_window(slot, account, product_id) as target, use_owned_surface(target):
            yield target

    @contextmanager
    def _batch_prepare(self, request):
        from qianchuan_workbench_batch import prepare_for_publish
        with self._owned_window('batch_draft', request['expected_account_id']), prepare_for_publish(request) as prepared:
            yield prepared

    @contextmanager
    def _batch_plan_view(self):
        from qianchuan_web_receipts import dedicated_plan_view
        with dedicated_plan_view(self._dedicated) as view:
            yield view

    @contextmanager
    def _workbench_access(self, surface=None, account=None, product_id=None):
        if sys.platform != 'win32':
            raise ValueError('登录工作台读取需要 Windows。')
        import msvcrt
        with (self._root / 'workbench.lock').open('a+b') as stream:
            stream.seek(0)
            try:
                msvcrt.locking(stream.fileno(),msvcrt.LK_NBLCK,1)
            except OSError:
                raise ValueError('工作台正在核对其他商品，请等该次操作结束。') from None
            try:
                self._workbench_active.set()
                with self._owned_window(surface, account, product_id) if surface else nullcontext():
                    yield
            finally:
                self._workbench_active.clear()
                stream.seek(0)
                msvcrt.locking(stream.fileno(),msvcrt.LK_UNLCK,1)

    def read_doudian_workbench(self, quiet_success=False):
        from qianchuan_product_styles import record_shop_read
        sequence=self._latest_read.begin('catalog')
        try:
            with self._workbench_access():
                result=self._dedicated_reader.catalog()
                def accept():
                    record_shop_read(self._qianchuan.database,result)
                    if quiet_success is not True:
                        self._notify('在售商品已读取',f"已读取 {len(result['items'])} 款商品。")
                    return {'ok':True, **result}
                reply=self._latest_read.finish('catalog',sequence,accept)
        except (OSError, RuntimeError, ValueError) as exc:
            reply=self._latest_read.finish('catalog',sequence,
                lambda:self._workbench_error(exc,'catalog',notice='在售商品读取未完成'))
        return reply if reply is not None else {
            'ok':False,'stale':True,'query_seq':sequence,'error':'已发起更新的商品读取，本次结果已忽略。'}

    def qianchuan(self, action, payload=None):
        pane={'lookup_plans':'lookup','scan':'scan'}.get(action) if isinstance(action,str) else None
        if action=='connect':
            self._invalidate_api_reads()
        sequence=self._latest_read.begin(pane) if pane else None
        try:
            data=self._local_oauth.dispatch_service(action, payload or {})
            if sequence is None:
                return {'ok':True,'data':data}
            def accept():
                if action=='lookup_plans':
                    data['source']='api'
                    self._notify_lookup(data,supplement=(payload or {}).get('supplement') is True)
                return {'ok':True,'data':data}
            reply=self._latest_read.finish(pane,sequence,accept)
        except Exception as exc:
            if sequence is None:
                return {'ok':False,'error':public_reason(exc)}
            def reject():
                if action=='lookup_plans':
                    self._notify('商品计划查漏未完成','请在工具箱查看原因。')
                return {'ok':False,'error':public_reason(exc)}
            reply=self._latest_read.finish(pane,sequence,reject)
        return reply if reply is not None else {'ok':True,'data':None,'stale':True,'query_seq':sequence}

    def _invalidate_api_reads(self):
        self._latest_read.begin('lookup')
        self._latest_read.begin('scan')

    def qianchuan_lookup_settings(self, action, payload):
        from qianchuan_lookup_library import dispatch
        try:
            if action == 'refresh_codes':
                result=self.read_doudian_workbench(quiet_success=True)
                if not result.get('ok'):
                    return result
                action='codes'
            return {'ok':True, 'data':dispatch(self._qianchuan.database, action, payload)}
        except Exception as exc:
            return {'ok':False, 'error':public_reason(exc)}

    def choose_qianchuan_product_file(self):
        from qianchuan_product_file import load_product_file
        try:
            paths = self._window.create_file_dialog(
                webview.FileDialog.OPEN, allow_multiple=False,
                file_types=('抖店商品表 (*.csv;*.tsv;*.xlsx)',))
            if not paths:
                return {'ok': True, 'data': None}
            return {'ok': True, 'data': load_product_file(paths[0])}
        except (OSError, ValueError) as exc:
            return self._workbench_error(exc, 'import', None)

    def compare_qianchuan_plan_file(self, payload):
        from qianchuan_account_lookup import inputs
        from qianchuan_account_registry import load_accounts
        from qianchuan_offline import reconcile_plan_file
        try:
            items = payload.get('shop_products') if isinstance(payload, dict) else None
            if not isinstance(items, list) or not items:
                raise ValueError('请先读取或导入本店的在售商品。')
            paths = self._window.create_file_dialog(
                webview.FileDialog.OPEN, allow_multiple=False,
                file_types=('千川商品计划关系表 (*.csv;*.tsv;*.xlsx)',))
            if not paths:
                return {'ok':True, 'data':None}
            expected=payload.get('expected_account_id') or ''
            universe=load_accounts(self._qianchuan.database,expected)
            products,actors=inputs({'shop_products':items,'account_ids':payload.get('account_ids') or [a['id'] for a in universe]},universe=universe)
            evidence=self._plan_file_review(paths[0],products,actors,expected,universe=universe)
            comparison=reconcile_plan_file(Path(paths[0]),[{**p,'advertiser_id':expected} for p in items]
                                           if expected and evidence.get('file_owner') else items)
            comparison['batch_review_saved']=bool(evidence.get('saved_import'))
            comparison['warnings']=evidence['warnings']
            return {'ok':True,'data':comparison}
        except (OSError, RuntimeError, ValueError) as exc:
            return self._workbench_error(exc, 'import', payload)

    def read_qianchuan_product_view(self, payload):
        sequence=self._latest_read.begin('product_view')
        try:
            items = payload.get('shop_products') if isinstance(payload, dict) else None
            if not isinstance(items, list) or not items:
                raise ValueError('请先读取或导入本店的在售商品。')
            with self._workbench_access():
                result=self._dedicated_reader.product_view(items,expected_account_id=payload.get('expected_account_id'))
            def accept():
                self._notify('商品计划核对结束',f'已核对 {len(items)} 款商品，结果可在工具箱查看。')
                return {'ok':True,'data':result}
            reply=self._latest_read.finish('product_view',sequence,accept)
        except (OSError, RuntimeError, ValueError) as exc:
            reply=self._latest_read.finish('product_view',sequence,
                lambda:self._workbench_error(exc,'product_view',payload,notice='商品计划核对未完成'))
        return reply if reply is not None else {'ok':True,'data':None,'stale':True,'query_seq':sequence}

    def qianchuan_workbench_lookup(self, action, payload=None):
        from qianchuan_account_lookup import compare, inputs
        from qianchuan_account_registry import load_accounts, save_accounts
        from qianchuan_lookup_library import lookup_payload
        sequence=self._latest_read.begin('lookup') if action in ('scan','dual') else None
        try:
            if payload is not None and not isinstance(payload,dict):
                raise ValueError('抖音号查询参数无效。')
            payload=payload or {}
            owner=payload.get('owner',payload.get('expected_account_id') or self._qianchuan.primary or '')
            if action=='accounts':
                return {'ok':True,'data':{'accounts':load_accounts(self._qianchuan.database,owner)}}
            if action=='save_accounts':
                return {'ok':True,'data':{'accounts':save_accounts(self._qianchuan.database,owner,payload.get('accounts'))}}
            universe=load_accounts(self._qianchuan.database,owner)
            payload=lookup_payload(self._qianchuan.database,payload)
            products,selected=inputs(payload,universe=universe)
            expected_account = payload.get('expected_account_id') or None
            def web_lookup():
                with self._workbench_access():
                    settings={'prefer_product_filter':True} if payload.get('purpose')=='repair' else {}
                    snapshot=self._dedicated_reader.plan_relations(selected,product_ids=list(products),
                                                                   expected_account_id=expected_account,**settings)
                    return {**compare(products,selected,snapshot,universe=universe),'captured_at':snapshot.get('captured_at',0)}
            if action in ('scan','dual'):
                if action=='dual':
                    from qianchuan_lookup_sources import parallel_lookup
                    result=parallel_lookup(products,selected,expected_account,
                        lambda:self._local_oauth.dispatch_service('lookup_plans',{**payload,'expected_advertiser_id':expected_account}),web_lookup,universe=universe)
                else:
                    result=web_lookup()
                if action=='dual':
                    sources=set(result.get('source_scopes') or {}) & {'API','千川后台'}
                    result['source']=('dual' if len(sources)==2 else 'api' if sources=={'API'} else
                                      'web' if sources=={'千川后台'} else 'legacy')
                else:
                    result['source']='scan'
                def accept():
                    captured=result.get('web_captured_at' if action=='dual' else 'captured_at')
                    if captured or action=='scan':
                        self._existing_edits.remember(result,captured)
                    self._notify_lookup(result,supplement=payload.get('supplement') is True)
                    return {'ok':True,'data':result}
                reply=self._latest_read.finish('lookup',sequence,accept)
                return reply if reply is not None else {'ok':True,'data':None,'stale':True,'query_seq':sequence}
            elif action=='import':
                paths=self._window.create_file_dialog(webview.FileDialog.OPEN,allow_multiple=False,
                            file_types=('含商品 ID 和抖音号的计划明细 (*.xlsx;*.csv;*.tsv)',))
                if not paths:
                    return {'ok':True,'data':None}
                return {'ok':True,'data':self._plan_file_review(paths[0],products,selected,expected_account,universe=universe)}
            else:
                raise ValueError('请选择读取已有计划或导入计划明细。')
        except (OSError,RuntimeError,ValueError) as exc:
            if sequence is None:
                return self._workbench_error(exc,'import',payload)
            reply=self._latest_read.finish('lookup',sequence,
                lambda:self._workbench_error(exc,'lookup',payload,notice='商品计划查漏未完成'))
            return reply if reply is not None else {'ok':True,'data':None,'stale':True,'query_seq':sequence}

    def _plan_file_review(self,path,products,selected,expected,*,universe=None):
        from qianchuan_account_lookup import compare,read_export,scope_export
        from qianchuan_lookup_library import save_review
        snapshot=read_export(path,allow_product_only=True)
        listed=snapshot['advertiser_ids']
        snapshot=scope_export(snapshot,expected or (listed[0] if len(listed)==1 else None))
        result=compare(products,selected,snapshot,universe=universe)
        owners=snapshot['advertiser_ids']
        if len(owners)==1:
            result['file_owner']=owners[0]
            try:
                save_review(self._qianchuan.database,{**result,'advertiser_id':owners[0]},imported=True)
                result['saved_import']=True
            except (ValueError,KeyError,TypeError,sqlite3.Error,OSError):
                result['warnings'].append('导入结果可在当前窗口查看，本机保存失败。')
        return result

    def _notify_lookup(self, result, *, supplement=False):
        import sqlite3
        from qianchuan_lookup_library import save_review
        try:
            save_review(self._qianchuan.database,result,supplement=supplement)
        except (ValueError,KeyError,TypeError,sqlite3.Error,OSError):
            result.setdefault('warnings',[]).append('本次结果可在当前窗口查看，本机未能保存这份核对表。')
        pending=sum(p['status']=='review' for p in result['items'])
        total=len(result['items'])
        self._notify('商品计划查漏结束',f'共 {total} 款，已核实 {total-pending} 款，待核对 {pending} 款。')

    def _api_product_roster(self,pid,owner):
        if not owner or self._qianchuan.primary!=owner:
            return None
        return self._local_oauth.dispatch_service('product_roster',{'product_id':pid,'expected_advertiser_id':owner})

    def _roster_read_mode(self,owner):
        # Missing route data belongs to the original workbench flow. An API
        # connection must never silently change the selected execution channel.
        return 'web'

    def _saved_batch_rosters(self,owner,products,handles,**options):
        return self._account_jobs.read_for_batch(owner,products,handles,read_mode='web',**options)

    def qianchuan_batch_accounts(self,action,payload=None):
        try:
            if payload is not None and not isinstance(payload,dict):
                raise ValueError('批量读取参数无效。')
            data=dict(payload or {})
            if action in ('cached','start','retry'):
                if action=='retry':
                    previous=self._account_jobs.action('status',{'job_id':data.get('job_id')})
                    owner=previous['advertiser_id']
                    if not data.get('read_mode') and previous.get('read_mode') in ('api','web'):
                        data['read_mode']=previous['read_mode']
                else:
                    owner=data.get('advertiser_id') or self._qianchuan.primary
                    if not owner and action!='cached':
                        owner=self._dedicated.require_ready('qianchuan')
                    if owner:
                        data['advertiser_id']=owner
                if not data.get('read_mode'):
                    data['read_mode']=self._roster_read_mode(owner)
            return {'ok':True,'data':self._account_jobs.action(action,data)}
        except (OSError,RuntimeError,ValueError) as exc:
            return self._workbench_error(exc, 'accounts', payload)

    def qianchuan_local_oauth(self, action, payload=None):
        if action in ('select','forget'):
            self._invalidate_api_reads()
        try:
            data=self._local_oauth.dispatch(action, payload or {})
            try:
                if action=='start' and data['phase'] in ('waiting','exchanging','choose_account','connected'):
                    self._qianchuan._save_preference('', 'oauth_app_id', str(payload['app_id']).strip())
                if data['phase'] in ('idle','error','expired','cancelled'):
                    data['app_id_hint']=self._qianchuan._preference('', 'oauth_app_id') or ''
            except (sqlite3.Error, ValueError):
                pass  # Remembering the public App ID is optional for an authorization attempt.
            return {'ok': True, 'data': data}
        except (RuntimeError, OSError, ValueError) as exc:
            return {'ok': False, 'error': str(exc)}

    def qianchuan_background_session(self, action, payload=None):
        data = payload if isinstance(payload, dict) else {}
        kind = data.get('kind', 'qianchuan')
        if kind == 'shop':
            kind = 'catalog'
        try:
            if action == 'status':
                result = self._dedicated.status(kind)
            elif action == 'resume':
                hint = self._qianchuan.primary
                if not hint and not self._dedicated.status()['account_id']:
                    try:
                        with self._qianchuan.lock, self._qianchuan.database() as db:
                            row = db.execute("""SELECT json_extract(value,'$.owner') FROM qc_preferences
                                WHERE name='last_review' AND account LIKE 'lookup:%'
                                ORDER BY json_extract(value,'$.at') DESC LIMIT 1""").fetchone()
                            hint = row[0] if row else ''
                    except sqlite3.Error:
                        pass
                result = self._dedicated.resume(hint)
            elif action == 'login':
                result = self._dedicated.open_login(kind)
            elif action == 'view':
                result = self._dedicated.view_login(kind)
            elif action == 'finish':
                if kind=='qianchuan':
                    self._latest_read.begin('lookup')
                    self._latest_read.begin('product_view')
                elif kind=='catalog':
                    self._latest_read.begin('catalog')
                result = self._dedicated.finish_login(kind)
            else:
                raise ValueError('请选择打开登录页或完成登录。')
            return {'ok': True, 'data': result}
        except (OSError, RuntimeError, ValueError) as exc:
            return self._workbench_error(exc, 'background', {**data, 'kind': kind, 'action': action})

    # 已弃用。保留按名称调用的兼容入口，新调用请使用 qianchuan_background_session。
    def qianchuan_background_window(self, action, payload=None):
        if action == 'status':
            return self.qianchuan_background_session('status')
        return self._workbench_error(ValueError('请使用工具箱中的专用会话登录入口。'), 'background')

    def qianchuan_existing_plan(self,action,payload=None):
        data=payload if isinstance(payload,dict) else {}
        ticket=data.get('ticket_id')
        started = False
        try:
            if action=='status':
                result=self._existing_edits.status(ticket)
            else:
                if ticket:
                    data={**(self._existing_edits.status(ticket) or {}),**data}
                with self._workbench_access('existing', data.get('advertiser_id')):
                    started = True
                    if action=='prepare':
                        result=self._existing_edits.prepare(data)
                    elif action=='confirm' and ticket:
                        result=self._existing_edits.confirm(ticket)
                    elif action=='reconcile' and ticket:
                        result=self._existing_edits.reconcile(ticket)
                    else:
                        raise ValueError('请选择有效的原计划补号操作。')
            return {'ok':True,'data':result}
        except (OSError,RuntimeError,ValueError) as exc:
            uncertain=False
            if started and action=='confirm' and ticket:
                saved=self._existing_edits.status(ticket) or {}
                uncertain=saved.get('status') in ('unknown','updated')
            return self._workbench_error(exc, 'repair', data, write_state='unknown' if uncertain else 'none')

    def prepare_qianchuan_form(self, payload):
        from qianchuan_workbench_form import prepare_draft
        from qianchuan_workbench_receipt import WorkbenchReceipts, draft_name
        from qianchuan_workbench_batch import preview_names
        from qianchuan_plan_groups import group_plan_name, validate_independent
        try:
            if not isinstance(payload, dict):
                raise ValueError('请先选择一个商品。')
            request = dict(payload)
            request.pop('plan_name', None)
            request.pop('receipt_key', None)
            track = request.get('phase') == 'apply' and request.get('pause_when_empty') is True
            if request.get('phase')=='apply' and 'naming' in request:
                naming=preview_names(request.pop('naming'))
                match=next((r for r in naming['rows'] if r['product_id']==request.get('product_id')),None)
                if not match or match['status']!='ready':
                    raise ValueError((match or {}).get('reason') or '请核对该款商品货号和计划名称。')
                actors=request.get('author_ids') or request.get('account_ids') or []
                independent=validate_independent(actors,request.get('independent_account_ids',[]))
                request['plan_name']=group_plan_name(match['plan_name'],actors,'independent' if independent else 'shared')
                if track:
                    request['receipt_key']=draft_name(request['product_id'])
            elif track:
                request['plan_name'] = draft_name(request.get('product_id'))
            with self._workbench_access('draft', request.get('expected_account_id'), request.get('product_id')):
                result = prepare_draft(request)
                if track:
                    result['pause_registered'] = WorkbenchReceipts(self._qianchuan.database).record(request, result)
                return {'ok':True, 'data':result}
        except (OSError, RuntimeError, ValueError) as exc:
            return self._workbench_error(exc, 'draft', payload)

    def qianchuan_workbench_roi(self, action, payload=None):
        from qianchuan_workbench_roi import WorkbenchROI
        try:
            if not isinstance(payload, dict) or action not in ('preview', 'apply'):
                raise ValueError('请选择 ROI 预览或确认修改。')
            from qianchuan_web_roi import DedicatedROI
            official = DedicatedROI(self._dedicated,payload.get('expected_account_id'))
            service = WorkbenchROI(self._qianchuan.database, reader=official.read, submitter=official.submit)
            with self._workbench_access():
                rows = service.preview(payload) if action == 'preview' else service.apply(payload)
                return {'ok':True, 'data':rows}
        except (OSError, RuntimeError, ValueError) as exc:
            return self._workbench_error(exc, 'roi', payload)

    def qianchuan_workbench_receipt(self, action, payload=None):
        from qianchuan_workbench_receipt import WorkbenchReceipts
        entered = False
        try:
            service = WorkbenchReceipts(self._qianchuan.database)
            if action == 'status':
                return {'ok':True, 'data':service.status()}
            if action not in ('reconcile','confirm_pause'):
                raise ValueError('未知的计划回执操作。')
            confirmed = None
            if action == 'confirm_pause':
                if not isinstance(payload, dict) or not all(payload.get(k) for k in ('account_id','plan_id','plan_name')):
                    raise ValueError('请先核对要暂停的新计划。')
                confirmed = payload
            owner=confirmed['account_id'] if confirmed else payload.get('advertiser_id') if isinstance(payload,dict) else None
            if not service.has_pending(owner):
                return {'ok':True, 'data':service.status()}
            with self._workbench_access(), self._batch_plan_view() as view:
                if owner and view.account!=owner:
                    raise ValueError('回执页的广告账户与本次选择不同，请切回本批投放户。')
                entered = True
                return {'ok':True, 'data':service.reconcile(view, confirmed, read_only=action=='reconcile')}
        except (OSError, RuntimeError, ValueError) as exc:
            return self._workbench_error(exc, 'pause' if action=='confirm_pause' else 'receipt', payload,
                                         write_state='unknown' if entered and action=='confirm_pause' else 'none')

    @staticmethod
    def _creation_decisions(result,*,separate_group=False):
        from qianchuan_account_lookup import plan_action
        decisions={}
        explanation=' '.join(dict.fromkeys(str(w) for w in result.get('warnings',[]) if w))
        for row in result['items']:
            action=plan_action(row,separate_group=separate_group)
            decisions[row['id']]={'action':action,'reason':explanation} if action=='review' and explanation else action
        return decisions

    def _current_product_plans(self, owner, product_ids, account_ids, *, on_progress=None,separate_group=False):
        from qianchuan_account_lookup import compare, inputs
        from qianchuan_account_registry import accounts_for_handles
        payload=dict(product_ids=product_ids,account_ids=account_ids,expected_advertiser_id=owner,fresh_details=True)
        universe=accounts_for_handles(self._qianchuan.database,owner,account_ids)
        products,selected=inputs(payload,universe=universe)
        snapshot=self._dedicated_reader.plan_relations(selected,product_ids,owner,on_progress=on_progress)
        result=compare(products,selected,snapshot,universe=universe)
        if result.get('advertiser_id')!=owner:
            raise ValueError('计划视图的账户与当前批次不同。')
        return self._creation_decisions(result,separate_group=separate_group)

    def _final_product_plans(self,owner,product_ids,account_ids,*,separate_group=False):
        from qianchuan_account_lookup import compare, inputs, plan_action
        from qianchuan_account_registry import accounts_for_handles
        from qianchuan_web_plans import IncompleteProductResult,ProductFilterUnavailable,UnverifiedPlanScope
        from qianchuan_webview2 import SessionError
        data=dict(product_ids=product_ids,account_ids=account_ids,expected_advertiser_id=owner,
                  fresh_details=True,single_product_only=True)
        universe=accounts_for_handles(self._qianchuan.database,owner,account_ids)
        products,selected=inputs(data,universe=universe)
        if len(products)!=1:
            raise ValueError('提交前核对需要一个完整商品 ID。')
        product=next(iter(products))
        handles={a['id'] for a in selected}

        def check(result):
            if result.get('advertiser_id')!=owner:
                raise SessionError('最终核对的广告账户与本批不同。',code='account_mismatch',kind='qianchuan')
            rows=result.get('items') or []
            if len(rows)!=1 or rows[0].get('id')!=product:
                raise ValueError('提交前核对返回的商品 ID 与本款不同。')
            members=rows[0].get('accounts') or []
            if len(members)!=len(handles) or {a.get('id') for a in members}!=handles:
                raise ValueError('提交前核对未返回本款全部所选抖音号。')
            action=plan_action(rows[0],separate_group=separate_group)
            if action=='new' and (result.get('complete') is not True or result.get('rate_limited')):
                return 'review'
            return action

        web=None
        web_error=''
        scope_error=None
        bound_result_error=None
        product_result_incomplete=False
        try:
            snapshot=self._dedicated_reader.plan_relations(selected,[product],owner,single_product_only=True)
            if snapshot.get('advertiser_id')!=owner:
                raise SessionError('计划视图的广告账户与本批不同。',code='account_mismatch',kind='qianchuan')
            if snapshot.get('lookup')!='product_filter' or snapshot.get('filter_product_ids')!=[product]:
                raise ProductFilterUnavailable('计划视图未返回本款商品 ID 的搜索结果。')
            web=compare(products,selected,snapshot,universe=universe)
            action=check(web)
            if action!='review':
                captured=snapshot.get('captured_at')
                prior=[p.get('plan_id') for p in snapshot.get('plans',[])]
                if (action=='new' and snapshot.get('scope_verified') is True and snapshot.get('complete') is True
                        and all(isinstance(pid,str) and re.fullmatch(r'[1-9][0-9]{5,19}',pid) for pid in prior)
                        and snapshot.get('total')==snapshot.get('read_count')==len(prior)==len(set(prior))
                        and (not prior or separate_group) and isinstance(captured,(int,float)) and 0<=time.time()-captured<=60):
                    proof=dict(account_id=owner,product_id=product,account_ids=sorted(handles),source='web_product_filter',
                               complete=True,total=len(prior),checked_at=captured)
                    if prior:
                        proof['prior_plan_ids']=sorted(prior)
                    return {product:{'action':'new','preflight_zero':proof}}
                return {product:action}
            web_error=snapshot.get('exact_search_error') or ''
            product_result_incomplete=bool(web_error and snapshot.get('scope_verified') is True)
        except ProductFilterUnavailable as exc:
            web_error=str(exc)
            if isinstance(exc,UnverifiedPlanScope):
                scope_error=exc
            product_result_incomplete=(isinstance(exc,IncompleteProductResult) and
                                       exc.account_id==owner and exc.product_id==product)
            if product_result_incomplete:
                bound_result_error=exc

        # Both callers are workbench batches, including restored archives. Keep
        # the selected web channel even if an API account happens to be connected.
        if bound_result_error is not None:
            raise bound_result_error
        if product_result_incomplete:
            return {product:dict(action='review',reason=web_error)}
        if scope_error is not None:
            raise scope_error
        if web_error:
            raise RuntimeError(web_error)
        row=web['items'][0]
        reasons=[a.get('reason','') for a in row['accounts'] if a.get('status')=='review']
        reasons.extend(web.get('warnings') or [])
        reason=' '.join(dict.fromkeys(filter(None,reasons))) or '本款商品和所选抖音号的计划关系待核实。'
        return {product:dict(action='review',reason=reason)}

    def qianchuan_workbench_batch(self, action, payload=None):
        from qianchuan_workbench_batch import WorkbenchBatch, preview_names
        entered = False
        data = payload if isinstance(payload,dict) else {}
        batch,owner = data.get('batch_id'),data.get('advertiser_id')
        try:
            report=partial(self._batch_progress.report_plans,batch) if action in ('publish','resume','publish_remaining') and batch else None
            queue = WorkbenchBatch(self._qianchuan.database, prepare=self._batch_prepare, plans=self._batch_plan_view,
                                   current_plans=partial(self._current_product_plans,on_progress=report),
                                   final_plans=self._final_product_plans, eligible_accounts=self._saved_batch_rosters,
                                   progress=self._batch_progress)
            if action in ('save_draft', 'restore_draft'):
                from qianchuan_workbench_form import scoped_draft
                with self._workbench_access():
                    result = scoped_draft(self._qianchuan.database, self._dedicated,
                                          self._dedicated_reader, action, data)
            elif action == 'names':
                result = preview_names(data)
            elif action == 'status':
                result = queue.status(batch, owner=owner)
            elif action == 'preview':
                result = queue.preview(data)
            elif action == 'archives':
                result = queue.archives(owner=owner)
            elif action == 'archive':
                result = queue.archive(batch,owner,title=data.get('title'))
            elif action == 'restore':
                result = queue.restore(batch,owner)
            elif action == 'rename_archive':
                result = queue.rename_archive(batch,owner,data.get('title'))
            elif batch and action in ('regroup_preview','regroup'):
                with self._workbench_access():
                    result=queue.regroup(batch,owner,data.get('independent_account_ids'),
                                         expected_item_ids=data.get('expected_item_ids'),preview_only=action=='regroup_preview')
            elif batch and action=='recheck':
                with self._workbench_access():
                    result=queue.recheck(batch,owner=owner,product_ids=data.get('product_ids'),item_ids=data.get('item_ids'))
            elif batch and action=='skip_conflict':
                with self._workbench_access():
                    result=queue.skip_conflict(batch,owner,data.get('product_ids'),item_ids=data.get('item_ids'))
            elif batch and action=='prioritize':
                with self._workbench_access():
                    result=queue.prioritize(batch,owner,item_ids=data.get('item_ids'))
            elif batch and action=='reconcile':
                result=queue.status(batch,owner=owner)
                if result['can_reconcile']:
                    with self._workbench_access():
                        result=queue.reconcile(batch,owner=owner)
            elif batch and action in ('publish','resume','retry_failed','resolve_conflicts','publish_remaining'):
                accept_conflicts=data.get('accept_delivery_conflicts',False)
                if type(accept_conflicts) is not bool or (action=='resolve_conflicts' and not accept_conflicts):
                    raise ValueError('请明确确认本次所选计划的投放互斥影响。')
                before=queue.status(batch,owner=owner)
                if before.get('archived'):
                    result=before
                else:
                    with self._workbench_access():
                        entered=True
                        result=queue.publish(batch,resume=action!='publish',owner=owner,
                                             expected_products=data.get('expected_product_ids'),expected_items=data.get('expected_item_ids'),
                                             retry_failed=action=='retry_failed',
                                             run_limit=data.get('run_limit'),
                                             accept_delivery_conflicts=accept_conflicts,
                                             scope={'resolve_conflicts':'conflicts','publish_remaining':'remaining'}.get(action,'queue'))
                permission={'publish':'can_publish','resume':'can_resume','retry_failed':'can_retry_failed',
                            'resolve_conflicts':'can_resolve_conflicts','publish_remaining':'can_publish_remaining'}[action]
                if before.get(permission) and not result.get('activity'):
                    counts=result['counts']
                    published=sum(counts.get(s,0) for s in ('published','paused','published_pause_pending'))
                    paused=next((r for r in result['rows'] if r['item_id']==result.get('last_stop_item_id')),None)
                    pending=result['receipt_pending_count']
                    title='批次已暂停并存档' if result.get('archived') else '发布批次已暂停' if pending or paused else '本轮商品已处理完'
                    skipped=sum(r['status']=='skipped' and not r.get('recheck_kind') for r in result['rows'])
                    message=f"本批已发布 {published} 条，跳过 {skipped} 条，互斥 {result['conflict_count']} 条，失败 {result['failed_count']} 条。"
                    if result.get('archived'):message+='本批已存档，可稍后恢复并继续。'
                    if pending:message+=f"待核对回执 {pending} 条。"
                    elif paused:message+=paused['message']
                    self._notify(title,message)
            else:
                raise ValueError('请先选择本次预览的批次。')
            if isinstance(result,dict) and 'activity' in result:
                result=with_wait_progress(result)
            return {'ok':True,'data':result}
        except (OSError,RuntimeError,ValueError,sqlite3.Error) as exc:
            stage='naming' if action=='names' else 'lookup' if action=='recheck' else 'draft' if action in ('preview','save_draft','restore_draft') else 'receipt' if action=='reconcile' else 'publish'
            state=None
            if entered:
                try:
                    state=queue.status(batch,owner=owner)
                except (OSError,RuntimeError,ValueError,sqlite3.Error):
                    pass
            uncertain=entered and (state is None or state['receipt_pending_count']>0)
            reply=self._workbench_error(exc,stage,payload,write_state='unknown' if uncertain else 'none')
            if state is not None:
                reply['data']=with_wait_progress(state)
            return reply

    @staticmethod
    def _migrate_session(session):
        session = copy.deepcopy(session or {})
        if session.get('tool') == 'photo-editor':
            session['tool'] = 'home'
        if int(session.get('schema_version', 0)) < 2:
            wm = session.setdefault('watermark', {})
            if not wm.get('output_format') or (wm.get('output_format') == '保持原格式' and wm.get('jpeg_quality', 95) == 95):
                wm['output_format'] = '无损 PNG（原尺寸）'
            wm.setdefault('height_percent', None)
            comp = session.setdefault('compressor', {})
            comp.setdefault('watermark_mode', 'with')
            comp.setdefault('compression_target', 'rules')
            comp.setdefault('target_percent', 50)
            session['schema_version'] = 2
        return session

    @staticmethod
    def _key(path):
        return os.path.normcase(os.path.abspath(path))

    def _register_import_root(self, root):
        """Assign one stable output component to a root, including same-name roots."""
        root = Path(os.path.abspath(root))
        key = self._key(root)
        stored = self._import_folder_map.get(key)
        if isinstance(stored, dict) and stored.get('group'):
            group = safe_import_folder_group(stored['group'])
        else:
            folder = root.name or root.drive.rstrip(':/\\') or '导入文件夹'
            base = safe_folder_name(folder, '导入文件夹')
            used = {safe_import_folder_group(value.get('group', '')).casefold() for value in self._import_folder_map.values() if isinstance(value, dict)}
            group = base
            if group.casefold() in used:
                digest = hashlib.sha256(key.encode()).hexdigest()
                for length in range(8, 65, 4):
                    group = f'{base[:60]}_{digest[:length]}'
                    if group.casefold() not in used:
                        break
                else:
                    raise ValueError('无法区分同名导入文件夹，请调整文件夹名称。')
            self._import_folder_map[key] = {'root': str(root), 'folder': folder, 'group': group}
            atomic_json(self._root / 'import_folders.json', self._import_folder_map)
        return {'import_root': str(root), 'import_folder': root.name or root.drive.rstrip(':/\\') or '导入文件夹',
                'import_folder_group': group}

    def _restore_import_source(self, item):
        """Recover legacy folder imports only when their existing path/sku agree exactly."""
        if item.get('editor_copy') and Path(item['path']).parent.parent == self._root / '修图副本':
            # The physical copy lives in app storage. Its logical folder belongs to the source.
            return False
        before = tuple(item.get(k) for k in ('import_root', 'import_folder', 'import_folder_group'))
        legacy = 'import_root' not in item
        root = None
        try:
            path = Path(item['path'])
            relative = Path(item.get('relative_dir') or '')
            if path.is_absolute() and not relative.is_absolute() and '..' not in relative.parts:
                if item.get('import_root'):
                    candidate = Path(item['import_root'])
                    if candidate.is_absolute() and self._key(candidate / relative) == self._key(path.parent):
                        root = candidate
                elif legacy and str(item.get('sku') or ''):
                    candidate = path.parent
                    for _ in relative.parts:
                        candidate = candidate.parent
                    if (candidate.name.casefold() == str(item['sku']).casefold()
                            and self._key(candidate / relative) == self._key(path.parent)):
                        root = candidate
        except (OSError, TypeError, ValueError):
            pass
        item.update(self._register_import_root(root) if root is not None else
                    {'import_root': '', 'import_folder': '', 'import_folder_group': ''})
        return before != tuple(item[k] for k in ('import_root', 'import_folder', 'import_folder_group'))

    def _save(self):
        with self._lock:
            atomic_json(self._root / 'session.json', {'items': self._items, 'output': self._output, 'session': self._session})

    def _rule_list(self):
        catalog = read_json(self._rules_path, {})
        result = []
        for platform in catalog.get('platforms', []):
            if not platform.get('enabled', True):
                continue
            for rule in platform.get('rules', []):
                if not rule.get('enabled', True):
                    continue
                result.append({'key': f"{platform['code']}|{rule['image_type']}|{rule['folder_name']}",
                               'platform': platform['name'], 'platform_code': platform['code'],
                               'name': rule['image_type'], 'width': rule['width'], 'height': rule['height'],
                               'max_kb': rule.get('max_file_kb'), 'notes': rule.get('notes', '')})
        return result

    def bootstrap(self):
        with self._lock:
            return {'items': copy.deepcopy(self._items), 'output': self._output, 'rules': self._rule_list(),
                    'history': copy.deepcopy(self._history), 'preferences': self._preferences,
                    'session': self._session, 'version': APP_VERSION,
                    'watermarks': self._watermark_list(), 'presets': copy.deepcopy(self._presets)}

    def query_uid(self, value):
        if not isinstance(value, str):
            return {'error': '请输入抖音号或主页分享链接。', 'code': 'invalid_input'}
        try:
            return uid_lookup.lookup(value)
        except uid_lookup.LookupError as exc:
            return {'error': str(exc), 'code': exc.code}
        except (ValueError, TypeError, KeyError, AttributeError):
            return {'error': '抖音返回的账号信息格式发生变化，请稍后再试。', 'code': 'response_changed'}

    def copy_uid(self, uid):
        if not isinstance(uid, str) or not re.fullmatch(r'[1-9][0-9]{0,24}', uid):
            return {'error': '请先查询有效的数字 UID。'}
        try:
            if IS_MAC:
                subprocess.run(['/usr/bin/pbcopy'], input=uid.encode('utf-8'), check=True, timeout=8)
                return {'ok': True}
            from System import Action
            from System.Windows.Forms import Clipboard
            # WebView bridge methods run on worker threads. The Windows clipboard needs STA.
            self._window.native.Invoke(Action(lambda: Clipboard.SetText(uid)))
            return {'ok': True}
        except Exception:
            return {'error': '剪贴板暂不可用，可选中数字 UID 后按 Ctrl+C 复制。'}

    def _list(self):
        return {'items': copy.deepcopy(self._items), 'output': self._output}

    def _register_composite(self, source, path, width, height, **attributes):
        """Caller holds _lock. Preserve import provenance and percentage-compression baseline."""
        identifier = hashlib.sha256(self._key(path).encode()).hexdigest()[:20]
        item = next((row for row in self._items if row['id'] == identifier), None)
        if item is None:
            item = {'id': identifier, 'path': str(path), 'name': path.name}
            self._items.append(item)
        origin = {key: source.get(key, '') for key in
                  ('import_root', 'import_folder', 'import_folder_group', 'relative_dir', 'category', 'sku')}
        if not origin['sku']:
            origin['sku'] = Path(source['path']).parent.name
        size = path.stat().st_size
        baseline = source.get('original_size_bytes')
        if not baseline and source:
            try:
                baseline = Path(source['path']).stat().st_size
            except OSError:
                baseline = round(source.get('size_kb', 0) * 1024)
        item.update(origin, width=width, height=height, editor_copy=True, source_id=source.get('id'),
                    size_kb=round(size / 1024, 2), original_size_bytes=baseline or size, **attributes)
        item.pop('error', None)
        if not self._output:
            self._output = str(Path.home() / 'Pictures' / 'AIXKOM输出')
        self._save()
        return dict(self._list(), item=copy.deepcopy(item))

    def _grade_service(self, channel):
        from lightcraft_service import LightCraftService
        with self._lock:
            if self._closing:
                raise ValueError('工具箱正在关闭。')
            if channel not in self._grade_services:
                self._grade_services[channel] = LightCraftService(
                    bundled_tool('lightcraft', 'lightcraft-cli'), self._root / 'LightCraft' / channel,
                    proxy_edge=1152 if channel == 'preview' else 0)
            return self._grade_services[channel]

    def _grade_item(self, item_id):
        with self._lock:
            item = next((i for i in self._items if i['id'] == item_id), None)
            if not item or not Path(item['path']).is_file():
                raise ValueError('原图已移除或移动，请重新导入。')
            if item.get('error'):
                raise ValueError(item['error'])
            return item.copy()

    def grade_preview(self, item_id, settings, long_edge=768, high_quality=False):
        try:
            source = self._grade_item(item_id)
            service = self._grade_service('export' if high_quality else 'preview')
            mime, data = service.preview_bytes(Path(source['path']), settings, long_edge, high_quality=bool(high_quality))
            url = self._preview_media.publish(mime, data) if self._preview_media else (
                'data:' + mime + ';base64,' + base64.b64encode(data).decode('ascii'))
            return {'url': url}
        except Exception as exc:
            return {'error': '调色预览失败：' + str(exc)}

    def grade_stage(self, item_id, settings):
        """Render a full-resolution master entirely on disk, then register it with both batch tools."""
        from lightcraft_service import normalize_settings
        try:
            with self._grade_export_lock:
                source = self._grade_item(item_id)
                original = Path(source['path'])
                settings = normalize_settings(settings)
                with original.open('rb') as stream:
                    key = hashlib.file_digest(stream, 'sha256')
                key.update(json.dumps(['lightcraft-0.21.1', item_id, settings], ensure_ascii=False, sort_keys=True).encode())
                folder = self._root / '修图副本' / key.hexdigest()
                path = folder / (safe_folder_name(original.stem, '商品图') + '.png')
                if not path.is_file():
                    folder.mkdir(parents=True, exist_ok=True)
                    temp = folder / (uuid.uuid4().hex + '.png')
                    try:
                        self._grade_service('export').export_png(original, settings, temp)
                        with Image.open(temp) as image:
                            if image.format != 'PNG' or image.size != (source['width'], source['height']):
                                raise ValueError('调色母版未保留原图尺寸。')
                            image.verify()
                        os.replace(temp, path)
                    finally:
                        temp.unlink(missing_ok=True)
                with self._lock:
                    source = self._grade_item(item_id)
                    return self._register_composite(source, path, source['width'], source['height'], grade_copy=True)
        except Exception as exc:
            return {'error': '生成调色母版失败：' + str(exc)}

    def _close_grade_services(self):
        with self._lock:
            self._closing = True
            services = list(self._grade_services.values())
            self._grade_services.clear()
        for service in services:
            service.close()

    def _add_paths(self, paths, root=None):
        with self._lock:
            root = Path(os.path.abspath(root)) if root is not None else None
            origin = self._register_import_root(root) if root is not None else {'import_root': '', 'import_folder': '', 'import_folder_group': ''}
            known = {self._key(item['path']): item for item in self._items}
            for path in paths:
                path = Path(os.path.abspath(path))
                key = self._key(path)
                if path.suffix.lower() not in SUPPORTED_EXTENSIONS:
                    continue
                rel = str(path.parent.relative_to(root)) if root else ''
                rel = '' if rel == '.' else rel
                if key in known:
                    existing = known[key]
                    # Dragging the containing folder after importing a file adds provenance,
                    # without losing its selection identity, notes or an earlier folder choice.
                    if root is not None and not existing.get('import_root'):
                        existing.update(origin, relative_dir=rel, sku=root.name)
                    continue
                item = {'id': hashlib.sha256(key.encode()).hexdigest()[:20], 'path': str(path), 'name': path.name,
                        'relative_dir': rel, 'category': '', 'sku': root.name if root else '', 'width': 0, 'height': 0, 'size_kb': 0,
                        **origin}
                try:
                    item['size_kb'] = round(path.stat().st_size / 1024, 2)
                    with Image.open(path) as im:
                        if getattr(im, 'is_animated', False):
                            raise ValueError('暂不支持动态图片。')
                        w, h = im.size
                        if im.getexif().get(274) in (5, 6, 7, 8):
                            w, h = h, w
                        item.update(width=w, height=h)
                except Exception as exc:
                    item['error'] = str(exc)
                self._items.append(item)
                known[key] = item
            if not self._output and self._items:
                base = Path(root) if root else Path(self._items[0]['path']).parent
                self._output = str(base / 'AIXKOM输出')
            self._save()
            return self._list()

    def add_files(self):
        paths = self._window.create_file_dialog(webview.FileDialog.OPEN, allow_multiple=True,
                                               file_types=('商品图片 (*.jpg;*.jpeg;*.png;*.webp)',))
        return self._add_paths(paths) if paths else self._list()

    def add_folder(self, include_subfolders=True):
        paths = self._window.create_file_dialog(webview.FileDialog.FOLDER)
        if not paths:
            return self._list()
        return self.import_paths(paths, include_subfolders)

    def _folder_paths(self, root, include_subfolders):
        excluded = {self._key(h['output']) for h in self._history if h.get('output')}
        if self._output:
            excluded.add(self._key(self._output))
        excluded.add(self._key(root / 'AIXKOM输出'))
        found = []
        for current, dirs, files in os.walk(root, followlinks=False):
            dirs[:] = sorted(d for d in dirs if self._key(Path(current) / d) not in excluded and not (Path(current) / d).is_symlink()) if include_subfolders else []
            found.extend(Path(current) / name for name in sorted(files) if Path(name).suffix.lower() in SUPPORTED_EXTENSIONS)
        return found

    def import_paths(self, paths, include_subfolders=True):
        try:
            if not isinstance(paths, (list, tuple)) or len(paths) > 10000:
                raise ValueError('拖入的路径列表无效。')
            with self._lock:
                for raw in paths:
                    path = Path(str(raw)).expanduser().resolve()
                    if path.is_dir():
                        self._add_paths(self._folder_paths(path, include_subfolders), path)
                    elif path.is_file():
                        self._add_paths([path])
                return self._list()
        except Exception as exc:
            return {'error': str(exc)}

    def update_item_notes(self, ids, category):
        try:
            category = str(category or '').strip()
            if len(category) > 120:
                raise ValueError('分类备注最多 120 个字符。')
            chosen = set(ids)
            with self._lock:
                for item in self._items:
                    if item['id'] in chosen:
                        item['category'] = category
                self._save()
                return self._list()
        except Exception as exc:
            return {'error': str(exc)}

    def _thumbnail(self, path, size, trim=False):
        stat = Path(path).stat()
        key = (self._key(path), stat.st_mtime_ns, stat.st_size, size, trim)
        with self._cache_lock:
            value = self._thumbnail_cache.get(key)
            if value:
                return value
        if trim:
            image = prepare_watermark(Settings(image_path=str(path)))
            image.thumbnail((size, size), Image.Resampling.LANCZOS)
        else:
            with Image.open(path) as source:
                if getattr(source, 'is_animated', False):
                    raise ValueError('缩略图仅支持静态图片。')
                source.thumbnail((size, size), Image.Resampling.LANCZOS)
                image = ImageOps.exif_transpose(source).convert('RGBA')
        value = self._data_url(image)
        with self._cache_lock:
            while len(self._thumbnail_cache) >= 128:
                self._thumbnail_cache.pop(next(iter(self._thumbnail_cache)))
            self._thumbnail_cache[key] = value
        return value

    def thumbnails(self, ids, size=192):
        result = {'thumbnails': {}, 'errors': {}}
        try:
            size = max(64, min(512, int(size)))
            with self._lock:
                selected = {i['id']: i['path'] for i in self._items}
            for item_id in list(ids)[:64]:
                if item_id not in selected:
                    continue
                try:
                    result['thumbnails'][item_id] = self._thumbnail(selected[item_id], size)
                except Exception as exc:
                    result['errors'][item_id] = str(exc)
        except Exception as exc:
            result['error'] = str(exc)
        return result

    def _library_path(self, item):
        return BUILTIN if item['id'] == 'builtin' else self._root / 'watermarks' / Path(item['file']).name

    def _watermark_list(self):
        result = []
        for item in self._library:
            path = self._library_path(item)
            value = {'id': item['id'], 'name': item['name'], 'image_path': '__builtin__' if item['id'] == 'builtin' else str(path)}
            try:
                value['thumbnail'] = self._thumbnail(path, 256, trim=True)
            except Exception as exc:
                value['error'] = str(exc)
            result.append(value)
        return result

    @staticmethod
    def _name(value):
        value = str(value or '').strip()
        if not value or len(value) > 80:
            raise ValueError('名称请填写 1–80 个字符。')
        return value

    def add_watermark(self, name=''):
        try:
            paths = self._window.create_file_dialog(webview.FileDialog.OPEN, allow_multiple=True,
                                                    file_types=('水印图片 (*.png;*.webp;*.jpg;*.jpeg;*.bmp)',))
            if not paths:
                return {'cancelled': True, 'watermarks': self._watermark_list()}
            return self._import_watermarks(paths, name)
        except Exception as exc:
            return {'error': str(exc)}

    def _import_watermarks(self, paths, name=''):
        # Validate the entire selection before registering any asset.
        prepared = []
        for raw in paths:
            path = Path(raw)
            prepare_watermark(Settings(image_path=str(path)))
            data = path.read_bytes()
            prepared.append((path, data, hashlib.sha256(data).hexdigest()))
        with self._lock:
            selected_id = None
            directory = self._root / 'watermarks'
            directory.mkdir(exist_ok=True)
            for path, data, digest in prepared:
                existing = next((w for w in self._library if w.get('sha256') == digest), None)
                if existing:
                    selected_id = existing['id']
                    continue
                title = self._name(name if name and len(prepared) == 1 else path.stem)
                used = {w['name'].casefold() for w in self._library}
                base, n = title, 2
                while title.casefold() in used:
                    title = f'{base[:70]} ({n})'
                    n += 1
                selected_id = uuid.uuid4().hex
                filename = selected_id + path.suffix.lower()
                temp = directory / (filename + '.tmp')
                try:
                    temp.write_bytes(data)
                    os.replace(temp, directory / filename)
                finally:
                    temp.unlink(missing_ok=True)
                self._library.append({'id': selected_id, 'name': title, 'file': filename, 'sha256': digest})
            atomic_json(self._root / 'watermarks.json', self._library)
            return {'watermarks': self._watermark_list(), 'selected_id': selected_id}

    def rename_watermark(self, watermark_id, name):
        try:
            name = self._name(name)
            with self._lock:
                item = next((w for w in self._library if w['id'] == watermark_id), None)
                if not item:
                    raise ValueError('水印素材不存在。')
                if any(w['id'] != watermark_id and w['name'].casefold() == name.casefold() for w in self._library):
                    raise ValueError('已有同名水印，请换一个名称。')
                item['name'] = name
                atomic_json(self._root / 'watermarks.json', self._library)
                return {'watermarks': self._watermark_list()}
        except Exception as exc:
            return {'error': str(exc)}

    def save_preset(self, name, config, preset_id=None):
        try:
            name = self._name(name)
            clean = {k: copy.deepcopy(v) for k, v in config.items() if k not in ('item_ids', 'original', '_asset_snapshot')}
            prepare_watermark(self._watermark_settings(clean))
            with self._lock:
                if any(p['id'] != preset_id and p['name'].casefold() == name.casefold() for p in self._presets):
                    raise ValueError('已有同名预设，请使用其他名称或覆盖该预设。')
                item = next((p for p in self._presets if p['id'] == preset_id), None)
                if preset_id and not item:
                    raise ValueError('预设不存在。')
                if item:
                    item.update(name=name, config=clean)
                else:
                    self._presets.append({'id': uuid.uuid4().hex, 'name': name, 'config': clean})
                atomic_json(self._root / 'watermark_presets.json', self._presets)
                return {'presets': copy.deepcopy(self._presets)}
        except Exception as exc:
            return {'error': str(exc)}

    def delete_preset(self, preset_id):
        with self._lock:
            self._presets = [p for p in self._presets if p['id'] != preset_id]
            atomic_json(self._root / 'watermark_presets.json', self._presets)
            return {'presets': copy.deepcopy(self._presets)}

    # 已弃用。保留按名称调用的兼容入口，新调用请使用 save_preset。
    def rename_preset(self, preset_id, name):
        with self._lock:
            item = next((p for p in self._presets if p['id'] == preset_id), None)
            if not item:
                return {'error': '预设不存在。'}
            return self.save_preset(name, item['config'], preset_id)

    def clear_files(self):
        with self._lock:
            self._items.clear()
            self._save()
        with self._cache_lock:
            self._cache.clear()
        return self._list()

    # 已弃用。保留按名称调用的兼容入口，新调用请使用 add_watermark。
    def choose_watermark(self):
        paths = self._window.create_file_dialog(webview.FileDialog.OPEN, file_types=('水印图片 (*.png;*.webp;*.jpg;*.jpeg;*.bmp)',))
        return paths[0] if paths else None

    def choose_output(self):
        paths = self._window.create_file_dialog(webview.FileDialog.FOLDER)
        if paths:
            self._output = paths[0]
            self._save()
        return self._output

    def _watermark_settings(self, values):
        values = self._resolve_watermark(values)
        values = {k: v for k, v in (values or {}).items() if k in {f.name for f in fields(Settings)}}
        if values.get('image_path', '__builtin__') == '__builtin__':
            values['image_path'] = str(BUILTIN)
        for key, low, high in [('opacity', 1, 100), ('margin', 0, 25), ('angle', -90, 90), ('jpeg_quality', 60, 100)]:
            if key in values:
                values[key] = int(values[key])
                if not low <= values[key] <= high:
                    raise ValueError(f'{key} 超出允许范围。')
        for key in ('width_percent', 'height_percent'):
            if key in values and not (key == 'height_percent' and values[key] is None):
                values[key] = float(values[key])
                if not math.isfinite(values[key]) or not 0.1 <= values[key] <= 100:
                    raise ValueError('水印宽高占比必须在 0.1–100% 之间。')
        for key in ('x_percent', 'y_percent'):
            if key in values:
                values[key] = float(values[key])
                if not math.isfinite(values[key]) or not 0 <= values[key] <= 100:
                    raise ValueError('水印坐标必须在 0–100% 之间。')
        s = Settings(**values)
        if s.kind not in ('图片水印', '文字水印') or s.color not in ('保持原色', '纯白', '纯黑'):
            raise ValueError('水印类型或颜色无效。')
        if s.output_format not in ('无损 PNG（原尺寸）', '保持原格式', '统一为 JPG', '统一为 PNG'):
            raise ValueError('水印导出格式无效。')
        if s.position not in ('左上', '上中', '右上', '左中', '居中', '右中', '左下', '下中', '右下', '自由'):
            raise ValueError('水印位置无效。')
        return s

    def _resolve_watermark(self, values):
        values = copy.deepcopy(values or {})
        if values.get('_asset_snapshot'):
            return values
        if values.get('kind', '图片水印') == '文字水印':
            values['watermark_name'] = str(values.get('watermark_name') or ('文字水印_' + str(values.get('text') or 'AIXKOM')[:40])).strip()
            return values
        watermark_id = values.get('watermark_id')
        if watermark_id:
            item = next((w for w in self._library if w['id'] == watermark_id), None)
            if not item:
                raise ValueError('选中的水印素材不存在，请重新选择。')
            values.update(image_path=str(self._library_path(item)), watermark_name=item['name'])
        elif values.get('image_path', '__builtin__') == '__builtin__':
            item = next(w for w in self._library if w['id'] == 'builtin')
            values.update(image_path=str(BUILTIN), watermark_name=item['name'])
        else:
            values['watermark_name'] = str(values.get('watermark_name') or Path(values['image_path']).stem)
        return values

    def _batch_watermark_configs(self, config):
        """Resolve each selected library asset and freeze its own rendering settings."""
        if 'watermark_configs' in config:
            selections = config['watermark_configs']
            if not isinstance(selections, list):
                raise ValueError('多水印参数必须是列表。')
            if not selections:
                raise ValueError('请至少选择一个水印。')
            selected, seen = [], set()
            for values in selections:
                if not isinstance(values, dict) or not isinstance(values.get('watermark_id'), str) or not values['watermark_id']:
                    raise ValueError('每套水印参数都必须选择素材库中的水印。')
                if values['watermark_id'] in seen:
                    raise ValueError('同一个水印只能选择一次，请合并该水印的参数。')
                seen.add(values['watermark_id'])
                selected.append(copy.deepcopy(values))
        elif 'watermark_ids' in config:
            watermark_ids = config['watermark_ids']
            if not isinstance(watermark_ids, list) or any(not isinstance(w, str) or not w for w in watermark_ids):
                raise ValueError('水印选择必须是素材 ID 列表。')
            if not watermark_ids:
                raise ValueError('请至少选择一个水印。')
            selected = [dict(copy.deepcopy(config), watermark_id=w) for w in dict.fromkeys(watermark_ids)]
        else:
            selected = [copy.deepcopy(config)]
        multi = 'watermark_configs' in config or 'watermark_ids' in config
        resolved = []
        for values in selected:
            if multi and values.get('kind', '图片水印') != '图片水印':
                raise ValueError('分别导出多个水印仅支持素材库中的图片水印。')
            for key in ('watermark_configs', 'watermark_ids', '_asset_snapshot', 'item_ids', 'original'):
                values.pop(key, None)
            values = self._resolve_watermark(values)
            if values.get('kind', '图片水印') == '文字水印':
                values['watermark_id'] = 'text'
            elif not values.get('watermark_id'):
                image_path = self._key(values['image_path'])
                values['watermark_id'] = ('builtin' if image_path == self._key(BUILTIN) else
                                          'external:' + hashlib.sha256(image_path.encode()).hexdigest()[:16])
            values['_asset_snapshot'] = True
            resolved.append(values)
        return resolved

    @staticmethod
    def _output_group(item, watermark):
        group = Path('批量添加水印') / safe_folder_name(watermark.get('watermark_name'), '水印')
        if item.get('import_root') and item.get('import_folder_group'):
            group /= safe_import_folder_group(item['import_folder_group'])
        if str(item.get('category') or '').strip():
            group /= safe_folder_name(item['category'])
        return str(group)

    def _compressor_config(self, config):
        config = copy.deepcopy(config or {})
        config.setdefault('watermark_mode', 'with')
        config.setdefault('compression_target', 'rules')
        config.setdefault('target_percent', 50)
        config['output_layout'] = 'commerce_v12'
        supplied = config.get('watermark', {})
        wm = supplied if supplied.get('_asset_snapshot') else {**self._session.get('watermark', {}), **supplied}
        wm = self._resolve_watermark(wm)
        wm['enabled'] = config['watermark_mode'] != 'without'
        config['watermark'] = wm
        return config

    def _validate_compressor(self, config):
        config = self._compressor_config(config)
        if config.get('output_mode', 'platform') not in ('platform', 'compression', 'both'):
            raise ValueError('输出模式无效。')
        known = {r['key'] for r in self._rule_list()}
        keys = config.get('rule_keys', [])
        if config.get('output_mode') != 'compression' and not keys:
            raise ValueError('请至少选择一种输出规格。')
        if any(k not in known for k in keys):
            raise ValueError('规格已不存在，请重新选择。')
        if config['watermark_mode'] not in ('with', 'without', 'both'):
            raise ValueError('请选择有水印、无水印或两种版本。')
        if config['compression_target'] not in ('rules', 'percent', 'kb'):
            raise ValueError('压缩体积方式无效。')
        percent = float(config['target_percent'])
        if not math.isfinite(percent) or not 1 <= percent <= 100:
            raise ValueError('目标体积百分比必须在 1–100% 之间。')
        for name in ('width', 'height'):
            if not 0 <= int(config.get(name, 0) or 0) <= 16000:
                raise ValueError('尺寸必须在 0 至 16000 像素之间。')
        if not 1 <= float(config.get('target_kb', 3000) or 3000) <= 102400:
            raise ValueError('目标文件体积必须在 1 至 102400 KB 之间。')
        if config.get('watermark', {}).get('enabled'):
            prepare_watermark(self._watermark_settings(config['watermark']))
        return config

    def _engine_request(self, items, config, output, operation='export'):
        config = self._compressor_config(config)
        wm = config['watermark']
        return {'operation': operation, 'rules_path': str(self._rules_path), 'output_dir': output,
                'items': [dict(i, sku=config.get('sku', '').strip() or i.get('sku') or Path(i['path']).parent.name,
                               output_group='',
                               fit_mode=config.get('fit_mode', 'auto')) for i in items],
                'rule_keys': [] if config.get('output_mode') == 'compression' else config.get('rule_keys', []),
                'only_tasks': config.get('only_tasks'), 'settings': config, 'watermark': wm}

    def _execute_engine(self, request, directory, on_event=None):
        if not self._engine.exists():
            raise FileNotFoundError('主图处理组件不存在，请重新解压完整软件文件夹。')
        request_path = Path(directory) / 'request.json'
        atomic_json(request_path, request)
        events = []
        with (Path(directory) / 'stderr.log').open('w', encoding='utf-8') as err:
            process = subprocess.Popen([str(self._engine), str(request_path)], stdout=subprocess.PIPE, stderr=err,
                                       stdin=subprocess.DEVNULL, text=True, encoding='utf-8', errors='replace',
                                       creationflags=getattr(subprocess, 'CREATE_NO_WINDOW', 0))
            if request['operation'] == 'export':
                with self._lock:
                    self._process = process
            try:
                for line in process.stdout:
                    try:
                        event = json.loads(line)
                    except ValueError:
                        continue
                    events.append(event)
                    if on_event:
                        on_event(event)
                code = process.wait()
            finally:
                process.stdout.close()
                if process.poll() is None:
                    process.terminate()
                    try:
                        process.wait(timeout=8)
                    except subprocess.TimeoutExpired:
                        process.kill()
                        process.wait()
        if request['operation'] == 'export':
            with self._lock:
                self._process = None
        # Exit 2 means the worker finished with per-image failures already reported.
        reported_partial_failure = code == 2 and any(e.get('type') == 'done' for e in events) and any(e.get('type') == 'result' and e.get('error') for e in events)
        if code and not reported_partial_failure and not (request['operation'] == 'export' and self._cancel.is_set()):
            reasons = [e.get('error') or e.get('message') for e in events if e.get('type') == 'error']
            detail = next((r for r in reasons if r), '') or (Path(directory) / 'stderr.log').read_text(encoding='utf-8')[-1500:]
            raise RuntimeError(detail or f'图片处理组件退出，代码 {code}。')
        return events

    @staticmethod
    def _data_url(image, max_size=1400):
        if max_size:
            image.thumbnail((max_size, max_size), Image.Resampling.LANCZOS)
        buffer = io.BytesIO()
        image.save(buffer, format='PNG', compress_level=3)
        return 'data:image/png;base64,' + base64.b64encode(buffer.getvalue()).decode('ascii')

    def watermark_preview_source(self, config):
        """Prepare the transparent logo once so the editor can place it over a graded frame."""
        try:
            mark = prepare_watermark(self._watermark_settings(config))
            aspect = mark.width / mark.height
            return {'source_url': self._data_url(mark, max_size=1024), 'source_aspect': aspect}
        except Exception as exc:
            return {'error': str(exc)}

    def preview(self, item_id, tool, config):
        try:
            if tool not in ('compressor', 'watermark'):
                raise ValueError('此工具不支持图片预览。')
            with self._lock:
                self._preview_revision += 1
                revision = self._preview_revision
                item = next((copy.deepcopy(i) for i in self._items if i['id'] == item_id), None)
            if not item:
                raise ValueError('请选择一张商品图片。')
            if config.get('original'):
                image, _ = open_source(item['path'], preview_max=1400)
                return dict(item, url=self._data_url(image))
            if tool == 'compressor':
                config = self._validate_compressor(config)
                config['watermark']['_asset_snapshot'] = True
                stat = os.stat(item['path'])
                key = hashlib.sha256(json.dumps([item['path'], stat.st_mtime_ns, config, self._rules_path.stat().st_mtime_ns], sort_keys=True).encode()).hexdigest()
                with self._cache_lock:
                    cached = self._cache.get(key)
                if cached:
                    return cached
                with self._preview_lock:
                    if revision != self._preview_revision:
                        return {'cancelled': True}
                    with tempfile.TemporaryDirectory(prefix='preview-', dir=self._root) as directory:
                        request = self._engine_request([item], config, directory, 'preview')
                        request['preview_path'] = str(Path(directory) / 'preview.png')
                        events = self._execute_engine(request, directory)
                        event = next((e for e in events if e.get('type') == 'result'), {})
                        if event.get('error'):
                            raise ValueError(event['error'])
                        path = event.get('path') or request['preview_path']
                        image, _ = open_source(path, preview_max=1400)
                        result = dict(event, url=self._data_url(image))
                with self._cache_lock:
                    if len(self._cache) > 6:
                        self._cache.clear()
                    self._cache[key] = result
                return result
            s = self._watermark_settings(config)
            image, _ = open_source(item['path'], preview_max=1600)
            base = prepare_watermark(s)
            result = apply_watermark(image, base, s)
            response = {'url': self._data_url(result), 'width': item['width'], 'height': item['height'],
                        'source_aspect': base.width / base.height}
            if not s.tiled:
                mark, x, y = watermark_layout(image.size, base, s)
                width, height = image.size
                raw_width, raw_height = watermark_dimensions(image.size, base, s)
                response['mark'] = {'left': x / width, 'top': y / height, 'width': mark.width / width,
                                    'height': mark.height / height, 'center_x': (x + mark.width / 2) / width,
                                    'center_y': (y + mark.height / 2) / height, 'raw_width': raw_width / width,
                                    'raw_height': raw_height / height, 'source_aspect': base.width / base.height,
                                    'source_url': self._data_url(base, max_size=None), 'url': self._data_url(mark)}
                response['base_url'] = self._data_url(image)
            return response
        except Exception as exc:
            return {'error': str(exc)}

    def compression_estimate(self, config):
        """Encode the largest selected input with every selected output, without saving files."""
        try:
            with self._lock:
                self._estimate_revision += 1
                revision = self._estimate_revision
                selected_ids = set(config.get('item_ids', [i['id'] for i in self._items]))
                candidates = [copy.deepcopy(i) for i in self._items if i['id'] in selected_ids]
            if not candidates:
                raise ValueError('请先勾选需要压缩的图片。')
            measured = []
            for item in candidates:
                try:
                    stat = Path(item['path']).stat()
                    measured.append((item.get('original_size_bytes') or stat.st_size, stat.st_mtime_ns, item))
                except OSError:
                    continue
            if not measured:
                raise ValueError('已选图片不存在，请重新导入。')
            size, modified, largest = max(measured, key=lambda entry: entry[0])
            config = self._compressor_config(config)
            self._validate_compressor(config)
            watermark_stat = None
            if config['watermark_mode'] != 'without' and config['watermark'].get('kind', '图片水印') == '图片水印':
                stat = Path(config['watermark']['image_path']).stat()
                watermark_stat = (stat.st_size, stat.st_mtime_ns)
            key = hashlib.sha256(json.dumps([largest['path'], size, modified, config,
                                            self._rules_path.stat().st_mtime_ns, watermark_stat],
                                           sort_keys=True).encode()).hexdigest()
            with self._cache_lock:
                cached = self._estimate_cache.get(key)
            if cached:
                return copy.deepcopy(cached)
            with self._estimate_lock:
                if revision != self._estimate_revision:
                    return {'cancelled': True}
                with tempfile.TemporaryDirectory(prefix='estimate-', dir=self._root) as directory:
                    request = self._engine_request([largest], config, directory, 'estimate')
                    events = self._execute_engine(request, directory)
                results = [{k: v for k, v in event.items() if k not in ('type', 'path')}
                           for event in events if event.get('type') == 'result']
                if not results:
                    raise ValueError('未取得实际编码结果，请检查图片和输出规格。')
                percent = float(config['target_percent'])
                original_kb = size / 1024
                target_kb = (original_kb * percent / 100 if config['compression_target'] == 'percent'
                             else float(config.get('target_kb', 3000)) if config['compression_target'] == 'kb' else None)
                response = {'source': {'id': largest['id'], 'name': largest['name'], 'path': largest['path'],
                                       'size_kb': original_kb},
                            'name': largest['name'], 'original_kb': original_kb, 'target_kb': target_kb,
                            'percent': percent, 'compression_target': config['compression_target'],
                            'results': results, 'selected_count': len(candidates)}
                with self._cache_lock:
                    while len(self._estimate_cache) >= 8:
                        self._estimate_cache.pop(next(iter(self._estimate_cache)))
                    self._estimate_cache[key] = response
                if revision != self._estimate_revision:
                    return {'cancelled': True}
                return copy.deepcopy(response)
        except Exception as exc:
            return {'error': str(exc)}

    def start_export(self, tool, config, output):
        try:
            if tool not in ('compressor', 'watermark'):
                raise ValueError('未知工具。')
            with self._lock:
                if self._status['running']:
                    raise ValueError('已有批量任务正在执行，请等待或停止。')
                ids = set(config.get('item_ids', [i['id'] for i in self._items]))
                item_source = self._retry_snapshot if self._retry_snapshot is not None else self._items
                items = [copy.deepcopy(i) for i in item_source if i['id'] in ids]
                if not items:
                    raise ValueError('请至少勾选一张图片。')
                config = copy.deepcopy(config)
                watermarks, watermark_tasks = [], []
                if tool == 'watermark':
                    if self._retry_watermark_plan is not None:
                        watermarks = copy.deepcopy(self._retry_watermark_plan['watermarks'])
                        retry_pairs = set(self._retry_watermark_plan['pairs'])
                    else:
                        watermarks = self._batch_watermark_configs(config)
                        retry_pairs = None
                    watermark_tasks = [{'source': item['path'], 'watermark_id': watermark['watermark_id']}
                                       for item in items for watermark in watermarks
                                       if retry_pairs is None or (item['path'], watermark['watermark_id']) in retry_pairs]
                    if not watermark_tasks:
                        raise ValueError('没有可以导出的图片与水印组合。')
                    for watermark in watermarks:
                        prepare_watermark(self._watermark_settings(watermark))
                else:
                    config = self._compressor_config(config)
                    config['watermark']['_asset_snapshot'] = True
                    self._validate_compressor(config)
                if not str(output).strip():
                    raise ValueError('请选择输出文件夹。')
                self._output = str(Path(output).expanduser().resolve())
                Path(self._output).mkdir(parents=True, exist_ok=True)
                self._save()
                self._cancel.clear()
                self._status = {'id': uuid.uuid4().hex, 'created_at': datetime.now().astimezone().isoformat(),
                                'tool': tool, 'running': True, 'total': len(watermark_tasks) if tool == 'watermark' else len(items), 'done': 0, 'success': 0,
                                'failures': [], 'results': [], 'cancelled': False, 'output': self._output}
                self._last_job = {'tool': tool, 'config': copy.deepcopy(config), 'items': items, 'output': self._output}
                if tool == 'watermark':
                    self._last_job.update(watermarks=watermarks, watermark_tasks=watermark_tasks)
                atomic_json(self._root / 'last_job.json', self._status)
                self._worker = threading.Thread(target=self._run_job, args=(copy.deepcopy(self._last_job),), daemon=True)
                self._worker.start()
            return {'ok': True}
        except Exception as exc:
            return {'error': str(exc)}

    def _record_result(self, result):
        with self._lock:
            self._status['done'] += 1
            self._status['results'].append(result)
            if result.get('error'):
                self._status['failures'].append(result)
            else:
                self._status['success'] += 1
            atomic_json(self._root / 'last_job.json', self._status)

    def _run_job(self, job):
        try:
            if job['tool'] == 'watermark':
                items = {item['path']: item for item in job['items']}
                watermarks = {watermark['watermark_id']: watermark for watermark in job['watermarks']}
                prepared = {}
                for task in job['watermark_tasks']:
                    if self._cancel.is_set():
                        break
                    item = items[task['source']]
                    watermark = watermarks[task['watermark_id']]
                    group = self._output_group(item, watermark)
                    result = {'source': item['path'], 'watermark_id': watermark['watermark_id'],
                              'watermark_name': watermark['watermark_name'], 'category': item.get('category', ''),
                              'output_group': group, 'import_root': item.get('import_root', ''),
                              'import_folder': item.get('import_folder', ''), 'import_folder_group': item.get('import_folder_group', '')}
                    try:
                        if watermark['watermark_id'] not in prepared:
                            try:
                                s = self._watermark_settings(watermark)
                                prepared[watermark['watermark_id']] = (s, prepare_watermark(s))
                            except Exception as exc:
                                prepared[watermark['watermark_id']] = exc
                        prepared_mark = prepared[watermark['watermark_id']]
                        if isinstance(prepared_mark, Exception):
                            raise prepared_mark
                        s, base = prepared_mark
                        path = export_one(Entry(item['path'], item.get('relative_dir', '')), str(Path(job['output']) / group), base, s)
                        with Image.open(path) as image:
                            width, height = image.size
                        result.update(path=str(path), width=width, height=height,
                                      size_kb=round(path.stat().st_size / 1024, 2), compliant=None, warnings=[])
                    except Exception as exc:
                        result.update(path=item['path'], error=str(exc), compliant=False)
                    self._record_result(result)
            else:
                with tempfile.TemporaryDirectory(prefix='job-', dir=self._root) as directory:
                    request = self._engine_request(job['items'], job['config'], job['output'])
                    with self._lock:
                        self._cancel_file = Path(directory) / 'cancel'
                        if self._cancel.is_set():
                            self._cancel_file.touch()
                    request['cancel_file'] = str(self._cancel_file)
                    def event_received(event):
                        if event.get('type') == 'result':
                            self._record_result(event)
                        elif event.get('type') in ('plan', 'start', 'started', 'done') and event.get('total') is not None:
                            with self._lock:
                                self._status['total'] = int(event['total'])
                        elif event.get('type') == 'error':
                            raise RuntimeError(event.get('error') or event.get('message') or '处理失败')
                    self._execute_engine(request, directory, event_received)
        except Exception as exc:
            self._record_result({'source': '', 'path': '', 'error': str(exc), 'compliant': False})
        finally:
            with self._lock:
                self._status.update(running=False, cancelled=self._cancel.is_set())
                self._cancel_file = None
                self._status['total'] = max(self._status['total'], self._status['done'])
                atomic_json(self._root / 'last_job.json', self._status)
                hist = {k: self._status[k] for k in ('id', 'tool', 'created_at', 'output', 'total', 'success', 'cancelled')}
                hist['failed'] = len(self._status['failures'])
                hist['needs_review'] = sum(r.get('compliant') is False and not r.get('error') for r in self._status['results'])
                self._history.insert(0, hist)
                self._history = self._history[:100]
                atomic_json(self._root / 'history.json', self._history)
            if self._closing and self._window:
                self._window.destroy()

    def progress(self, summary_while_running=False):
        with self._lock:
            if summary_while_running and self._status['running']:
                return {**{k: v for k, v in self._status.items() if k not in ('results', 'failures')},
                        'failed_count': len(self._status['failures'])}
            return copy.deepcopy(self._status)

    def stop_export(self):
        self._cancel.set()
        with self._lock:
            if self._cancel_file:
                self._cancel_file.touch(exist_ok=True)
        return {'ok': True}

    def retry_failed(self):
        with self._lock:
            if self._status['running']:
                return {'error': '请等待当前任务结束。'}
            if not self._last_job:
                return {'error': '本次启动没有可重试的任务，请重新选择图片。'}
            paths = {f.get('source') for f in self._status['failures'] if f.get('source')}
            failed = [i for i in self._last_job['items'] if i['path'] in paths]
            if not failed:
                return {'error': '没有可以重试的失败图片。'}
            known = {i['id'] for i in self._items}
            self._items.extend(i for i in failed if i['id'] not in known)
            cfg = copy.deepcopy(self._last_job['config'])
            cfg['item_ids'] = [i['id'] for i in failed]
            if self._last_job['tool'] == 'compressor':
                cfg['only_tasks'] = [{k: f.get(k) for k in ('source', 'rule_key', 'compression_only', 'watermark_variant')}
                                     for f in self._status['failures'] if f.get('source') and f.get('rule_key')]
            else:
                pairs = {(f['source'], f['watermark_id']) for f in self._status['failures']
                         if f.get('source') and f.get('watermark_id')}
                watermark_ids = {watermark_id for _, watermark_id in pairs}
                self._retry_watermark_plan = {
                    'watermarks': [copy.deepcopy(w) for w in self._last_job['watermarks'] if w['watermark_id'] in watermark_ids],
                    'pairs': pairs,
                }
            self._retry_snapshot = failed
            try:
                return self.start_export(self._last_job['tool'], cfg, self._last_job['output'])
            finally:
                self._retry_snapshot = None
                self._retry_watermark_plan = None

    def liveclip_status(self):
        return self._liveclip.status()

    def launch_liveclip(self):
        return self._liveclip.launch()

    def open_liveclip_videos(self):
        return self._liveclip.open_videos()

    def open_output(self, path=None):
        path = str(path or self._output)
        allowed = {self._key(self._output)} if self._output else set()
        allowed.update(self._key(h['output']) for h in self._history if h.get('output'))
        if path and self._key(path) in allowed and Path(path).is_dir():
            if IS_MAC:
                subprocess.Popen(['/usr/bin/open', path])
            else:
                os.startfile(path)
            return {'ok': True}
        return {'error': '输出文件夹不存在。'}

    def history(self):
        return copy.deepcopy(self._history)

    def update_preferences(self, prefs):
        with self._lock:
            self._preferences = {'theme': 'dark' if prefs.get('theme') == 'dark' else 'light',
                                 'reduce_motion': bool(prefs.get('reduce_motion'))}
            atomic_json(self._root / 'preferences.json', self._preferences)
        return self._preferences

    def save_session(self, session):
        with self._lock:
            self._session = copy.deepcopy(session)
            self._session.setdefault('schema_version', 2)
            self._save()
        return {'ok': True}

    def update_rule(self, key, width, height, max_kb):
        try:
            width, height, max_kb = int(width), int(height), int(max_kb)
            if not (16 <= width <= 16000 and 16 <= height <= 16000 and 1 <= max_kb <= 102400):
                raise ValueError('尺寸范围 16–16000 像素，体积范围 1–102400 KB。')
            with self._lock:
                if self._status['running']:
                    raise ValueError('请在批量任务结束后编辑规则。')
                data = read_json(self._rules_path, {})
                found = False
                for platform in data.get('platforms', []):
                    for rule in platform.get('rules', []):
                        if f"{platform['code']}|{rule['image_type']}|{rule['folder_name']}" == key:
                            rule.update(width=width, height=height, max_file_kb=max_kb, ratio=f'{width}:{height}')
                            found = True
                if not found:
                    raise ValueError('规则不存在。')
                atomic_json(self._rules_path.with_suffix('.backup.json'), read_json(self._rules_path, {}))
                atomic_json(self._rules_path, data)
            return {'rules': self._rule_list()}
        except Exception as exc:
            return {'error': str(exc)}

    def save_template(self, tool, config):
        try:
            if tool not in ('compressor', 'watermark'):
                raise ValueError('此工具不使用图片处理模板。')
            clean = {k: v for k, v in config.items() if k not in ('item_ids', 'original')}
            if tool == 'watermark':
                for watermark in self._batch_watermark_configs(clean):
                    prepare_watermark(self._watermark_settings(watermark))
            else:
                self._validate_compressor(clean)
            paths = self._window.create_file_dialog(webview.FileDialog.SAVE, save_filename='AIXKOM处理模板.json', file_types=('处理模板 (*.json)',))
            if not paths:
                return {'cancelled': True}
            path = paths[0] if isinstance(paths, (list, tuple)) else paths
            if not path.lower().endswith('.json'):
                path += '.json'
            atomic_json(Path(path), {'version': 1, 'tool': tool, 'config': clean})
            return {'path': path}
        except Exception as exc:
            return {'error': str(exc)}

    def load_template(self):
        try:
            paths = self._window.create_file_dialog(webview.FileDialog.OPEN, file_types=('处理模板 (*.json)',))
            if not paths:
                return {'cancelled': True}
            data = json.loads(Path(paths[0]).read_text(encoding='utf-8'))
            if data.get('version') == 1 and 'settings' in data:
                data = {'version': 1, 'tool': 'watermark', 'config': data['settings']}
            if data.get('version') != 1 or data.get('tool') not in ('compressor', 'watermark') or not isinstance(data.get('config'), dict):
                raise ValueError('模板格式无效。')
            if data['tool'] == 'watermark':
                for watermark in self._batch_watermark_configs(data['config']):
                    prepare_watermark(self._watermark_settings(watermark))
            else:
                self._validate_compressor(data['config'])
            return {'tool': data['tool'], 'config': data['config']}
        except Exception as exc:
            return {'error': str(exc)}

    def _on_closing(self):
        if self._workbench_active.is_set() or self._account_jobs.action('status',{}).get('state')=='running':
            self._window.minimize()
            return False
        if self._status['running']:
            if self._window.create_confirmation_dialog('任务正在执行', '停止当前任务并关闭工具箱？已生成的图片会保留。'):
                self._closing = True
                self.stop_export()
            return False
        # Dispose the hidden Forms before pywebview exits its WinForms loop.
        # Otherwise their close handlers can keep the profile locked after exit.
        self._local_oauth.close()
        self._dedicated.close()
        return True


def main():
    if len(sys.argv) == 3 and sys.argv[1] == '--portable-check':
        # No AppApi, browser, authorization, network, or production data startup.
        from portable_data import check_portable_data, portable_config
        report_path = Path(sys.argv[2]).resolve()
        try:
            config = portable_config()
            if config and (report_path == config.marker or report_path.is_relative_to(config.root)):
                return 1  # A report must never overwrite a file in the copied data.
            report = check_portable_data()
        except Exception as exc:
            report = {'ok': False, 'mode': 'portable-check', 'error': str(exc)}
        atomic_json(report_path, report)
        return 0 if report['ok'] else 1
    if len(sys.argv) == 3 and sys.argv[1] == '--self-test':
        # Offline release verification: exercise bundled assets and worker without opening UI.
        report_path = Path(sys.argv[2]).resolve()
        try:
            from qianchuan_local_oauth import check_authorization_transport
            check_authorization_transport()
            if IS_MAC:
                from webview.platforms import cocoa
                backend = 'cocoa'
            else:
                from webview.platforms import winforms
                from comtypes.client import CreateObject
                from comtypes.gen import UIAutomationClient
                from doudian_workbench import read_on_sale
                from qianchuan_workbench_scan import read_product_view
                from qianchuan_workbench_form import prepare_draft
                from qianchuan_plan_relations import read_plan_relations
                if not (all(map(callable,(read_on_sale,read_product_view,read_plan_relations,prepare_draft))) and
                        CreateObject(UIAutomationClient.CUIAutomation, interface=UIAutomationClient.IUIAutomation)):
                    raise RuntimeError('Windows Workbench UI Automation is unavailable')
                backend = winforms.renderer
                if backend != 'edgechromium':
                    raise RuntimeError('Microsoft Edge WebView2 runtime is not available')
            with tempfile.TemporaryDirectory(prefix='aixkom-release-') as directory:
                directory = Path(directory)
                fixture = directory / '测试商品.png'
                Image.new('RGB', (300, 400), '#68707a').save(fixture)
                before = hashlib.sha256(fixture.read_bytes()).hexdigest()
                api = AppApi(data_root=directory / 'settings')
                from qianchuan_existing_edit import open_existing_editor, inspect_saved
                hidden_ok = IS_MAC
                grant_storage_ok = IS_MAC
                if not IS_MAC:
                    import ctypes
                    from ctypes import wintypes
                    from qianchuan_grant_store import GrantStore
                    storage = GrantStore(directory / 'test-api-grant')
                    fake_grant = {'mode':'manual', 'token':'offline-package-grant', 'advertiser_id':'123'}
                    revision, _ = storage.update(0, fake_grant)
                    grant_storage_ok = (GrantStore(storage.path.parent).load() == (revision, fake_grant)
                                        and fake_grant['token'].encode() not in storage.path.read_bytes())
                    # No navigation or login during release verification. This exercises the
                    # actual bundled WebView2 loader and verifies the worker remains hidden.
                    try:
                        host = api._dedicated._browser()
                        target = host.call('handle', 'release-test')
                        hidden_ok = (target['pid'] == os.getpid() and not host.call('visible')
                                     and not ctypes.windll.user32.IsWindowVisible(wintypes.HWND(target['hwnd'])))
                    finally:
                        api._dedicated.close()
                workbench_offline_ok = (hidden_ok and all(map(callable,(open_existing_editor,inspect_saved)))
                                        and api.qianchuan_local_oauth('status')['data']['phase']=='idle'
                                        and api.qianchuan_batch_accounts('status',{})['data']['state']=='idle'
                                        and api.qianchuan_workbench_batch('names',{'products':[{'id':'12345678','product_code':'08601'}],'naming_date':'2026-11-30'})['data']['rows'][0]['plan_name']=='08601 26.11.30'
                                        and api.qianchuan_lookup_settings('codes',{'owner':'','product_ids':['12345678']})=={'ok':True,'data':{'styles':{}}}
                                        and api.qianchuan_workbench_batch('names',{'products':['12345678'],'missing_code':'product_id','naming_date':'2026-11-30'})['data']['rows'][0]['plan_name']=='商品12345678 26.11.30'
                                        and api.qianchuan_existing_plan('status',{}) == {'ok':True,'data':None}
                                        and api.qianchuan_workbench_receipt('status',{}) == {'ok':True,'data':{'rows':[]}}
                                        and api.qianchuan_workbench_batch('status',{})['data']['rows']==[]
                                        and len(api.qianchuan_workbench_lookup('accounts',{})['data']['accounts']) == 2
                                        and api.qianchuan_workbench_roi('invalid',{})['ok'] is False)
                profile_id = 'MS4wLjABAAAAofflineprofile'
                test_uid = '98765432101234567890'
                profile_url = 'https://www.douyin.com/user/' + profile_id + '?uid=42'
                shop = {'goto_url': f'sslocal://goods/shop?uid={test_uid}&sec_uid={profile_id}'}
                uid_lookup_ok = (uid_lookup.parse_input(profile_url) == ('sec_uid', profile_id)
                                 and uid_lookup.numeric_uid({'sec_uid': profile_id, 'card_entries': [shop]})[0] == test_uid
                                 and api.query_uid('https://www.douyin.com/video/123')['code'] == 'profile_required')
                api._add_paths([fixture])
                config = {'image_path': '__builtin__', 'color': '纯黑', 'opacity': 80}
                started = api.start_export('watermark', config, str(directory / '水印结果'))
                if started.get('error'):
                    raise RuntimeError(started['error'])
                api._worker.join(60)
                watermark = api.progress()
                second_mark = directory / '独立红标.png'
                Image.new('RGBA', (24, 12), (255, 0, 0, 255)).save(second_mark)
                second_id = api._import_watermarks([second_mark], '独立红标')['selected_id']
                overlay = api.watermark_preview_source({'watermark_id': second_id})
                with Image.open(io.BytesIO(base64.b64decode(overlay['source_url'].split(',', 1)[1]))) as logo:
                    grade_overlay_ok = overlay['source_aspect'] == 2 and logo.getpixel((12, 6)) == (255, 0, 0, 255)
                multi_config = {'watermark_configs': [
                    {'watermark_id': 'builtin', 'width_percent': 20, 'position': '自由',
                     'x_percent': 20, 'y_percent': 50, 'color': '纯黑', 'opacity': 100},
                    {'watermark_id': second_id, 'width_percent': 30, 'height_percent': 15,
                     'position': '自由', 'x_percent': 80, 'y_percent': 60, 'opacity': 100},
                ]}
                started = api.start_export('watermark', multi_config, str(directory / '多水印结果'))
                if started.get('error'):
                    raise RuntimeError(started['error'])
                api._worker.join(60)
                multi_watermark = api.progress()
                multi_pixels_ok = False
                red_result = next((r for r in multi_watermark['results'] if r.get('watermark_id') == second_id and not r.get('error')), None)
                if red_result:
                    with Image.open(red_result['path']) as image:
                        multi_pixels_ok = (image.size == (300, 400) and image.convert('RGB').getpixel((240, 240)) == (255, 0, 0)
                                           and image.convert('RGB').getpixel((60, 200)) == (104, 112, 122))
                multi_watermark_ok = (multi_watermark['total'] == 2 and multi_watermark['success'] == 2
                                      and not multi_watermark['running'] and not multi_watermark['failures']
                                      and {r.get('watermark_id') for r in multi_watermark['results']} == {'builtin', second_id}
                                      and len({r.get('watermark_name') for r in multi_watermark['results']}) == 2
                                      and multi_pixels_ok)
                keys = [r['key'] for r in api._rule_list() if r['platform_code'] == 'douyin' and r['width'] == r['height']][:1]
                if not keys:
                    raise RuntimeError('Bundled Douyin rules are missing')
                combined_config = {'output_mode': 'platform', 'rule_keys': keys, 'fit_mode': 'contain', 'padding': 'solid',
                                   'watermark': {'watermark_id': second_id, 'position': '右中', 'width_percent': 20,
                                                 'opacity': 100, 'margin': 0}}
                preview = api.preview(api._items[0]['id'], 'compressor', combined_config)
                started = api.start_export('compressor', combined_config, str(directory / '组合结果'))
                if started.get('error'):
                    raise RuntimeError(started['error'])
                api._worker.join(60)
                combined = api.progress()
                content_anchor_ok = False
                if combined['success'] == 1:
                    with Image.open(combined['results'][0]['path']) as square:
                        rgb = square.convert('RGB')
                        # A 3:4 photo fills the middle 75% of this square. The right-aligned
                        # swatch spans x=.725 to .875. Its former canvas anchor was .80 to 1.
                        inside = rgb.getpixel((int(rgb.width * .77), rgb.height // 2))
                        padding = rgb.getpixel((int(rgb.width * .94), rgb.height // 2))
                        content_anchor_ok = (rgb.width == rgb.height and inside[0] > 220 and max(inside[1:]) < 40
                                             and min(padding) > 235)
                try:
                    source_id = api._items[0]['id']
                    adjusted = {'light.exposure': 1.0}
                    grade_preview = api.grade_preview(source_id, adjusted, 256)
                    grade = api.grade_stage(source_id, adjusted)
                    if 'error' in grade:
                        raise ValueError(grade['error'])
                    with Image.open(grade['item']['path']) as image:
                        grade_ok = (image.size == (300, 400) and image.convert('RGB').getpixel((150, 200))[1] > 117
                                    and bool(grade_preview.get('url')) and grade['item']['original_size_bytes'] == fixture.stat().st_size)
                finally:
                    api._close_grade_services()
                liveclip_bundle_ok = IS_MAC or not getattr(sys, 'frozen', False) or (
                    has_liveclip_app(ROOT / 'liveclip' / 'app') and
                    (ROOT / 'liveclip' / 'models' / 'whisper' / 'ggml-model.bin').is_file())
                ok = (grant_storage_ok and workbench_offline_ok and grade_ok and grade_overlay_ok and uid_lookup_ok and
                      liveclip_bundle_ok and
                      content_anchor_ok and multi_watermark_ok and watermark['success'] == 1 and not watermark['running'] and
                      combined['success'] == 1 and not combined['running'] and
                      not watermark['failures'] and not combined['failures'] and
                      bool(preview.get('url')) and before == hashlib.sha256(fixture.read_bytes()).hexdigest())
                atomic_json(report_path, {'ok': ok, 'frozen': bool(getattr(sys, 'frozen', False)),
                                         'qianchuan_https_ready': True,
                                         'qianchuan_grant_storage_ok':grant_storage_ok if not IS_MAC else None,
                                         'qianchuan_workbench_offline_ok':workbench_offline_ok,
                                         'dedicated_webview_hidden':hidden_ok if not IS_MAC else None,
                                         'uid_lookup_offline_ok': uid_lookup_ok,
                                         'liveclip_bundle_ok': liveclip_bundle_ok,
                                         'content_anchor_ok': content_anchor_ok,
                                         'desktop_backend': backend, 'grade_ok': grade_ok,
                                         'grade_overlay_ok': grade_overlay_ok,
                                         'watermark': watermark, 'combined': combined,
                                         'multi_watermark': multi_watermark, 'multi_watermark_ok': multi_watermark_ok,
                                         'preview_ok': bool(preview.get('url')), 'rules': len(api._rule_list()),
                                         'original_unchanged': before == hashlib.sha256(fixture.read_bytes()).hexdigest()})
                return 0 if ok else 1
        except Exception as exc:
            atomic_json(report_path, {'ok': False, 'error': str(exc)})
            return 1
    root = default_data_root()
    qianchuan = '--qianchuan' in sys.argv
    if os.name != 'nt':
        return _run_desktop(root, qianchuan)
    from desktop_instance import DesktopInstance
    with DesktopInstance(root) as instance:
        if instance.acquire_or_activate(qianchuan):
            return _run_desktop(root, qianchuan, instance)
        return 0


def _run_desktop(root, qianchuan, instance=None):
    from portable_data import initialize_portable_data
    initialize_portable_data(root)
    api = AppApi(data_root=root)
    if qianchuan:
        api._session['tool'] = 'qianchuan'
    from preview_media import PreviewMedia
    api._preview_media = PreviewMedia(ROOT / 'ui_dist')
    api._window = webview.create_window(APP_NAME, url=api._preview_media.app, js_api=api, width=1440, height=900,
                                       min_size=(1100, 700), background_color='#f6f6f7')
    def on_closing():
        if instance:
            instance.set_closing(True)
        accepted = False
        try:
            accepted = api._on_closing()
            return accepted
        finally:
            if instance and not accepted:
                instance.set_closing(False)
    api._window.events.closing += on_closing
    from native_drop import bind_native_drop
    api._window.events.loaded += lambda: bind_native_drop(api._window)
    if instance:
        from desktop_instance import activate_window
        api._window.events.loaded += lambda: instance.listen(partial(activate_window, api._window))
    try:
        webview.start(gui='cocoa' if IS_MAC else 'edgechromium')
    finally:
        api._local_oauth.close()
        api._dedicated.close()
        api._close_grade_services()


if __name__ == '__main__':
    sys.exit(main())
