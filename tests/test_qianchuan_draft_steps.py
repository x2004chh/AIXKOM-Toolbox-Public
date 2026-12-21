"""Detailed progress observes real draft actions without changing their permissions."""
import shutil
import sys
import unittest
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import patch

sys.path.insert(0,str(Path(__file__).resolve().parents[1]/'source'))
from qianchuan_web_draft import Draft, DeliveryConflictConfirmationRequired, prepare_for_publish
from qianchuan_workbench_form import DraftWindow
from qianchuan_webview2 import SessionError
from test_qianchuan_web_plans import fixture, PLAYWRIGHT, CHROME


REQUEST={'product_id':'3911111111111111111','expected_account_id':'88888888','account_ids':['first','second'],
         'budget':'155.80','roi':'4.16','plan_name':'08601 26.11.30','phase':'apply',
         'commission':False,'aigc_creative':False,'smart_coupon':False}


class NativeActionProgressTests(unittest.TestCase):
    def form(self):
        form=DraftWindow.__new__(DraftWindow)
        form._guard=lambda:None
        form._main=lambda pid:object()
        return form

    def test_each_account_is_reported_before_its_own_selection_and_then_confirmation(self):
        form=self.form()
        current={'first'}
        events=[]
        actions=[]
        form.report=lambda phase,detail:events.append((phase,dict(detail),set(current)))
        roster=[dict(id=handle,name=name,eligible=True,mall=True) for handle,name in
                [('first','原来已选号'),('second','新增号'),('third','另一个新增号')]]
        def rows(*args):
            return [(dict(row,selected=row['id'] in current),row['id']) for row in roster],True
        form._account_picker=rows
        form._read_accounts=rows
        def invoke(handle):
            actions.append(('choose',handle,events[-1]))
            current.add(handle)
        form._invoke=invoke
        form._pick_button=lambda label,prefix:actions.append(('confirm',label,events[-1]))
        form._words=lambda:[]
        selected=form._select_accounts(REQUEST['product_id'],['first','second','third'])
        self.assertEqual([row['id'] for row in selected],['first','second','third'])
        self.assertEqual([a[:2] for a in actions],[('choose','second'),('choose','third'),('confirm','确定')])
        for action,handle,event in actions[:2]:
            phase,detail,before=event
            self.assertEqual(phase,'adding_account')
            self.assertEqual(detail['account_id'],handle)
            self.assertNotIn(handle,before)
            self.assertEqual(detail['total'],3)
        self.assertEqual(actions[-1][2][0],'confirming_accounts')
        self.assertEqual(actions[-1][2][1]['current'],3)

    def test_field_progress_identifies_the_value_before_the_field_is_written(self):
        form=self.form()
        values={'投放日预算':'5','综合营销ROI目标':'1','计划名称':''}
        events=[]
        writes=[]
        form.report=lambda phase,detail:events.append((phase,dict(detail),dict(values)))
        def field(kind,label):
            def change(value):
                writes.append((label,value,events[-1]))
                values[label]=value
            return SimpleNamespace(CurrentIsEnabled=True),SimpleNamespace(CurrentIsReadOnly=False,SetValue=change)
        form._field=field
        form._read_fields=lambda:dict(values)
        form._fields(REQUEST['product_id'],'155.80','4.16','08601 26.11.30')
        self.assertEqual(len(writes),3)
        for index,(label,value,event) in enumerate(writes,1):
            phase,detail,before=event
            self.assertEqual(phase,'filling_field')
            self.assertEqual((detail['label'],detail['value'],detail['current'],detail['total']),(label,value,index,3))
            self.assertNotEqual(before[label],value)

    def test_option_progress_precedes_actual_toggle_and_never_claims_a_missing_control_succeeded(self):
        form=self.form()
        state={'coupon':True}
        events=[]
        form.report=lambda phase,detail:events.append((phase,dict(detail),state['coupon']))
        def change():
            self.assertEqual(events[-1][0],'setting_option')
            self.assertIs(events[-1][1]['value'],False)
            state['coupon']=False
        form._option_control=lambda key:(SimpleNamespace(CurrentIsEnabled=True),state['coupon'],change)
        form._optional_value=lambda key:state['coupon']
        form._apply_option('smart_coupon',False)
        self.assertIs(events[0][2],True)
        self.assertFalse(state['coupon'])
        form._option_control=lambda key:None
        with self.assertRaisesRegex(ValueError,'智能优惠券'):
            form._apply_option('smart_coupon',True)
        self.assertEqual(events[-1][1],{'label':'智能优惠券','value':True})
        self.assertFalse(state['coupon'])

    def test_native_field_write_survives_a_broken_presentation_callback(self):
        form=self.form()
        called=[]
        def broken(*args):raise RuntimeError('presentation failed')
        form.report=broken
        form._field=lambda kind,label:(SimpleNamespace(CurrentIsEnabled=True),
            SimpleNamespace(CurrentIsReadOnly=False,SetValue=lambda value:called.append((label,value))))
        form._read_fields=lambda:{}
        form._fields(REQUEST['product_id'],'10','2','one plan')
        self.assertEqual(called,[('投放日预算','10'),('综合营销ROI目标','2'),('计划名称','one plan')])

    def test_native_video_confirmation_and_parent_return_are_reported_at_their_own_controls(self):
        form=self.form()
        events=[]
        clicks=[]
        callback=lambda phase,detail:events.append((phase,dict(detail)))
        form.report=callback
        form._active_verified=True
        form._video_pid=REQUEST['product_id']
        form._video_actor=dict(account_id='first',account_name='原来已选号')
        form._video_scope=lambda:True
        form._words=lambda:['共 2 条记录','已选择 2：']
        form._pick_button=lambda label,prefix:clicks.append((label,prefix,events[-1]))
        handles=[]
        class Picker:
            def __init__(self,*args):handles.append(self)
        def read(picker,expected=None,*,choose=False):
            self.assertIs(picker.report,callback)
            self.assertEqual(picker.account_name,'原来已选号')
            return ['70000001','70000002']
        with patch('qianchuan_workbench_form.NativeVideoPicker',Picker),patch('qianchuan_workbench_form.read_all',read):
            result=form._video_probe(dict(id='first',name='原来已选号'),True)
        self.assertEqual(result['count'],2)
        self.assertEqual(clicks[0][:2],('确定','已选择 2：'))
        self.assertEqual(clicks[0][2],('confirming_videos',dict(label='确认本号已选视频',
            account_id='first',account_name='原来已选号',loaded=2,selected=2,total=2)))
        form._exit_materials(confirm=True)
        self.assertEqual(clicks[-1][2][0],'confirming_videos')
        form._exit_materials()
        self.assertEqual(clicks[-1][2][0],'closing_materials')

    def test_native_empty_video_count_is_reported_only_after_empty_account_is_verified(self):
        form=self.form()
        events=[]
        clicks=[]
        form.report=lambda phase,detail:events.append((phase,dict(detail)))
        form._active_verified=True
        form._video_scope=lambda:True
        form._words=lambda:['暂无可选视频，可能原因：','已选择 0：']
        form._pick_button=lambda label,prefix:clicks.append((label,events[-1]))
        with patch('qianchuan_workbench_form.time.sleep'):
            result=form._video_probe(dict(id='first',name='原来已选号'),True)
        self.assertEqual(result['count'],0)
        self.assertEqual([d for p,d in events if d.get('loaded')==0],
            [dict(label='本号主页暂无可选视频',account_id='first',account_name='原来已选号',loaded=0,total=0,selected=0)])
        self.assertEqual(clicks[-1][1][0],'closing_materials')
        events.clear()
        clicks.clear()
        form._active_verified=False
        with patch('qianchuan_workbench_form.time.sleep'),self.assertRaisesRegex(ValueError,'账号归属'):
            form._video_probe(dict(id='first',name='原来已选号'),True)
        self.assertFalse([detail for phase,detail in events if 'loaded' in detail])
        self.assertEqual(clicks,[])


