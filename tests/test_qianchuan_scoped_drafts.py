from contextlib import nullcontext
import json
import sys
import time
import tempfile
import unittest
from pathlib import Path
from unittest.mock import Mock, patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'source'))
from qianchuan_service import QianchuanService
from qianchuan_roster_cache import RosterCache, local_user_key
from qianchuan_workbench_form import scoped_draft


class ScopedDraftTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.database = QianchuanService(Path(tmp.name)).database
        self.user = self.enter_user()
        self.owner = '100001'
        self.pid = '200001'
        self.batch = 'a' * 32
        self.session = Mock()
        self.session.require_ready.return_value = self.owner
        self.session.page.side_effect = lambda *args: nullcontext((None,self.session.require_ready.return_value))
        self.reader = Mock()
        self.reader.catalog.return_value = {'items':[{'id':self.pid}], 'complete':True}
        self.data = dict(advertiser_id=self.owner,purpose='batch_create',
                         form=dict(product_ids=[self.pid],roi=3))

    def enter_user(self):
        ctx = patch('qianchuan_roster_cache.local_user_key',return_value='user1')
        self.addCleanup(ctx.stop)
        return ctx.start()

    def call(self,action,**changes):
        return scoped_draft(self.database,self.session,self.reader,action,{**self.data,**changes})

    def test_scopes_and_switch(self):
        self.call('save_draft')
        self.assertEqual(self.call('restore_draft')['form']['roi'],'3')
        with self.assertRaisesRegex(ValueError,'没有草稿'):
            self.call('restore_draft',purpose='gap_fill')
        self.session.require_ready.return_value = '100002'
        with self.assertRaisesRegex(ValueError,'切回'):
            self.call('restore_draft')
        with self.assertRaisesRegex(ValueError,'没有草稿'):
            self.call('restore_draft',advertiser_id='100002')
        self.session.require_ready.return_value = self.owner
        self.user.return_value = 'user2'
        with self.assertRaisesRegex(ValueError,'没有草稿'):
            self.call('restore_draft')

    def test_input_allowlist_and_legacy(self):
        with self.database() as db:
            db.execute("INSERT INTO qc_preferences VALUES('','batch_create','{}')")
        with self.assertRaisesRegex(ValueError,'没有草稿'):
            self.call('restore_draft')
        self.call('save_draft',form={**self.data['form'],'cookie':'placeholder','submitted':True})
        with self.database() as db:
            raw = db.execute("SELECT value FROM qc_preferences WHERE account LIKE 'workbench_draft_v1:%'").fetchone()[0]
        self.assertEqual(json.loads(raw),dict(batch_id=None,form=dict(product_ids=[self.pid],roi='3')))

    def test_missing_product_and_incomplete_catalog(self):
        self.call('save_draft')
        self.reader.catalog.return_value = dict(items=[],complete=True)
        with self.assertRaisesRegex(ValueError,'1 款'):
            self.call('restore_draft')
        self.reader.catalog.return_value['complete'] = False
        with self.assertRaisesRegex(ValueError,'重新连接'):
            self.call('restore_draft')

    def test_batch_states_and_receipt(self):
        with self.database() as db:
            db.execute('INSERT INTO qc_workbench_batches VALUES(?,?,?,?,0)',(self.batch,self.owner,'{}',0))
            db.execute("INSERT INTO qc_workbench_batch_items VALUES(?,0,?,?,'item','ready','','')",
                       (self.batch,self.owner,self.pid))
        self.call('save_draft',batch_id=self.batch)
        self.assertEqual(self.call('restore_draft')['batch_id'],self.batch)
        for stage,reason in [('published','已发布'),('void','作废'),('sending','占用')]:
            with self.database() as db:
                db.execute('UPDATE qc_workbench_batch_items SET stage=?',(stage,))
            with self.assertRaisesRegex(ValueError,reason):
                self.call('restore_draft')
        with self.database() as db:
            db.execute("UPDATE qc_workbench_batch_items SET stage='ready'")
            db.execute("INSERT INTO qc_workbench_plan_names VALUES('item','display',1,NULL)")
        with self.assertRaisesRegex(ValueError,'核对回执'):
            self.call('restore_draft')

    def test_roster_user_and_advertiser(self):
        cache = RosterCache(self.database)
        cache.remember(self.owner,self.pid,[],1,{},False)
        self.assertIn(self.pid,cache.observations(self.owner,[self.pid],[])[0])
        self.assertEqual(cache.observations('100002',[self.pid],[]),({},{}))
        self.user.return_value = 'user2'
        self.assertEqual(cache.observations(self.owner,[self.pid],[]),({},{}))

    def test_legacy_hold_deadline_and_clear(self):
        cache = RosterCache(self.database)
        deadline = time.time() + 3600
        legacy = ('limit', 'legacy', deadline)
        with self.database() as db:
            cache._tables(db)
            db.execute('INSERT INTO qc_roster_api_hold VALUES(?,?,?,?)', (self.owner, *legacy))
        self.assertEqual(cache.api_hold(self.owner), legacy)
        cache.hold_api(self.owner, ('pause', 'new', deadline - 100))
        self.assertEqual(cache.api_hold(self.owner), ('pause', 'new', deadline))
        with self.database() as db:
            db.execute('UPDATE qc_roster_api_hold SET retry_at=? WHERE owner=?',
                       (deadline + 100, self.owner))
        self.assertEqual(cache.api_hold(self.owner), ('limit', 'legacy', deadline + 100))
        later = ('pause', 'new', deadline + 200)
        cache.hold_api(self.owner, later)
        self.assertEqual(cache.api_hold(self.owner), later)
        cache.clear_api(self.owner)
        self.assertIsNone(cache.api_hold(self.owner))

    def test_windows_identity_failure(self):
        with patch('qianchuan_roster_cache.os.name', 'nt'), patch(
                'qianchuan_roster_cache.ctypes.windll', create=True) as libraries:
            libraries.advapi32.OpenProcessToken.return_value = 0
            with self.assertRaisesRegex(ValueError, '重新登录 Windows'):
                local_user_key()

    def test_other_user_cannot_restore_draft_or_read_hold(self):
        cache = RosterCache(self.database)
        for current, other in [('batch_create', 'gap_fill'), ('gap_fill', 'batch_create')]:
            self.user.return_value = current
            self.call('save_draft', purpose=current)
            cache.hold_api(current, ('pause', 'temporary', 900))
            self.user.return_value = other
            self.assertIsNone(cache.api_hold(current))
            with self.assertRaisesRegex(ValueError, '没有草稿'):
                self.call('restore_draft', purpose=current)

    def test_desktop_dispatch_rechecks_session_before_return(self):
        from desktop import AppApi
        api = Mock()
        api._qianchuan.database = self.database
        api._dedicated = self.session
        api._dedicated_reader = self.reader
        api._workbench_access.side_effect = nullcontext
        api._workbench_error = AppApi._workbench_error.__get__(api)
        api._batch_progress = Mock()
        dispatch = AppApi.qianchuan_workbench_batch.__get__(api)
        self.assertTrue(dispatch('save_draft',self.data)['ok'])
        self.assertEqual(dispatch('restore_draft',self.data)['data']['form']['product_ids'],[self.pid])
        self.session.require_ready.side_effect = [self.owner,'100002']
        result = dispatch('restore_draft',self.data)
        self.assertFalse(result['ok'])
        self.assertIn('刷新',result['error'])
