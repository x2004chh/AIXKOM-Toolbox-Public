import shutil
import unittest
from pathlib import Path
from unittest.mock import patch

from test_qianchuan_web_plans import fixture, PLAYWRIGHT, CHROME
from qianchuan_web_draft import DeliveryConflictConfirmationRequired, Draft, SUCCESS, prepare_for_publish as owned_publish
from qianchuan_errors import ProductDraftIssue
from qianchuan_webview2 import PageTransition, SessionError
from qianchuan_workbench_batch import prepare_for_publish
from qianchuan_workbench_form import prepare_draft


@unittest.skipUnless(PLAYWRIGHT.is_dir() and CHROME.is_file() and shutil.which('node'),
                     '离线 DOM 测试需要 Playwright Core、Node 及 Chromium。')
class UnpublishedDraftTests(unittest.TestCase):
    req={'product_id':'3911111111111111111','expected_account_id':'88888888','account_ids':['first','second'],
         'budget':'155.80','roi':'4.16','plan_name':'08601 26.11.30','phase':'apply','commission':False,
         'aigc_creative':False,'smart_coupon':False}

    def test_committed_product_row_with_separate_id_label_and_account_control_can_open_the_roster(self):
        with fixture(script='qianchuan_web_draft.cjs') as p:
            p.evaluate("""()=>{const row=document.querySelector('table tr');
                row.cells[0].innerHTML='<div>合成同款名称</div><div><span>商品 ID：</span><span>3911111111111111111</span></div>';
                row.cells[1].innerHTML='共 0 条自选素材 0 条标题 <span>添加自选素材</span>';
                document.querySelector('#open').textContent='管理手动添加抖音号';
                document.querySelector('#open').click();return true}""",None)
            observed=Draft(p,self.req['product_id'],self.req['expected_account_id']).op('scope')
            self.assertIn('为商品添加抖音号',observed['labels'])
            self.assertEqual(p.evaluate('()=>window.submissions',None),0)

    def test_requested_product_in_picker_or_recommendations_does_not_identify_a_different_draft(self):
        with fixture(script='qianchuan_web_draft.cjs') as p:
            draft=Draft(p,self.req['product_id'],self.req['expected_account_id'])
            p.evaluate("""()=>{const main=document.querySelector('table');
                const copy=main.cloneNode(true);copy.removeAttribute('id');
                const drawer=document.createElement('section');drawer.setAttribute('role','dialog');
                drawer.innerHTML='<h3>选择商品</h3><h4>猜你喜欢</h4>';
                drawer.appendChild(copy);document.body.appendChild(drawer);
                main.rows[0].cells[0].textContent='合成商品 ID：3911111111111111199';return true}""",None)
            with self.assertRaisesRegex(RuntimeError,'商品|选品'):
                draft.op('guard')
            p.evaluate("""()=>{const panel=document.querySelector('body>section:last-child');
                panel.removeAttribute('role');panel.setAttribute('aria-label','猜你喜欢');return true}""",None)
            with self.assertRaisesRegex(RuntimeError,'商品|选品'):
                draft.op('guard')
            self.assertEqual(p.evaluate('()=>window.submissions',None),0)

    def test_material_title_counter_is_separate_from_added_product_counter(self):
        with fixture(script='qianchuan_web_draft.cjs') as p:
            draft=Draft(p,self.req['product_id'],self.req['expected_account_id'])
            p.evaluate("""()=>{const material=document.createElement('section');material.className='ovui-drawer';
                material.innerHTML='<h3>添加自选素材</h3><p>全部商品共添加：0</p><h4>标题</h4><span>已添加：0/30</span>'+
                    '<button>取消</button><button>确定</button>';
                document.body.appendChild(material);return true}""",None)
            self.assertTrue(draft.op('guard')['ok'])
            with self.assertRaisesRegex(RuntimeError,'面板|弹窗'):
                draft.op('field',key='budget',val='280')
            p.evaluate("""()=>{document.querySelector('table').rows[0].cells[0].textContent='同名商品 ID：3911111111111111199';
                document.querySelector('.ovui-drawer').insertAdjacentHTML('beforeend','<span>ID：3911111111111111111</span>');
                return true}""",None)
            with self.assertRaisesRegex(RuntimeError,'商品 ID'):
                draft.op('guard')
            self.assertEqual(p.evaluate('()=>window.submissions',None),0)

    def test_unmarked_material_dialog_title_count_cannot_match_or_modify_the_main_product(self):
        with fixture(script='qianchuan_web_draft.cjs') as p:
            draft=Draft(p,self.req['product_id'],self.req['expected_account_id'])
            p.evaluate("""()=>{let panel=document.createElement('div');panel.id='materials';
                panel.innerHTML='<div><h3>添加自选素材</h3></div><div>全部商品共添加：0</div><h4>标题</h4>'+
                  '<span>已添加：0/30</span><button>取消</button><button>确定</button>';
                document.body.appendChild(panel);return true}""",None)
            self.assertTrue(draft.op('guard')['ok'])
            self.assertFalse(draft.op('main_ready')['ok'])
            with self.assertRaisesRegex(RuntimeError,'面板|弹窗'):
                draft.op('field',key='budget',val='92')
            p.evaluate("""()=>{let main=document.querySelector('table');let copy=main.cloneNode(true);
                document.querySelector('#materials').appendChild(copy);
                main.rows[0].cells[0].textContent='其他商品 ID：3911111111111111199';return true}""",None)
            with self.assertRaisesRegex(RuntimeError,'商品 ID'):
                draft.op('guard')
            self.assertEqual(p.evaluate('()=>window.submissions',None),0)

    def test_native_settings_read_and_switch_follow_their_own_previous_section_header(self):
        with fixture('native-settings',script='qianchuan_web_draft.cjs') as p:
            draft=Draft(p,self.req['product_id'],self.req['expected_account_id'])
            observed=draft.op('settings')
            self.assertIs(observed['aigc_creative'],True)
            self.assertIs(observed['smart_coupon'],True)
            self.assertTrue(draft.op('switch',key='smart_coupon',val=False)['ok'])
            observed=draft.op('settings')
            self.assertIs(observed['aigc_creative'],True)
            self.assertIs(observed['smart_coupon'],False)
            self.assertTrue(draft.op('switch',key='aigc_creative',val=False)['ok'])
            self.assertTrue(draft.op('switch',key='aigc_creative',val=False)['ok'])
            self.assertEqual(p.evaluate('()=>window.switchClicks',None),['benefit-switch','creative-switch'])
            self.assertEqual(p.evaluate('()=>window.submissions',None),0)

    def test_ambiguous_native_switch_and_navigation_heading_cannot_be_used(self):
        with fixture('native-settings',script='qianchuan_web_draft.cjs') as p:
            draft=Draft(p,self.req['product_id'],self.req['expected_account_id'])
            p.evaluate("""()=>{const el=document.querySelector('#benefit-option'),copy=el.cloneNode(true);
                copy.querySelector('[role=switch]').removeAttribute('aria-checked');el.after(copy);
                document.querySelector('#creative header').innerHTML='<a href="#creative">素材创意</a>';
                return true}""",None)
            observed=draft.op('settings')
            for key in ('smart_coupon','aigc_creative'):
                self.assertIsNone(observed[key])
                self.assertFalse(draft.op('switch',key=key,val=False)['ok'])
            self.assertEqual(p.evaluate('()=>window.switchClicks',None),[])
            self.assertEqual(p.evaluate('()=>window.submissions',None),0)

    def test_native_switch_needs_a_unique_option_label_and_an_official_boolean_state(self):
        with fixture('native-settings',script='qianchuan_web_draft.cjs') as p:
            draft=Draft(p,self.req['product_id'],self.req['expected_account_id'])
            p.evaluate("""()=>{const label=document.querySelector('#benefit-option>div:nth-child(2)');
                label.after(label.cloneNode(true));document.querySelector('#creative-switch').removeAttribute('aria-checked');
                return true}""",None)
            observed=draft.op('settings')
            self.assertIsNone(observed['smart_coupon'])
            self.assertIsNone(observed['aigc_creative'])
            self.assertEqual(p.evaluate('()=>window.switchClicks',None),[])

    def test_duplicate_product_rows_longer_id_and_an_open_product_dialog_cannot_enable_form_controls(self):
        with fixture(script='qianchuan_web_draft.cjs') as p:
            draft=Draft(p,self.req['product_id'],self.req['expected_account_id'])
            p.evaluate("""()=>{const table=document.querySelector('table');
                table.rows[0].parentElement.appendChild(table.rows[0].cloneNode(true));return true}""",None)
            with self.assertRaisesRegex(RuntimeError,'商品'):
                draft.op('guard')
            p.evaluate("""()=>{const table=document.querySelector('table');table.deleteRow(1);
                table.rows[0].cells[0].textContent='合成商品 ID：39111111111111111110';return true}""",None)
            with self.assertRaisesRegex(RuntimeError,'商品'):
                draft.op('guard')
            p.evaluate("""()=>{document.querySelector('table').rows[0].cells[0].textContent='合成商品 ID：3911111111111111111';
                const d=document.createElement('section');d.setAttribute('role','dialog');
                d.innerHTML='<h3>选择商品</h3><p>已选 1 / 30</p><button>下一步</button>';document.body.appendChild(d);return true}""",None)
            with self.assertRaisesRegex(RuntimeError,'关闭|面板|弹窗|选品'):
                draft.op('field',key='budget',val='280')
            self.assertEqual(p.evaluate("""()=>document.querySelector('[aria-label="投放日预算"]').value""",None),'5')

    def test_owned_form_fills_and_reopens_the_exact_roster_without_publishing(self):
        with fixture(script='qianchuan_web_draft.cjs') as p, patch('qianchuan_owned_surface.owned_page',return_value=p):
            result=prepare_draft(dict(self.req))
            self.assertTrue(result['staged'],result['message'])
            self.assertEqual(result['author_ids'],self.req['account_ids'])
            self.assertEqual(result['settings']['smart_coupon'],False)
            self.assertEqual(result['budget'],'155.80')
            self.assertEqual(p.evaluate('()=>window.submissions',None),0)
            with prepare_for_publish(dict(self.req)) as (proof,submit):
                self.assertTrue(proof['staged'])
                self.assertEqual(p.evaluate('()=>window.submissions',None),0)
                self.assertEqual(submit(),'88000088')
                with self.assertRaisesRegex(ValueError,'已经请求'):
                    submit()
            self.assertEqual(p.evaluate('()=>window.submissions',None),1)

    def test_missing_required_switch_never_offers_submit_callback(self):
        with fixture('missing',script='qianchuan_web_draft.cjs') as p, patch('qianchuan_owned_surface.owned_page',return_value=p):
            result=prepare_draft(dict(self.req))
            self.assertFalse(result['staged'])
            self.assertIn('智能优惠券',result['message'])
            with self.assertRaisesRegex(SessionError,'智能优惠券') as caught:
                with prepare_for_publish(dict(self.req)):
                    self.fail('unverified action yielded')
            self.assertEqual(caught.exception.code,'draft_read_unverified')
            self.assertEqual((caught.exception.account_id,caught.exception.product_id),
                             (self.req['expected_account_id'],self.req['product_id']))
            self.assertEqual(p.evaluate('()=>window.submissions',None),0)

    def test_missing_final_field_is_retryable_but_confirmed_value_drift_is_product_failure(self):
        cases=[("document.querySelector('[aria-label=\"投放日预算\"]').remove()",SessionError),
               ("document.querySelector('[aria-label=\"投放日预算\"]').value='200'",ProductDraftIssue)]
        for change,kind in cases:
            with self.subTest(change=change), fixture(script='qianchuan_web_draft.cjs') as page:
                draft=Draft(page,self.req['product_id'],self.req['expected_account_id'])
                proof=draft.prepare(dict(self.req))
                self.assertTrue(proof['staged'])
                page.evaluate('()=>{'+change+';return true}',None)
                with self.assertRaises(kind) as caught:
                    draft.ready(dict(self.req),proof)
                if kind is SessionError:
                    self.assertEqual(caught.exception.code,'draft_read_unverified')
                self.assertEqual(page.evaluate('()=>window.submissions',None),0)

    def test_platform_locked_off_for_exact_authors_can_use_default_and_never_clicks_disabled_switch(self):
        with fixture('native-settings',script='qianchuan_web_draft.cjs') as p:
            p.evaluate("""()=>{const sw=document.getElementById('creative-switch');
                sw.disabled=true;sw.setAttribute('aria-checked','false');return true}""",None)
            draft=Draft(p,self.req['product_id'],self.req['expected_account_id'])
            cfg={**self.req,'account_ids':['first'],'aigc_creative':True}
            with self.assertRaisesRegex(ProductDraftIssue,'AIGC动态创意.*锁定为关闭.*要求开启'):
                draft.prepare(cfg)
            cfg.pop('aigc_creative')
            proof=draft.prepare(cfg)
            self.assertFalse(draft.ready(cfg,proof)['aigc_creative'])
            self.assertNotIn('creative-switch',p.evaluate('()=>window.switchClicks',None))
            self.assertEqual(p.evaluate('()=>window.submissions+window.writeCount',None),0)

    def test_switch_that_enables_after_the_roster_refresh_can_be_applied_once(self):
        with fixture('native-settings',script='qianchuan_web_draft.cjs') as p:
            p.evaluate("""()=>{const sw=document.getElementById('creative-switch');
                sw.disabled=true;sw.setAttribute('aria-checked','false');
                document.getElementById('cancel').addEventListener('click',()=>sw.disabled=false);return true}""",None)
            draft=Draft(p,self.req['product_id'],self.req['expected_account_id'])
            cfg={**self.req,'account_ids':['first'],'aigc_creative':True}
            proof=draft.prepare(cfg)
            self.assertTrue(draft.ready(cfg,proof)['aigc_creative'])
            self.assertEqual(p.evaluate("()=>window.switchClicks.filter(id=>id==='creative-switch').length",None),1)
            self.assertEqual(p.evaluate('()=>window.submissions+window.writeCount',None),0)

    def test_drift_after_readback_and_cross_account_cannot_publish(self):
        with fixture(script='qianchuan_web_draft.cjs') as p, patch('qianchuan_owned_surface.owned_page',return_value=p):
            with prepare_for_publish(dict(self.req)) as (_,submit):
                p.evaluate("""()=>document.querySelector('[aria-label="投放日预算"]').value='200'""",None)
                with self.assertRaisesRegex(RuntimeError,'改变'):
                    submit()
            self.assertEqual(p.evaluate('()=>window.submissions',None),0)
            with self.assertRaisesRegex(RuntimeError,'账户'):
                Draft(p,self.req['product_id'],'12345678').prepare(dict(self.req))

    def test_every_selected_author_requires_a_second_verified_video_read(self):
        calls=[]
        class MockMaterials:
            def __init__(self,page,product,actor,actors,guard,**options):
                guard()
                self.aid=actor['id']
            def videos(self,add=False,expected=None):
                calls.append((self.aid,add,expected))
                return dict(account_id=self.aid,count=0,added=0,video_ids=[],selected_ids=[],status='eligible_empty')
        cfg=dict(self.req,include_videos=True,pause_when_empty=True)
        with fixture(script='qianchuan_web_draft.cjs') as p, patch('qianchuan_owned_surface.owned_page',return_value=p), \
                patch('qianchuan_web_materials.ProductMaterials',MockMaterials):
            with prepare_for_publish(cfg) as (proof,_):
                self.assertEqual([r['count'] for r in proof['video_results']],[0,0])
                self.assertTrue(proof['all_videos_verified'])
                self.assertEqual(calls,[('first',True,None),('second',True,None),('first',False,[]),('second',False,[])])
                self.assertEqual(p.evaluate('()=>window.submissions',None),0)

    def test_two_author_workflow_handles_late_option_prompt_and_proves_videos_before_publish(self):
        workflow=(Path(__file__).parent/'fixtures/qianchuan_unpublished_workflow.js').read_text(encoding='utf-8')
        cfg={**self.req,'smart_coupon':False,'aigc_creative':True,'commission':True,'auto_accounts':False,
             'include_videos':True,'pause_when_empty':True}
        with fixture('native-settings',script='qianchuan_web_draft.cjs') as p:
            p.evaluate(workflow,None)
            p.evaluate("""()=>{for(const id of ['picker','fixture-material','fixture-library']){
                const d=document.getElementById(id);d.classList.add('ovui-drawer','ovui-drawer-right-enter-from','ovui-drawer-right-enter-active');
                d.style='position:fixed;left:100vw;top:0;width:1100px;height:830px';}return true}""",None)
            draft=Draft(p,cfg['product_id'],cfg['expected_account_id'])
            proof=draft.prepare(cfg)
            self.assertTrue(proof['staged'],proof['message'])
            exact=draft.ready(cfg,proof)
            for option in ('smart_coupon','commission','aigc_creative','auto_accounts'):
                self.assertIs(exact[option],cfg[option])
            self.assertEqual(proof['author_ids'],['first','second'])
            self.assertEqual([(r['account_id'],r['count'],r['added']) for r in proof['video_results']],
                             [('first',1,1),('second',0,0)])
            self.assertEqual(exact['material_count'],1)
            trace=p.evaluate('()=>window.workflow',None)
            self.assertEqual(trace['confirmations'],1)
            self.assertEqual(trace['couponConfirmations'],1)
            self.assertEqual(trace['libraries'],['first','second','first','second'])
            self.assertEqual(p.evaluate('()=>window.submissions+window.writeCount',None),0)

    def test_coupon_prompt_requires_its_own_recent_switch_and_no_other_confirmation(self):
        workflow=(Path(__file__).parent/'fixtures/qianchuan_unpublished_workflow.js').read_text(encoding='utf-8')
        with fixture('native-settings',script='qianchuan_web_draft.cjs') as p:
            p.evaluate(workflow,None)
            draft=Draft(p,self.req['product_id'],self.req['expected_account_id'])
            def close_coupon(**changes):
                args={'key':'smart_coupon','previous':True,'val':False,**changes}
                return draft.op('confirm_coupon_off',**args)['ok']
            p.evaluate("()=>{document.getElementById('coupon-confirm').hidden=false;return true}",None)
            self.assertEqual(draft.op('main_ready')['prompt_key'],'smart_coupon')
            self.assertFalse(close_coupon())
            p.evaluate("()=>{document.getElementById('coupon-confirm').hidden=true;return true}",None)
            self.assertTrue(draft.op('switch',key='smart_coupon',val=False)['changed'])
            p.evaluate("()=>{document.getElementById('coupon-confirm').hidden=false;return true}",None)
            self.assertFalse(close_coupon(previous=False))
            self.assertFalse(close_coupon(val=True))
            self.assertFalse(close_coupon(key='auto_accounts'))
            self.assertFalse(draft.op('confirm_auto_off',key='auto_accounts',previous=True,val=False)['ok'])
            p.evaluate("""()=>{const d=document.getElementById('coupon-confirm');
                d.insertAdjacentHTML('afterbegin','<h2 id="publish-warning">确认发布</h2>');return true}""",None)
            self.assertTrue(draft.op('main_ready')['commit_dialog'])
            self.assertFalse(close_coupon())
            self.assertEqual(p.evaluate('()=>window.workflow.couponConfirmations',None),0)
            p.evaluate("()=>{document.getElementById('publish-warning').remove();return true}",None)
            self.assertTrue(close_coupon())
            self.assertFalse(close_coupon())
            draft._wait_main('券开关',key='smart_coupon',desired=False)
            self.assertIs(draft.op('switch_state',key='smart_coupon')['value'],False)
            self.assertFalse(draft.op('switch',key='smart_coupon',val=False)['changed'])
            self.assertFalse(close_coupon())
            self.assertEqual(p.evaluate('()=>window.submissions+window.writeCount',None),0)

    def test_delivery_confirmation_is_limited_to_the_exact_draft_notice_and_explicit_consent(self):
        fixture_dir=Path(__file__).parent/'fixtures'
        delivery=(fixture_dir/'qianchuan_delivery_conflict.js').read_text(encoding='utf-8')
        workflow=(fixture_dir/'qianchuan_unpublished_workflow.js').read_text(encoding='utf-8')
        cases=[('approved',True,'88000088',1,0),('denied',False,'cancelled',0,1),('no-receipt',True,None,1,0),
               ('different-copy',True,None,0,0),('duplicate',True,None,0,0),('changed-draft',True,None,0,0),
               ('changed-after-cancel',False,None,0,1),('cancel-stuck','true',None,0,1)]
        for mode,allowed,expected,confirmed,cancelled in cases:
            with self.subTest(mode=mode),fixture('native-settings',script='qianchuan_web_draft.cjs') as page:
                observations=[]
                if mode in ('approved','denied'):
                    page.evaluate(workflow,None)
                page.evaluate(delivery,mode)
                with patch.object(Draft,'_response_wait',1.15):
                    with owned_publish(page,{**self.req,'accept_delivery_conflicts':allowed,'_report_submission':observations.append}) as (_,submit):
                        if expected=='cancelled':
                            with self.assertRaises(DeliveryConflictConfirmationRequired):
                                submit()
                        else:
                            self.assertEqual(submit(),expected)
                        with self.assertRaisesRegex(ValueError,'已经请求'):
                            submit()
                self.assertEqual(page.evaluate('()=>window.deliveryCounts',None),
                                 dict(first=1,confirm=confirmed,cancel=cancelled,other=0))
                self.assertEqual(observations[0],'primary_dispatched')
                self.assertEqual('conflict_confirmed' in observations,confirmed==1)
                if mode=='no-receipt':self.assertEqual(observations[-1],'receipt_timeout')
                if mode=='different-copy':self.assertEqual(observations[-1],'confirmation_unverified')
                if mode=='denied':self.assertEqual(observations[-1],'conflict_cancelled')

    def test_redirect_after_confirmation_hands_off_to_the_list_receipt_without_submitting_twice(self):
        delivery=(Path(__file__).parent/'fixtures/qianchuan_delivery_conflict.js').read_text(encoding='utf-8')
        with fixture('native-settings',script='qianchuan_web_draft.cjs') as page:
            page.evaluate(delivery,'no-receipt')
            evaluate=page.evaluate
            def redirect_after_save(script,args):
                if script==SUCCESS and evaluate('()=>window.deliveryCounts.confirm',None)==1:
                    raise PageTransition('计划保存后返回投放页',executed=False)
                return evaluate(script,args)
            with patch.object(page,'evaluate',side_effect=redirect_after_save):
                with owned_publish(page,{**self.req,'accept_delivery_conflicts':True}) as (_,submit):
                    self.assertIsNone(submit())
                    with self.assertRaisesRegex(ValueError,'已经请求'):
                        submit()
            self.assertEqual(evaluate('()=>window.deliveryCounts',None),dict(first=1,confirm=1,cancel=0,other=0))

    def test_two_empty_libraries_reach_the_native_zero_material_footer_without_submitting(self):
        workflow=(Path(__file__).parent/'fixtures/qianchuan_unpublished_workflow.js').read_text(encoding='utf-8')
        cfg={**self.req,'smart_coupon':False,'aigc_creative':True,'commission':True,
             'include_videos':True,'pause_when_empty':True}
        with fixture('native-settings',script='qianchuan_web_draft.cjs') as p:
            p.evaluate(workflow,{'allEmpty':True})
            p.evaluate("""()=>{const head=document.querySelector('h2'),count=head.nextElementSibling,table=count.nextElementSibling;
                // The native material drawer remains mounted beyond the hidden viewport after its entering classes expire.
                const panel=document.getElementById('fixture-material');panel.classList.add('ovui-drawer');
                panel.style='position:fixed;left:100vw;top:0;width:1100px;height:830px';
                const column=document.createElement('main'),region=document.createElement('section'),footer=document.createElement('footer');
                head.before(column);column.append(region,footer);region.setAttribute('aria-label','乘方商品表单');
                region.append(head,count,table);footer.setAttribute('aria-label','创编提交区域');
                const publish=document.getElementById('publish'),actions=document.createElement('div'),cancel=document.createElement('button');
                publish.type='button';publish.innerHTML='<span>发布计划</span>';cancel.textContent='取消';actions.append(publish,cancel);footer.append(actions);
                const row=table.rows[0],material=row.cells[1],entry=material.querySelector('button');
                row.insertBefore(row.cells[2],material);row.insertCell().textContent='删除';
                const summary=document.createElement('div');summary.innerHTML='<div>共 <span>0</span> 条自选素材</div><div>0 条标题</div>';
                material.replaceChildren(summary,entry);entry.innerHTML='<span>添加自选素材</span>';
                return true}""",None)
            draft=Draft(p,cfg['product_id'],cfg['expected_account_id'])
            proof=draft.prepare(cfg)
            self.assertTrue(proof['staged'],proof['message'])
            self.assertTrue(proof['all_videos_verified'])
            self.assertEqual([(v['account_id'],v['count'],v['added']) for v in proof['video_results']],
                             [('first',0,0),('second',0,0)])
            exact=draft.ready(cfg,proof)
            self.assertEqual(exact['material_count'],0)
            self.assertEqual(p.evaluate('()=>window.workflow.libraries',None),['first','second','first','second'])
            p.evaluate("()=>{document.getElementById('publish').disabled=true;return true}",None)
            with self.assertRaisesRegex(RuntimeError,'发布控件'):
                draft.op('ready')
            self.assertEqual(p.evaluate('()=>window.submissions+window.writeCount',None),0)

    def test_receipt_read_accepts_only_the_exact_official_plan_list_hash_and_owner(self):
        with fixture(script='qianchuan_web_draft.cjs') as page:
            page.evaluate("()=>{document.getElementById('ok').hidden=false;return true}",None)
            draft=Draft(page,self.req['product_id'],self.req['expected_account_id'])
            plan='/overall-prom?aavid=88888888'
            for path,expected in ((plan+'#?overallPromViewTab=plan',{'88000088'}),(plan,{'88000088'}),
                    (plan+'#?overallPromViewTab=product',set()),(plan+'#?overallPromViewTab=plan&adId=900000',set()),
                    ('/overall-prom?aavid=88888889#?overallPromViewTab=plan',set()),
                    (plan+'&aavid=#?overallPromViewTab=plan',set()),
                    ('/create-ad/overall-product?aavid=88888888#?overallPromViewTab=plan',set())):
                with self.subTest(path=path):
                    page.evaluate("path=>{history.replaceState(null,'',path);return true}",path)
                    self.assertEqual(draft.success_ids(self.req),expected)
            self.assertEqual(page.evaluate('()=>window.submissions+window.writeCount',None),0)

    def test_closing_library_requires_the_original_parent_and_author_and_rejects_a_foreign_modal(self):
        workflow=(Path(__file__).parent/'fixtures/qianchuan_unpublished_workflow.js').read_text(encoding='utf-8')
        actors=[{'id':'first','name':'店铺0'},{'id':'second','name':'店铺1'}]
        faults=[('unclosed',ProductDraftIssue,'主页视频库尚未关闭'),('replaced',ProductDraftIssue,'本次为该商品打开'),
                ('switched',ProductDraftIssue,'当前抖音号'),('foreign',RuntimeError,'其他弹窗')]
        for fault,error,detail in faults:
            with self.subTest(fault=fault), fixture('native-settings',script='qianchuan_web_draft.cjs') as page:
                page.evaluate(workflow,{'allEmpty':True})
                page.evaluate("""fault=>{
                    const m=document.getElementById('fixture-material'),v=document.getElementById('fixture-library');
                    m.classList.add('ovui-drawer');v.classList.add('ovui-drawer');
                    const off='position:fixed;left:100vw;top:0;width:1100px;height:830px';
                    m.style=off;v.style=off;
                    window.closedParent=0;document.getElementById('material-cancel').onclick=()=>window.closedParent++;
                    document.getElementById('video-cancel').onclick=()=>{
                        if(fault==='unclosed')return;
                        v.hidden=true;
                        if(fault==='replaced')m.replaceWith(m.cloneNode(true));
                        if(fault==='switched')m.querySelectorAll('[role=tab]')[1].click();
                        if(fault==='foreign'){const other=document.createElement('div');other.setAttribute('role','dialog');
                            other.style='position:fixed;inset:0';other.innerHTML='<h2>核对其他设置</h2><button>确认</button>';
                            other.querySelector('button').onclick=()=>window.writeCount++;document.body.append(other);}
                    };return true}""",fault)
                draft=Draft(page,self.req['product_id'],self.req['expected_account_id'])
                material=draft._materials(actors[0],actors)
                material._open()
                self.assertTrue(material._op('openV'))
                material.owns_library=True
                self.assertTrue(material._op('status')['library'])
                wait=draft._wait_main
                with patch.object(draft,'_wait_main',side_effect=lambda step,**kw:wait(step,timeout=.35,**kw)):
                    with self.assertRaisesRegex(error,detail):
                        material._close(library=True)
                material._cancel()
                self.assertEqual(page.evaluate('()=>window.closedParent+window.submissions+window.writeCount',None),0)

    def test_unrelated_confirmation_is_described_and_never_acknowledged(self):
        with fixture('native-settings',script='qianchuan_web_draft.cjs') as p:
            p.evaluate("""()=>{const d=document.createElement('div');d.setAttribute('role','dialog');
                d.style='position:fixed;inset:0';d.innerHTML='<h2>确定要关闭联盟合作达人自动投吗？</h2>'+
                '<div>确认发布</div><button>取消</button><button onclick="window.writeCount++">确认</button>';
                document.body.appendChild(d);return true}""",None)
            draft=Draft(p,self.req['product_id'],self.req['expected_account_id'])
            with self.assertRaisesRegex(RuntimeError,'发布或保存确认弹窗'):
                draft._wait_main('设置达人联投后',key='auto_accounts',desired=False,confirm_off=True)
            self.assertFalse(draft.op('confirm_auto_off',key='auto_accounts',previous=True,val=False)['ok'])
            self.assertEqual(p.evaluate('()=>window.submissions+window.writeCount',None),0)

    def test_onscreen_untouchable_leaving_dialog_needs_its_own_confirmed_close(self):
        with fixture('native-settings',script='qianchuan_web_draft.cjs') as p:
            p.evaluate("""()=>{const d=document.createElement('section');d.id='old-dialog';d.setAttribute('role','dialog');
                d.className='aurora-qc-modal aurora-qc-zoom-leave aurora-qc-zoom-leave-active aurora-qc-zoom';
                d.style='position:fixed;left:390px;top:269px;width:500px;height:292px;pointer-events:none';
                d.innerHTML='<h2>确定要关闭联盟合作达人自动投吗</h2><button>取消</button><button>确认</button>';
                document.body.append(d);return true}""",None)
            draft=Draft(p,self.req['product_id'],self.req['expected_account_id'])
            self.assertFalse(draft.op('main_ready')['ok'])
            draft.closed.add('auto_off')
            self.assertTrue(draft.op('main_ready')['ok'])
            p.evaluate("""()=>{document.querySelector('#old-dialog button').style.pointerEvents='auto';return true}""",None)
            self.assertFalse(draft.op('main_ready')['ok'])
            p.evaluate("""()=>{const d=document.getElementById('old-dialog');d.querySelector('button').style.pointerEvents='none';
                d.insertAdjacentHTML('afterbegin','<h2>确认发布</h2>');return true}""",None)
            self.assertTrue(draft.op('main_ready')['commit_dialog'])

    def test_disabled_exact_material_entry_is_product_local_but_wrong_owner_still_stops(self):
        with fixture(script='qianchuan_web_draft.cjs') as p:
            p.evaluate("""()=>{document.querySelector('table tr').cells[1].querySelector('button').disabled=true;return true}""",None)
            cfg={**self.req,'include_videos':True}
            with self.assertRaisesRegex(ProductDraftIssue,'本款.*添加自选素材'):
                Draft(p,cfg['product_id'],cfg['expected_account_id']).prepare(cfg)
            with self.assertRaisesRegex(RuntimeError,'账户'):
                Draft(p,cfg['product_id'],'99999999').prepare(cfg)
            self.assertEqual(p.evaluate('()=>window.submissions+window.writeCount',None),0)

    def test_offscreen_closed_drawers_do_not_change_the_main_product_count_or_current_picker(self):
        with fixture(script='qianchuan_web_draft.cjs') as p:
            p.evaluate("""()=>{for(const content of ['<h3>为商品添加抖音号</h3><table></table><p>当前商品已选：1/30</p>',
                 '<h3>添加自选素材</h3><div>标题</div><span>已添加：0/30</span>']){
                 const old=document.createElement('section');old.className='ovui-drawer';
                 old.style='position:fixed;left:110vw;top:0;width:300px;height:300px';old.innerHTML=content;document.body.append(old);
                }return true}""",None)
            draft=Draft(p,self.req['product_id'],self.req['expected_account_id'])
            actors,_=draft.roster(self.req['account_ids'])
            self.assertEqual([a['id'] for a in actors],self.req['account_ids'])
            draft.verify_roster(self.req['account_ids'])
            self.assertEqual(p.evaluate('()=>window.submissions+window.writeCount',None),0)