@unittest.skipUnless(PLAYWRIGHT.is_dir() and CHROME.is_file() and shutil.which('node'),
                     '离线 DOM 测试需要 Playwright Core、Node 及 Chromium。')
class WebDraftActionProgressTests(unittest.TestCase):
    def test_real_dom_actions_emit_specific_progress_before_the_action_and_receipt_after_it(self):
        events=[]
        with fixture(script='qianchuan_web_draft.cjs') as page:
            def report(phase,detail):
                snapshot=page.evaluate("""()=>({selected:[...document.querySelectorAll('#picker tr')]
                    .filter(n=>n.querySelector('input:checked')).map(n=>n.textContent.match(/ID: (\\w+)/)[1]),
                    fields:[...document.querySelectorAll('input[aria-label]')].map(n=>[n.getAttribute('aria-label'),n.value]),
                    submissions:window.submissions})""",None)
                events.append((phase,dict(detail),snapshot))
            with prepare_for_publish(page,{**REQUEST,'_report_phase':report}) as (proof,submit):
                self.assertTrue(proof['staged'])
                self.assertNotIn('submitting',[p for p,d,s in events])
                self.assertEqual(submit(),'88000088')
            adds=[e for e in events if e[0]=='adding_account']
            self.assertEqual([(d['account_id'],d['current'],d['total']) for _,d,s in adds],[('second',2,2)])
            self.assertNotIn('second',adds[0][2]['selected'])
            fields=[e for e in events if e[0]=='filling_field']
            self.assertEqual([(d['label'],d['value']) for _,d,s in fields],
                             [('日预算','155.80'),('综合营销 ROI','4.16'),('计划名称','08601 26.11.30')])
            self.assertEqual(dict(fields[0][2]['fields'])['投放日预算'],'5')
            settings=[d for p,d,s in events if p=='setting_option']
            self.assertEqual([d['value'] for d in settings],[False]*5)
            phases=[p for p,d,s in events]
            self.assertIn('verifying_accounts',phases)
            submitted=next(s for p,d,s in events if p=='submitting')
            receipt=next(s for p,d,s in events if p=='checking_receipt')
            self.assertEqual((submitted['submissions'],receipt['submissions']),(0,1))
            self.assertEqual(page.evaluate('()=>window.submissions+window.writeCount',None),1)

    def test_invalid_draft_reports_no_submission_and_preserves_the_business_error(self):
        events=[]
        with fixture('missing',script='qianchuan_web_draft.cjs') as page:
            with self.assertRaises(SessionError) as caught:
                with prepare_for_publish(page,{**REQUEST,'_report_phase':lambda phase,detail:events.append(phase)}):
                    self.fail('incomplete draft must not offer submit')
            self.assertEqual(caught.exception.code,'draft_read_unverified')
            self.assertNotIn('submitting',events)
            self.assertNotIn('checking_receipt',events)
            self.assertEqual(page.evaluate('()=>window.submissions+window.writeCount',None),0)

    def test_conflict_phase_follows_the_real_dialog_and_never_changes_conflict_consent(self):
        delivery=(Path(__file__).parent/'fixtures/qianchuan_delivery_conflict.js').read_text(encoding='utf-8')
        for allowed in (True,False):
            events=[]
            with self.subTest(allowed=allowed),fixture('native-settings',script='qianchuan_web_draft.cjs') as page:
                page.evaluate(delivery,'approved' if allowed else 'denied')
                def report(phase,detail):
                    if phase in ('submitting','confirming_conflict','checking_receipt'):
                        events.append((phase,dict(detail),page.evaluate('()=>window.deliveryCounts',None)))
                with prepare_for_publish(page,{**REQUEST,'accept_delivery_conflicts':allowed,'_report_phase':report}) as (_,submit):
                    if allowed:self.assertEqual(submit(),'88000088')
                    else:
                        with self.assertRaises(DeliveryConflictConfirmationRequired):submit()
                conflict=next(event for event in events if event[0]=='confirming_conflict')
                self.assertEqual(conflict[2],dict(first=1,confirm=0,cancel=0,other=0))
                self.assertIn('继续发布' if allowed else '取消',conflict[1]['label'])
                self.assertEqual(page.evaluate('()=>window.deliveryCounts',None),
                                 dict(first=1,confirm=int(allowed),cancel=int(not allowed),other=0))

    def test_legacy_and_broken_callbacks_cannot_block_or_duplicate_a_submission(self):
        legacy=[]
        def broken(*args):raise RuntimeError('progress unavailable')
        for callback in (legacy.append,broken):
            with self.subTest(callback=callback),fixture(script='qianchuan_web_draft.cjs') as page:
                with prepare_for_publish(page,{**REQUEST,'_report_phase':callback}) as (_,submit):
                    self.assertEqual(submit(),'88000088')
                    with self.assertRaisesRegex(ValueError,'已经请求'):submit()
                self.assertEqual(page.evaluate('()=>window.submissions+window.writeCount',None),1)
        self.assertIn('submitting',legacy)

    def test_material_reader_receives_the_same_presentation_callback(self):
        callback=lambda phase,detail:None
        received=[]
        class Materials:
            def __init__(self,*args,**kwargs):received.append(kwargs['report'])
        with fixture(script='qianchuan_web_draft.cjs') as page, patch('qianchuan_web_materials.ProductMaterials',Materials):
            Draft(page,REQUEST['product_id'],REQUEST['expected_account_id'],report=callback)._materials(
                {'id':'first','name':'店铺0'},[{'id':'first','name':'店铺0'}])
        self.assertEqual(received,[callback])


if __name__=='__main__':unittest.main()
