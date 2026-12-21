"""A product cannot be sent twice while the other submission channel awaits its receipt."""
import json
import time
import unittest
from contextlib import contextmanager

import test_qianchuan_api_plan_groups as fixtures
from qianchuan_creation_claims import verified_api_handles
from qianchuan_workbench_batch import WorkbenchBatch


class CrossChannelClaims(unittest.TestCase):
    def setUp(self):
        self.api=fixtures.ApiGroups()
        self.api.setUp()
        self.addCleanup(self.api.doCleanups)
        self.db=self.api.service.database
        self.owner=self.api.platform.advertiser_id
        self.pid=self.api.pid
        self.handles=self.api.handles
        self.clicks=[]
        self.prior=[]
        self.after_prepare=None
        self.web=WorkbenchBatch(self.db,self.prepare,self.view,final_plans=self.check)

    def check(self,owner,products,handles,**unused):
        return {self.pid:dict(action='new',preflight=dict(source='web_product_filter',complete=True,
            account_id=owner,account_ids=sorted(handles),product_id=self.pid,checked_at=time.time(),
            total=len(self.prior),prior_plan_ids=self.prior.copy()))}

    @contextmanager
    def prepare(self,req):
        proof=dict(staged=True,stage='filled',product_id=self.pid,account_id=self.owner,author_ids=req['account_ids'],
                   budget_verified=True,roi_verified=True,budget=req['budget'],roi=req['roi'],plan_name=req['plan_name'],
                   settings=dict(auto_accounts=False,auto_budget=False))
        if self.after_prepare:
            self.after_prepare()
        def submit():
            self.clicks.append(req['account_ids'])
            return '8000000000000001'
        yield proof,submit

    @contextmanager
    def view(self):
        yield self

    @property
    def account(self):
        return self.owner

    def find(self,ref):
        return {'id':ref['acknowledged_id'],'state':'active'}

    def web_preview(self,targets=None,split=True):
        return self.web.preview(dict(advertiser_id=self.owner,product_ids=[self.pid],account_ids=self.handles,
            independent_account_ids=self.handles if split else [],product_target_accounts={self.pid:targets or self.handles},
            budget=300,roi=7.99))

    def api_preview(self,ids=None,split=True):
        return self.api.preview(account_ids=ids or self.api.ids,independent_account_ids=(ids or self.api.ids) if split else [],
            lookup_handles=[self.handles[self.api.ids.index(i)] for i in (ids or self.api.ids)],pause_when_empty=False)

    def test_api_final_claim_notices_web_submission_and_holds_disjoint_groups_of_same_product(self):
        web=self.web_preview()
        pending=web['rows'][0]['item_id']
        preview=self.api_preview()
        original=self.api.platform.plans
        def check(**query):
            result=original(**query)
            if query.get('single_product_only'):
                with self.db() as db:
                    db.execute("UPDATE qc_workbench_batch_items SET stage='sending' WHERE name=?",(pending,))
                    db.execute("UPDATE qc_workbench_plan_names SET submitted=? WHERE tracking=?",(time.time(),pending))
            return result
        self.api.platform.plans=check
        self.assertEqual([r['status'] for r in self.api.publish(preview)],['skipped','skipped'])
        self.assertEqual(self.api.sent,[])
        self.assertEqual(self.api_preview(['21'])['rows'][0]['action'],'skip')

    def test_web_final_claim_holds_sibling_groups_of_unacknowledged_api_product(self):
        web=self.web_preview()
        api=self.api_preview(['21'])
        class UncertainReceipt(RuntimeError):
            definitive = True  # An unrelated exception flag does not prove rejection.

        claims_at_submit=[]
        def uncertain(*unused):
            with self.db() as db:
                claims_at_submit.extend(
                    tuple(claim) for claim in db.execute('SELECT plan,stage FROM qc_api_plan_groups'))
            raise UncertainReceipt('模拟回执遗失')
        self.api.platform.create=uncertain
        def registered():
            self.after_prepare=None
            self.assertEqual(self.api.publish(api)[0]['status'],'unknown')
        self.after_prepare=registered
        done=self.web.publish(web['batch_id'],expected_items=[r['item_id'] for r in web['rows']])
        self.assertEqual(len(claims_at_submit),1)
        self.assertIsNone(claims_at_submit[0][0])
        self.assertIn(claims_at_submit[0][1],('pending','pending_named'))
        self.assertEqual([r['status'] for r in done['rows']],['needs_draft','needs_draft'])
        self.assertEqual(done['held_count'],2)
        self.assertTrue(all(r['blocked_by_receipt'] for r in done['rows']))
        self.assertEqual(self.clicks,[])
        self.assertEqual(self.web_preview(self.handles[:1])['rows'][0]['status'],'skipped')

    def test_invalid_api_ack_keeps_occupancy_until_late_receipt_confirms_scope(self):
        create=self.api.platform.create
        official={}
        def no_ack(*args):
            plan=create(*args)
            official.update({plan:self.api.platform.plans_by_id.pop(plan)})
            return None
        self.api.platform.create=no_ack
        def preview():
            return self.api.service.dispatch('preview',dict(product_ids=[self.pid],account_ids=self.api.ids,
                independent_account_ids=self.api.ids,budget=300,roi=7.99,pause_when_empty=False))
        result=self.api.publish(preview())
        self.assertEqual([r['status'] for r in result],['unknown','skipped'])
        self.assertTrue(all(r['status']=='skipped' or r['blocked_by_receipt'] for r in self.web_preview()['rows']))
        self.api.platform.plans_by_id.update(official)
        self.api.service.dispatch('scan',{})
        with self.db() as db:
            claim=db.execute('SELECT plan,stage FROM qc_api_plan_groups').fetchone()
            scope=db.execute('SELECT plan,handles FROM qc_api_creation_scopes').fetchone()
        self.assertEqual(tuple(claim),(next(iter(official)),'created'))
        self.assertEqual(tuple(scope),(claim['plan'],json.dumps(self.handles[:1])))
        self.assertEqual(len(self.api.sent),1)

    def test_api_explicit_rejection_releases_attempt_for_a_new_submission(self):
        from qianchuan_write import WriteRejected
        create=self.api.platform.create
        def reject(*args):
            raise WriteRejected('平台明确拒绝')
        self.api.platform.create=reject
        options=dict(account_ids=self.api.ids[:1],independent_account_ids=self.api.ids[:1],pause_when_empty=False)
        result=self.api.publish(self.api.preview(**options))
        self.assertEqual([row['status'] for row in result],['failed'])
        with self.db() as db:
            self.assertIsNone(db.execute('SELECT plan FROM qc_api_plan_groups').fetchone())
            self.assertIsNone(db.execute('SELECT plan FROM qc_api_creation_scopes').fetchone())
        self.api.platform.create=create
        self.assertEqual(self.api.publish(self.api.preview(**options))[0]['status'],'created')
        self.assertEqual(len(self.api.sent),1)

    def test_legacy_shared_writes_and_records_without_a_handle_mapping_remain_reserved(self):
        with self.db() as db:
            db.execute('INSERT INTO qc_creations VALUES(?,?,?,NULL,?,?)',(self.owner,self.pid,'历史提交','pending_named',0))
        self.assertEqual(self.web_preview()['counts'],{'skipped':2})
        with self.db() as db:
            db.execute('DELETE FROM qc_creations')
        def uncertain(*unused):
            raise RuntimeError('模拟回执遗失')
        self.api.platform.create=uncertain
        self.assertEqual(self.api.publish(self.api_preview(split=False))[0]['status'],'unknown')
        self.assertEqual(self.web_preview()['counts'],{'skipped':2})
        with self.db() as db:
            db.execute('DELETE FROM qc_creations')
            db.execute('INSERT INTO qc_api_plan_groups VALUES(?,?,?, ?,NULL,?,?)',
                       (self.owner,self.pid,json.dumps(['21']),'旧分组','pending_named',0))
        self.assertEqual(self.web_preview()['counts'],{'skipped':2})

    def test_settled_record_without_mapping_requires_the_official_group_specific_prior_plan(self):
        plan='7500000000000003'
        with self.db() as db:
            db.execute("INSERT INTO qc_creations VALUES(?,?,?,?,'created',0)",(self.owner,self.pid,'旧记录',plan))
        first=self.web_preview(self.handles[:1])
        self.assertEqual(self.web.publish(first['batch_id'],expected_items=[first['rows'][0]['item_id']])['counts'],{'skipped':1})
        self.prior=[plan]
        second=self.web_preview(self.handles[:1])
        self.assertEqual(self.web.publish(second['batch_id'],expected_items=[second['rows'][0]['item_id']])['counts'],{'published':1})
        self.assertEqual(self.clicks,[self.handles[:1]])

    def test_api_identity_does_not_use_a_display_name_numeric_fallback_or_conflicting_public_ids(self):
        self.assertEqual(verified_api_handles([{'id':'21','name':'example'}],['21']),[])
        self.assertEqual(verified_api_handles([{'id':'21','show_id':'Name'},{'id':'22','show_id':'name'}],['21']),[])
        self.assertEqual(verified_api_handles([{'id':'21','show_id':'Name'},{'id':'21','show_id':'other'}],['21']),[])
        self.assertEqual(verified_api_handles([{'id':'21','show_id':'00123'}],['21']),['00123'])


if __name__=='__main__':
    unittest.main()
