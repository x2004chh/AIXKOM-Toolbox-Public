"""Isolated event-level checks for truthful per-item batch progress; no merchant IO."""
import copy
import sys
import unittest
from pathlib import Path

sys.path.insert(0,str(Path(__file__).resolve().parents[1]/'source'))
from qianchuan_step_progress import MAX_STEP_HISTORY, STEP_PHASES, report_step, with_wait_progress
from qianchuan_workbench_batch import BatchPublishProgress


PRODUCT='2000000000000004012'
ITEM='plan-item-a'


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


class StepCallbackTests(unittest.TestCase):
    def test_detail_callbacks_receive_real_order_and_only_allowed_fields(self):
        calls=[]
        def report(phase,detail=None):
            calls.append((phase,detail))
        report_step(report,'filling_field',label='日预算',value='300',access_token='fixture-secret')
        report_step(report,'setting_option',label='达人联投',value=False,private_payload={'raw':'fixture-secret'})
        report_step(report,'reading_videos',label='读取主页视频',account_id='demo002',account_name='示例账号乙',
                    current=2,total=10,loaded=8,selected=3,page=2)
        self.assertEqual([phase for phase,detail in calls],['filling_field','setting_option','reading_videos'])
        self.assertEqual(calls[0][1],{'label':'日预算','value':'300'})
        self.assertIs(calls[1][1]['value'],False)
        self.assertEqual(calls[2][1],dict(label='读取主页视频',account_id='demo002',account_name='示例账号乙',
                                        current=2,total=10,loaded=8,selected=3,page=2))
        self.assertNotIn('fixture-secret',str(calls))

    def test_legacy_one_argument_callback_is_called_once_without_losing_phase(self):
        calls=[]
        def legacy(phase):
            calls.append(phase)
        report_step(legacy,'adding_account',account_id='demo002',account_name='示例账号乙')
        self.assertEqual(calls,['adding_account'])

    def test_typeerror_inside_a_two_argument_callback_never_replays_it_as_legacy(self):
        calls=[]
        def broken(phase,detail=None):
            calls.append((phase,detail))
            raise TypeError('the display callback itself failed')
        report_step(broken,'selecting_video',account_id='demo002',current=1,total=3)
        self.assertEqual(len(calls),1)
        self.assertEqual(calls[0],('selecting_video',dict(account_id='demo002',current=1,total=3)))

    def test_legacy_callback_exception_does_not_interrupt_the_business_sequence(self):
        events=[]
        def broken(phase):
            events.append(phase)
            raise RuntimeError('local display is closed')
        report_step(broken,'confirming_accounts',selected=2)
        events.append('business_continued')
        self.assertEqual(events,['confirming_accounts','business_continued'])

    def test_missing_or_incompatible_callback_is_not_a_business_error(self):
        report_step(None,'filling_field',label='ROI',value='7.99')
        calls=[]
        def incompatible(first,second,third):
            calls.append((first,second,third))
        report_step(incompatible,'verifying_draft',label='核对草稿')
        self.assertEqual(calls,[])

    def test_callable_object_uses_its_actual_bound_signature(self):
        class Display:
            def __init__(self):
                self.calls=[]
            def __call__(self,phase,detail=None):
                self.calls.append((phase,detail))
        display=Display()
        report_step(display,'opening_materials',account_id='demo002')
        self.assertEqual(display.calls,[('opening_materials',{'account_id':'demo002'})])


