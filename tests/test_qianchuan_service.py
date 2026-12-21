import copy
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0,str(Path(__file__).resolve().parents[1] / 'source'))
from qianchuan_service import QianchuanService


def page(items):
    return {'items':copy.deepcopy(items),'complete':True,'warnings':[]}


def setUpModule():
    import qianchuan_account_lookup as lookup
    import qianchuan_account_registry as registry
    from unittest.mock import patch
    fixtures = (
        dict(id='samplealpha1', name='示例账号甲', official_name='示例账号甲', verified_name=True),
        dict(id='demo002', name='示例账号乙', official_name='示例账号乙', verified_name=True),
    )
    for module in (lookup, registry):
        account_patch = patch.object(module, 'ACCOUNTS', fixtures)
        account_patch.start()
        unittest.addModuleCleanup(account_patch.stop)


class Platform:
    def __init__(self, aid):
        self.advertiser_id=aid
        self.catalog_rows=[{'id':pid,'name':'商品'+pid} for pid in ('11','12')]
        self.plans_by_id={}
        self.video_counts={('11','21'):0,('11','22'):2,('12','21'):1,('12','22'):0}
        self.write_count=0
        self.fail_pause=False
        self.uncertain=False
        self.fail_roi=False
        self.remote_change=0
        self.occupied=False

    def validate(self):
        return {'id':self.advertiser_id}

    def plans(self):
        return {**page(list(self.plans_by_id.values())),'history_complete':False}

    def catalog(self):
        return page(self.catalog_rows)

    def accounts(self,pid):
        return page([dict(id=aid,name='号'+aid,eligible=True,authorized=True,mall=aid=='21',
                          limited=False,occupied=self.occupied) for aid in ['21','22']])

    def videos(self,pid,aid):
        n=self.video_counts[pid,aid]
        if n is None:
            return {'items':[], 'complete':False, 'warnings':['查询中断']}
        return page([{'id':pid+aid+str(i)} for i in range(n)])

    def create(self,pid,aids,materials,settings,name):
        self.write_count+=1
        plan_id=str(100+self.write_count)
        self.plans_by_id[plan_id]=dict(id=plan_id,name=name,plan_type='OVERALL_PROJECT',roi=settings['roi'],
            budget=settings['budget'],products=[pid],accounts=aids,coverage=[{'product_id':pid,'mall':True}],
            status='ENABLE',whole_shop=False,modify_time='2020-01-01 09:00:00',
            deep_external_action='AD_CONVERT_TYPE_LIVE_PURE_PAY_ROI',smart_bid_type='SMART_BID_CUSTOM')
        if self.uncertain:
            raise RuntimeError('response lost')
        return plan_id

    def pause(self,pid):
        if self.fail_pause:
            raise RuntimeError('paused response missing')
        self.plans_by_id[pid]['status']='DISABLE'

    def roi_last_changed(self, pid):
        return self.remote_change

    def update_roi(self,pid,roi):
        if self.fail_roi:
            raise ValueError('拒绝')
        self.plans_by_id[pid]['roi']=roi