class DraftFailureTests(unittest.TestCase):
    def test_bound_search_error_keeps_original_code_and_identity(self):
        draft=Draft(object(),'99112233','88888888')
        for code in ('product_search_unverified','product_no_match','account_mismatch'):
            error=SessionError('本次选品尚未完成。',code=code,kind='qianchuan')
            error.account_id,error.product_id=draft.account,draft.pid
            with self.subTest(code=code), patch('qianchuan_web_draft.open_account_picker',side_effect=error), \
                    self.assertRaises(SessionError) as caught:
                draft._account_picker()
            self.assertIs(caught.exception,error)
            self.assertEqual((caught.exception.code,caught.exception.account_id,caught.exception.product_id),
                             (code,draft.account,draft.pid))

    def test_missing_switch_readback_and_known_opposite_value_are_distinct(self):
        draft=Draft(object(),'99112233','88888888')
        for observed,kind in ((None,SessionError),(True,ProductDraftIssue)):
            def observe(op,**kwargs):
                return {'ok':True} if op=='main_ready' else {'value':observed}
            with self.subTest(observed=observed),patch.object(draft,'op',side_effect=observe), \
                    patch('qianchuan_web_draft.time.monotonic',side_effect=[0,0,1]), \
                    patch('qianchuan_web_draft.time.sleep'), self.assertRaises(kind) as caught:
                draft._wait_main('设置优惠券后',key='smart_coupon',desired=False,timeout=.1)
            if kind is SessionError:
                self.assertEqual(caught.exception.code,'draft_read_unverified')
                self.assertEqual(caught.exception.product_id,draft.pid)

    def test_foreign_confirmation_and_wrong_identity_do_not_become_read_retries(self):
        draft=Draft(object(),'99112233','88888888')
        with patch.object(draft,'op',return_value={'commit_dialog':True}), self.assertRaises(SessionError) as caught:
            draft._wait_main('核对草稿',timeout=.1)
        self.assertNotEqual(caught.exception.code,'draft_read_unverified')
        for proof,code in (({'account_id':'99999999','product_id':draft.pid},'account_mismatch'),
                           ({'account_id':draft.account,'product_id':'99112244'},'draft_identity_mismatch')):
            with self.subTest(code=code),self.assertRaises(SessionError) as caught:
                draft.ready({'expected_account_id':draft.account,'product_id':draft.pid},proof)
            self.assertEqual(caught.exception.code,code)