class StepHistoryTests(unittest.TestCase):
    def setUp(self):
        self.now=1000.0
        self.progress=BatchPublishProgress(clock=lambda:self.now)

    def advance(self,update,phase,detail=None,*,item=ITEM,product=PRODUCT,position=1,**kwargs):
        self.now+=1
        update(phase,product,position,item,detail=detail,**kwargs)

    def test_wait_counts_through_page_steps_and_resets_on_platform_and_receipt(self):
        def snapshot(rows=()):
            return with_wait_progress({'activity':self.progress.get('batch'),'rows':rows},clock=lambda:self.now)

        with self.progress.begin('batch',1) as advance:
            self.advance(advance,'preparing_draft')
            self.advance(advance,'opening_product')
            self.now += 4
            self.assertEqual((snapshot()['wait_state'],snapshot()['wait_seconds']),('waiting_page',5))
            self.advance(advance,'submitting')
            self.assertEqual((snapshot()['wait_state'],snapshot()['wait_seconds']),('waiting_platform',0))
            self.advance(advance,'checking_receipt')
            self.now += 3
            self.assertEqual(snapshot()['activity']['wait_seconds'],4)
            receipt = {'item_id':ITEM,'status':'published','plan_id':'101'}
            confirmed = snapshot([receipt])
            self.assertEqual((confirmed['wait_state'],confirmed['wait_seconds']),('receipt_obtained',0))
        self.assertEqual((snapshot()['wait_state'],snapshot()['wait_seconds']),('idle',0))
        self.assertEqual(snapshot([receipt])['rows'][0]['wait_state'],'receipt_obtained')

    def test_real_steps_keep_action_order_including_both_authors_and_exact_values(self):
        with self.progress.begin('batch',3) as update:
            self.advance(update,'preparing_draft')
            baseline=len(self.progress.get('batch').get('steps',[]))
            report=lambda phase,detail=None:self.advance(update,phase,detail)
            observed=[
                ('adding_account',dict(account_id='samplealpha1',account_name='示例账号甲',current=1,total=2)),
                ('adding_account',dict(account_id='demo002',account_name='示例账号乙',current=2,total=2)),
                ('filling_field',dict(label='日预算',value='300')),
                ('filling_field',dict(label='综合营销 ROI',value='7.99')),
                ('setting_option',dict(label='达人联投',value=False)),
                ('reading_videos',dict(account_id='demo002',loaded=8,page=2)),
                ('selecting_video',dict(account_id='demo002',current=1,total=3,selected=1)),
                ('verifying_draft',dict(label='核对草稿')),
            ]
            for phase,detail in observed:
                report_step(report,phase,**detail)
            state=self.progress.get('batch')
            actual=state['steps'][baseline:]
            self.assertEqual([(step['phase'],step['detail']) for step in actual],observed)
            self.assertEqual([step['at'] for step in actual],list(range(1002,1010)))
            self.assertTrue(all(step['phase'] in STEP_PHASES for step in actual))
            self.assertEqual((state['item_id'],state['product_id'],state['position'],state['total']),
                             (ITEM,PRODUCT,1,3))
            self.assertEqual(state['detail'],{'label':'核对草稿'})
        self.assertIsNone(self.progress.get('batch'))

    def test_only_consecutive_identical_phase_and_detail_events_are_deduplicated(self):
        with self.progress.begin('batch',1) as update:
            self.advance(update,'preparing_draft')
            detail={'account_id':'demo002','loaded':5,'page':1}
            self.advance(update,'reading_videos',detail)
            first=copy.deepcopy(self.progress.get('batch')['steps'])
            self.advance(update,'reading_videos',dict(reversed(list(detail.items()))))
            self.assertEqual(self.progress.get('batch')['steps'],first)
            self.advance(update,'reading_videos',{**detail,'loaded':6})
            self.advance(update,'verifying_videos',{**detail,'loaded':6})
            self.advance(update,'reading_videos',detail)
            later=self.progress.get('batch')['steps']
            self.assertEqual(len(later),len(first)+3)
            self.assertEqual([step['phase'] for step in later[-4:]],
                             ['reading_videos','reading_videos','verifying_videos','reading_videos'])

    def test_detail_is_replaced_and_missing_detail_clears_old_account_counts(self):
        with self.progress.begin('batch',1) as update:
            self.advance(update,'reading_videos',dict(account_id='demo002',account_name='示例账号乙',loaded=27,page=3))
            self.advance(update,'filling_field',dict(label='日预算',value='300'))
            state=self.progress.get('batch')
            self.assertEqual(state['detail'],{'label':'日预算','value':'300'})
            self.assertNotIn('account_id',state['detail'])
            self.assertNotIn('loaded',state['detail'])
            self.advance(update,'verifying_draft')
            self.assertFalse(self.progress.get('batch').get('detail'))

    def test_separate_author_plan_for_same_product_starts_its_own_history(self):
        with self.progress.begin('batch',2) as update:
            self.advance(update,'adding_account',dict(account_id='samplealpha1'),item='first-plan')
            self.advance(update,'reading_videos',dict(account_id='samplealpha1',loaded=17),item='first-plan')
            self.advance(update,'adding_account',dict(account_id='demo002'),item='second-plan',position=2)
            state=self.progress.get('batch')
            self.assertEqual(state['item_id'],'second-plan')
            self.assertEqual(state['product_id'],PRODUCT)
            self.assertEqual([(step['phase'],step['detail']) for step in state['steps']],
                             [('adding_account',{'account_id':'demo002'})])
            self.assertNotIn('samplealpha1',str(state['steps']))

    def test_new_preparing_draft_for_same_item_resets_prior_attempt_history(self):
        with self.progress.begin('batch',1) as update:
            self.advance(update,'preparing_draft')
            self.advance(update,'filling_field',dict(label='日预算',value='100'))
            self.advance(update,'reading_videos',dict(account_id='old-account',loaded=9))
            self.advance(update,'deferred',error='上一轮未读全。')
            self.advance(update,'retry_wait',retry_round=1)
            self.advance(update,'preparing_draft')
            restarted=self.now
            self.assertNotIn('old-account',str(self.progress.get('batch').get('steps',[])))
            self.advance(update,'filling_field',dict(label='日预算',value='300'))
            state=self.progress.get('batch')
            self.assertTrue(all(step['at']>=restarted for step in state['steps']))
            self.assertEqual(state['steps'][-1]['detail'],{'label':'日预算','value':'300'})
            self.assertEqual(state['retry_round'],1)

    def test_history_has_a_fixed_limit_without_changing_the_batch_total(self):
        with self.progress.begin('batch',3) as update:
            total=MAX_STEP_HISTORY+35
            for number in range(total):
                self.advance(update,'reading_videos',dict(account_id='demo002',loaded=number,total=total))
            state=self.progress.get('batch')
            self.assertEqual(len(state['steps']),MAX_STEP_HISTORY)
            self.assertEqual([step['detail']['loaded'] for step in state['steps']],list(range(total-MAX_STEP_HISTORY,total)))
            self.assertEqual((state['total'],state['detail']['total']),(3,total))

    def test_invalid_or_control_phases_do_not_fabricate_action_history(self):
        with self.progress.begin('batch',1) as update:
            self.advance(update,'filling_field',dict(label='日预算',value='300'))
            previous=copy.deepcopy(self.progress.get('batch')['steps'])
            for phase in ('retry_wait','deferred','unsupported_phase'):
                self.advance(update,phase,dict(label='没有发生新的商品操作'))
                self.assertEqual(self.progress.get('batch')['steps'],previous)

    def test_get_and_input_details_do_not_share_mutable_state_with_progress(self):
        with self.progress.begin('batch',1) as update:
            original={'label':'日预算','value':'300'}
            self.advance(update,'filling_field',original)
            original['value']='outside mutation'
            self.advance(update,'deferred',error='本款未读全。')
            state=self.progress.get('batch')
            state['steps'][0]['detail']['value']='snapshot mutation'
            state['steps'].append({'phase':'submitting','detail':{'value':'fake'},'at':0})
            state['latest_issue']['message']='snapshot mutation'
            fresh=self.progress.get('batch')
            self.assertEqual(len(fresh['steps']),1)
            self.assertEqual(fresh['steps'][0]['detail']['value'],'300')
            self.assertEqual(fresh['latest_issue']['message'],'本款未读全。')
            self.advance(update,'setting_option',dict(label='达人联投',value=False))
            current=self.progress.get('batch')
            current['detail']['value']=True
            self.assertIs(self.progress.get('batch')['detail']['value'],False)

    def test_expired_callback_cannot_touch_new_run_for_the_same_batch(self):
        with self.progress.begin('batch',1) as expired:
            self.advance(expired,'adding_account',dict(account_id='old-account'))
        self.assertIsNone(self.progress.get('batch'))
        with self.progress.begin('batch',2) as current:
            self.advance(current,'adding_account',dict(account_id='demo002'),item='current-item')
            before=copy.deepcopy(self.progress.get('batch'))
            self.advance(expired,'submitting',dict(label='过期回调'),item='old-item')
            self.assertEqual(self.progress.get('batch'),before)
            self.advance(current,'verifying_accounts',dict(selected=1),item='current-item')
            self.assertEqual(self.progress.get('batch')['phase'],'verifying_accounts')
        self.assertIsNone(self.progress.get('batch'))

    def test_legacy_plan_counts_retry_and_receipt_fields_keep_their_meaning(self):
        with self.progress.begin('batch',2) as update:
            self.progress.report_plans('batch',1,69)
            start=self.progress.get('batch')
            self.assertEqual((start['phase'],start['plans_read'],start['plans_total']),('checking_plans',1,69))
            self.advance(update,'filling_settings')
            state=self.progress.get('batch')
            self.assertNotIn('plans_read',state)
            self.assertNotIn('plans_total',state)
            self.progress.report_plans('batch',2,69)
            self.assertNotIn('plans_read',self.progress.get('batch'))
            self.advance(update,'deferred',error='视频尚未读全。')
            self.advance(update,'retry_wait',retry_round=2)
            waiting=self.progress.get('batch')
            self.assertEqual(waiting['retry_round'],2)
            self.assertEqual(waiting['latest_issue'],dict(item_id=ITEM,product_id=PRODUCT,message='视频尚未读全。'))
            self.advance(update,'checking_receipt',dict(current=1,total=3),receipt_retry=1)
            self.assertEqual(self.progress.get('batch')['receipt_retry'],1)
            self.advance(update,'checking_receipt',dict(current=2,total=3))
            receipt=self.progress.get('batch')
            self.assertNotIn('receipt_retry',receipt)
            self.assertEqual((receipt['retry_round'],receipt['total'],receipt['detail']),(2,2,{'current':2,'total':3}))


if __name__=='__main__':
    unittest.main()