class CampaignTests(unittest.TestCase):
    def setUp(self):
        self.tmp=tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.platforms={'1':Platform('1'),'2':Platform('2')}
        self.p=self.platforms['1']
        self.now=1800000000
        self.s=self.service()
        self.connect()

    def service(self):
        return QianchuanService(Path(self.tmp.name),lambda token,aid:self.platforms[aid],lambda client:client,lambda:self.now)

    def connect(self, peers=None):
        self.s.dispatch('connect',{'advertiser_id':'1','token':'test-token','compare_ids':peers or []})

    def preview(self, accounts=None, pids=None, **extra):
        return self.s.dispatch('preview',dict(product_ids=pids or ['11','12'],account_ids=accounts or ['21'],
            budget=300,roi=4.5,**extra))

    def publish(self, p):
        return self.s.dispatch('publish',{'preview_id':p['preview_id']})['rows']

    def test_api_named_plan_uses_one_row_for_the_two_selected_accounts(self):
        pid='2000000000000002686'
        self.p.catalog_rows=[{'id':pid,'name':'西装'}]
        self.p.video_counts[pid,'21']=self.p.video_counts[pid,'22']=0
        naming={'products':[{'id':pid,'product_code':'008F+008K'}],'naming_date':'2026-11-30'}
        preview=self.preview(['21','22'],[pid],naming=naming)
        self.assertEqual(len(preview['rows']),1)
        self.assertEqual(preview['rows'][0]['accounts'],['21','22'])
        self.assertEqual(preview['rows'][0]['plan_name'],'008F+008K 26.11.30')
        self.assertEqual(self.p.write_count,0)
        result=self.publish(preview)
        self.assertEqual(self.p.plans_by_id[result[0]['plan_id']]['name'],'008F+008K 26.11.30')
        self.assertEqual(self.p.write_count,1)

    def test_switch_discards_old_previews_and_rejects_delayed_requests(self):
        preview = self.preview()
        self.s.dispatch('connect', {'advertiser_id': '2', 'token': 'second-token'})
        with self.assertRaisesRegex(ValueError, '投放账户已经切换'):
            self.s.dispatch('save_template', {'expected_advertiser_id': '1', 'budget': '700'})
        with self.assertRaises(ValueError):
            self.publish(preview)
        self.assertIsNone(self.s.dispatch('status', {})['template'])
        self.assertEqual([p.write_count for p in self.platforms.values()], [0, 0])
        self.assertFalse(self.s.disconnect_if_token('test-token'))
        self.assertEqual(self.s.dispatch('status', {})['advertiser_id'], '2')
        self.assertTrue(self.s.disconnect_if_token('second-token'))
        self.assertFalse(self.s.dispatch('status', {})['connected'])

    def test_selected_handle_preview_and_publish_recheck_distinguish_third_party_from_partial(self):
        pid='2000000000000002686'
        handles=['samplealpha1','demo002']
        self.p.catalog_rows=[{'id':pid,'name':'西装'}]
        self.p.video_counts[pid,'21']=self.p.video_counts[pid,'22']=0
        roster=[dict(id=aid,show_id=h,eligible=True,authorized=True,mall=True,occupied=False,limited=False)
                for aid,h in zip(['21','22'],handles)]
        self.p.accounts=lambda product:page(roster)
        def plan(plan_id,aid,handle):
            return dict(id=plan_id,name=handle,accounts=[aid],products=[pid],detail_complete=True,
                        status='DISABLE',whole_shop=False,account_profiles={aid:{'handle':handle}},
                        coverage=[{'product_id':pid,'account_id':aid,'mall':True}])
        rows=[plan('5010000000000001','23','other')]
        self.p.plans=lambda **query:{**page(rows),'history_complete':True}
        with self.s.database() as db:
            db.execute('INSERT INTO qc_creations VALUES (?,?,?,?,?,?)',('1',pid,'旧计划',rows[0]['id'],'paused',1))
        preview=self.preview(['21','22'],[pid],lookup_handles=handles)
        self.assertEqual(preview['rows'][0]['action'],'active')
        mismatch=self.preview(['22','21'],[pid],lookup_handles=handles)
        self.assertEqual(mismatch['rows'][0]['action'],'skip')
        preview=self.preview(['21','22'],[pid],lookup_handles=handles)
        rows.append(plan('5010000000000002','22',handles[1]))
        [outcome]=self.publish(preview)
        self.assertEqual(outcome['status'],'skipped')
        self.assertIn('补号',outcome['message'])
        rows.append(plan('5010000000000003','21',handles[0]))
        both=self.preview(['21','22'],[pid],lookup_handles=handles)
        self.assertIn('均已',both['rows'][0]['reason'])
        self.assertEqual(self.p.write_count,0)
        del rows[1:]
        self.p.create=lambda *unused:'5010000000000004'
        [created]=self.publish(self.preview(['21','22'],[pid],lookup_handles=handles))
        self.assertEqual((created['status'],created['plan_id']),('created','5010000000000004'))
        with self.s.database() as db:
            old=db.execute('SELECT name,plan,stage FROM qc_creation_history').fetchone()
            self.assertEqual(tuple(old),('旧计划',rows[0]['id'],'paused'))

    def test_long_api_batch_rechecks_each_product_immediately_before_its_create(self):
        first,second='2000000000000002686','2000000000000002567'
        handles=['samplealpha1','demo002']
        self.p.catalog_rows=[{'id':pid,'name':pid} for pid in (first,second)]
        self.p.accounts=lambda pid:page([dict(id=aid,show_id=h,eligible=True,authorized=True,mall=True,occupied=False,limited=False)
                                          for aid,h in zip(('21','22'),handles)])
        remote=[]; submitted=[]; final_reads=[]
        def plans(*,lookup_products,refresh_details=False):
            if refresh_details:
                final_reads.append(lookup_products)
            return {**page(remote),'history_complete':True}
        def submit(pid,*args):
            submitted.append(pid)
            remote.append(dict(id='5010000000000002',name='原计划',products=[second],accounts=['22'],detail_complete=True,
                               status='DISABLE',account_profiles={'22':{'handle':handles[1]}},
                               coverage=[{'product_id':second,'account_id':'22','mall':True}]))
            return '5010000000000001'
        self.p.plans=plans
        self.p.create=submit
        rows=self.publish(self.preview(['21','22'],[first,second],lookup_handles=handles))
        self.assertEqual(final_reads,[[first],[second]])
        self.assertEqual(submitted,[first])
        self.assertEqual([r['status'] for r in rows],['created','skipped'])
        self.assertIn('补号',rows[1]['message'])

    def test_failed_switch_preserves_active_connection_and_preview(self):
        preview = self.preview()
        with self.s.database() as db:
            db.execute('INSERT OR REPLACE INTO qc_preferences VALUES (?,?,?)', ('2','template','invalid'))
        with self.assertRaises(ValueError):
            self.s.dispatch('connect', {'advertiser_id': '2', 'token': 'other-token'})
        self.assertEqual(self.s.dispatch('status', {})['advertiser_id'], '1')
        self.assertFalse(self.s.disconnect_if_token('other-token'))
        self.assertEqual(self.s.preview[0], preview['preview_id'])

    def test_preferences_survive_restart_and_separate_advertisers(self):
        self.s.dispatch('save_palette', {'palette':'blue'})
        saved = self.s.dispatch('save_template',dict(budget='300',roi='4.55',account_ids=['21'],
            include_videos=True,pause_when_empty=True,token='unexpected-secret'))['template']
        self.assertNotIn('token',saved)
        self.assertEqual(saved['budget'],'300')
        self.s = self.service()
        status = self.s.dispatch('status',{})
        self.assertEqual((status['palette'],status['template']),('blue',None))
        with self.assertRaises(ValueError):
            self.s.dispatch('save_template',{})
        other = self.s.dispatch('connect',{'advertiser_id':'2','token':'different-token'})
        self.assertIsNone(other['template'])
        self.connect()
        self.assertEqual(self.s.dispatch('status',{})['template'],saved)
        self.assertNotIn(b'unexpected-secret', self.s.db_path.read_bytes())

    def test_manual_roi_log_without_credentials_persists_and_cannot_reset_early(self):
        service = self.service()
        params = {'plan_id':'2000000000001273'}
        self.assertEqual(service.dispatch('manual_roi_status',params)['remaining_seconds'],0)
        started = service.dispatch('manual_roi_record',params)
        self.now += 3599
        service = self.service()
        again = service.dispatch('manual_roi_record',params)
        self.assertEqual((again['unlock_at'],again['remaining_seconds']),(started['unlock_at'],1))
        self.now += 1
        self.assertEqual(service.dispatch('manual_roi_record',params)['remaining_seconds'],3600)

    def test_mixed_pause_and_repeat(self):
        preview=self.preview(pause_when_empty=True,include_videos=False)
        self.assertEqual([row['action'] for row in preview['rows']],['pause','active'])
        self.assertEqual(preview['daily_total'],300)
        rows=self.publish(preview)
        self.assertEqual([row['status'] for row in rows],['paused','created'])
        with self.assertRaises(ValueError): self.publish(preview)
        self.assertEqual([r['status'] for r in self.s.dispatch('scan',{})['items']],['covered','covered'])

    def test_second_account_or_disabled_rule_keeps_empty_open(self):
        self.assertEqual(self.preview()['rows'][0]['action'],'active')
        preview=self.preview(accounts=['21','22'],pause_when_empty=True)
        self.assertEqual(preview['rows'][0]['action'],'active')

    def test_unreadable_or_changed_materials(self):
        self.p.video_counts['11','21']=None
        preview=self.preview(pause_when_empty=True)
        self.assertEqual(preview['rows'][0]['action'],'skip')
        self.p.video_counts['12','21']=0
        self.assertEqual([r['status'] for r in self.publish(preview)],['skipped','skipped'])
        self.assertEqual(self.p.write_count,0)

    def test_interrupted_create_can_reconcile_and_retry_only_pause(self):
        self.p.uncertain=True
        r=self.publish(self.preview(pids=['11'],pause_when_empty=True))[0]
        self.assertEqual(r['status'],'unknown')
        self.s=self.service(); self.connect()
        self.assertTrue(self.s.dispatch('scan',{})['plans'][0]['pause_pending'])
        self.p.fail_pause=True
        self.assertEqual(self.s.dispatch('pause_retry',{'plan_id':'101'})['rows'][0]['status'],'pause_pending')
        self.p.fail_pause=False
        self.assertEqual(self.s.dispatch('pause_retry',{'plan_id':'101'})['rows'][0]['status'],'paused')
        self.assertEqual(self.p.write_count,1)

    def test_manual_inventory_and_other_advertiser(self):
        self.connect(['2'])
        self.platforms['2'].create('11',['21'],{},dict(roi=4,budget=100),'其他账户')
        result=self.s.dispatch('scan',{'shop_products':[{'id':'11','name':'A'},{'id':'13','name':'B'}]})
        self.assertEqual([row['status'] for row in result['items']],['covered','review'])
        self.assertEqual(result['plans'],[])
        self.platforms['2'].occupied=None
        self.assertEqual(self.s.dispatch('scan',{'shop_products':[]})['items'][1]['status'],'review')

    def test_preview_no_longer_missing_on_submit(self):
        p=self.preview()
        self.p.create('11',['21'],{},dict(roi=4,budget=100),'另一个工作台')
        self.assertEqual([r['status'] for r in self.publish(p)],['skipped','created'])

    def test_roi_cooldown_persists_and_expires_exactly(self):
        self.publish(self.preview(pids=['12']))
        def adjust(value):
            p=self.s.dispatch('roi_preview',{'plan_ids':['101'],'roi':value})
            return self.s.dispatch('roi_apply',p)['rows'][0]
        self.assertEqual(adjust(5)['status'],'updated')
        self.s=self.service(); self.connect()
        self.now+=3599
        self.assertEqual(adjust(5)['status'],'skipped')
        self.assertEqual(adjust(6)['status'],'skipped')
        self.now+=1
        self.p.fail_roi=True
        self.assertEqual(adjust(6)['status'],'failed')
        self.p.fail_roi=False
        self.assertEqual(adjust(6)['status'],'updated')

    def test_automatic_shop_empty_and_deleted(self):
        self.publish(self.preview(pids=['12']))
        self.p.plans_by_id['101']['status']='DELETED'
        self.assertEqual(self.s.dispatch('scan',{})['items'][1]['status'],'missing')
        self.s.shop=type('EmptyShop',(),{'catalog':lambda _:[]})()
        self.assertEqual(self.s.dispatch('scan',{})['items'],[])

    def test_external_change_after_preview_blocks_write(self):
        self.publish(self.preview(pids=['12']))
        preview=self.s.dispatch('roi_preview',{'plan_ids':['101'],'roi':6})
        self.p.remote_change=self.now-600
        self.assertEqual(self.s.dispatch('roi_apply',preview)['rows'][0]['status'],'skipped')
        self.assertEqual(self.p.plans_by_id['101']['roi'],4.5)
