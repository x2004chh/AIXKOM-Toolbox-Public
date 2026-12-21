import shutil
import unittest
from pathlib import Path
from unittest.mock import patch

from test_qianchuan_web_plans import CHROME, PLAYWRIGHT, fixture
from qianchuan_errors import ProductDraftIssue
from qianchuan_web_accounts import _DOM,_account_page,open_account_picker,read_accounts,read_picker
from qianchuan_web_draft import Draft
from qianchuan_webview2 import SessionError


PID='2000000000000004012'
OWNER='88888888'
FORM=(Path(__file__).parent/'fixtures'/'qianchuan_goods_picker.js').read_text(encoding='utf-8')
AUTHOR_FORM=(Path(__file__).parent/'fixtures'/'qianchuan_author_picker.js').read_text(encoding='utf-8')
DRAFT_PID='3911111111111111111'


class AccountPageTimingTests(unittest.TestCase):
    def test_slow_page_can_arrive_after_seven_seconds_without_busy_polling(self):
        clock=[0.0]
        previous={'records':[{'id':'old'}],'page':1}
        expected={'records':[{'id':'new'}],'page':2}
        def read(op):
            return expected if clock[0]>=9 else previous
        def wait(seconds):
            self.assertEqual(seconds,.25)
            clock[0]+=seconds
        with patch('qianchuan_web_accounts.time.monotonic',side_effect=lambda:clock[0]), \
                patch('qianchuan_web_accounts.time.sleep',side_effect=wait):
            self.assertEqual(_account_page(read,previous,expected_page=2),expected)
        self.assertEqual(clock[0],9)

    def test_unrefreshed_page_stops_at_fifteen_seconds(self):
        clock=[0.0]
        previous={'records':[{'id':'old'}],'page':1}
        def wait(seconds):
            clock[0]+=seconds
        with patch('qianchuan_web_accounts.time.monotonic',side_effect=lambda:clock[0]), \
                patch('qianchuan_web_accounts.time.sleep',side_effect=wait):
            with self.assertRaises(SessionError) as raised:
                _account_page(lambda op:previous,previous,expected_page=2)
        self.assertEqual(clock[0],15)
        self.assertEqual(raised.exception.code,'author_picker_unverified')


@unittest.skipUnless(PLAYWRIGHT.is_dir() and CHROME.is_file() and shutil.which('node'),
                     '离线选品测试需要 Chromium、Node 和 Playwright Core。')
class ProductPickerTests(unittest.TestCase):
    def test_hidden_webview_entering_drawer_remains_the_active_exact_product_picker(self):
        with fixture(script='qianchuan_web_draft.cjs') as page:
            page.evaluate(FORM,dict(mode='official',delay=100))
            page.evaluate("""()=>{for(const id of ['goods','actors']){
                const drawer=document.getElementById(id);
                drawer.classList.add('ovui-drawer','ovui-drawer-right-enter-from','ovui-drawer-right-enter-active');
                drawer.style='position:fixed;width:1100px;height:830px;left:100vw;top:0';
            }return true}""",None)
            outcome=read_accounts(page,PID,OWNER)
            self.assertTrue(outcome['accounts_complete'])
            self.assertEqual(page.evaluate('()=>window.selectedProducts',None),[PID])
            page.evaluate("""()=>{const a=document.getElementById('actors');
                a.classList.remove('ovui-drawer-right-enter-active');
                a.classList.add('ovui-drawer-right-leave-from','ovui-drawer-right-leave-active');return true}""",None)
            state=page.evaluate(_DOM,dict(op='state',product=PID))
            self.assertFalse(state['accounts'])
    def test_authorization_is_specific_to_each_handle_and_its_status_column(self):
        with fixture(script='qianchuan_web_draft.cjs') as page:
            page.evaluate(AUTHOR_FORM,{})
            op=open_account_picker(page,DRAFT_PID,OWNER,allow_existing=True)
            outcome=read_picker(op,DRAFT_PID,OWNER)
            self.assertTrue(outcome['accounts_complete'],outcome)
            actors={a['id']:a for a in outcome['accounts']}
            self.assertTrue(actors['demo002']['mall'])
            self.assertFalse(actors['samplealpha1']['mall'])
            self.assertEqual({a:(r['eligible'],r['authorization_status']) for a,r in actors.items()},{
                'demo002':(True,'active'),'samplealpha1':(True,'active'),'managed':(True,'managed'),
                'other':(False,'requires_authorization'),'unread':(None,'unverified'),'disabled':(False,'unselectable'),
                'mixed':(None,'unverified')})
            self.assertIn('投放即生效',actors['managed']['reason'])
            self.assertIn('无权限',actors['other']['reason'])
            draft=Draft(page,DRAFT_PID,OWNER)
            for who in ('other','disabled','mixed','unread'):
                self.assertFalse(draft.op('choose',handle=who,previous=[])['ok'])
            self.assertEqual(page.evaluate('()=>window.authorChoices',None),[])
            wanted=['demo002','samplealpha1','managed']
            selected,_=draft.roster(wanted)
            draft.verify_roster(wanted)
            self.assertEqual([r['id'] for r in selected],wanted)
            self.assertEqual(page.evaluate('()=>window.authorChoices',None),wanted)

    def test_existing_managed_authorization_requires_its_own_checkbox_and_never_requests_a_grant(self):
        with fixture(script='qianchuan_web_draft.cjs') as page:
            page.evaluate(AUTHOR_FORM,{'selected':['managed']})
            op=open_account_picker(page,DRAFT_PID,OWNER,allow_existing=True)
            draft=Draft(page,DRAFT_PID,OWNER)
            def managed():
                return next(a for a in read_picker(op,DRAFT_PID,OWNER)['accounts'] if a['id']=='managed')
            page.evaluate("""()=>{document.querySelector('input[data-id=managed]').disabled=true;return true}""",None)
            self.assertTrue(managed()['selected'] and managed()['eligible'])
            selected,_=draft.roster(['managed'])
            self.assertEqual([a['id'] for a in selected],['managed'])
            draft.verify_roster(['managed'])
            self.assertEqual(page.evaluate('()=>window.authorChoices',None),[])
            op=open_account_picker(page,DRAFT_PID,OWNER,allow_existing=True)
            # An unlocked checkbox alone is insufficient if managed authorization or its status is missing.
            page.evaluate("""()=>{const box=document.querySelector('input[data-id=managed]');
                box.disabled=false;box.closest('tr').cells[4].innerHTML='<div>投放即生效</div>';return true}""",None)
            self.assertEqual((managed()['eligible'],managed()['authorization_status']),(None,'on_delivery'))
            page.evaluate("""()=>{const box=document.querySelector('input[data-id=managed]');
                box.closest('tr').cells[4].innerHTML='<div>投放即生效</div><div>已开启托管授权</div>';box.remove();return true}""",None)
            self.assertIsNone(managed()['eligible'])
            page.evaluate("""()=>{const d=document.createElement('div');d.setAttribute('role','dialog');
                d.style.cssText='position:fixed;left:20px;top:20px;background:white';
                d.innerHTML='<h3>申请托管授权</h3><button>确定</button>';d.querySelector('button').onclick=()=>window.writeCount++;
                document.body.append(d);return true}""",None)
            for interaction in ('choose','accept','cancel'):
                with self.assertRaisesRegex(ProductDraftIssue,'申请新授权'):
                    draft.op(interaction,handle='managed',previous=[])
            self.assertEqual(page.evaluate('()=>window.authorChoices',None),[])

    def test_three_pages_preserve_selected_handles_and_duplicates_do_not_establish_eligibility(self):
        with fixture(script='qianchuan_web_draft.cjs') as page:
            page.evaluate(AUTHOR_FORM,{'multiple':True})
            op=open_account_picker(page,DRAFT_PID,OWNER,allow_existing=True)
            outcome=read_picker(op,DRAFT_PID,OWNER)
            self.assertTrue(outcome['accounts_complete'],outcome)
            self.assertEqual(len(outcome['accounts']),22)
            wanted=['demo002','samplealpha1']
            draft=Draft(page,DRAFT_PID,OWNER)
            selected,_=draft.roster(wanted)
            draft.verify_roster(wanted)
            self.assertEqual([r['id'] for r in selected],wanted)
            self.assertEqual(page.evaluate('()=>window.authorChoices',None),wanted)
        with fixture(script='qianchuan_web_draft.cjs') as page:
            page.evaluate(AUTHOR_FORM,{'multiple':True,'duplicate':True})
            op=open_account_picker(page,DRAFT_PID,OWNER,allow_existing=True)
            outcome=read_picker(op,DRAFT_PID,OWNER)
            self.assertFalse(outcome['accounts_complete'])
            known={a['id']:a for a in outcome['accounts']}
            self.assertIsNone(known['demo002']['eligible'])
            self.assertIn('重复',known['demo002']['reason'])
            self.assertEqual(page.evaluate('()=>window.authorChoices',None),[])

    def test_filtered_official_roster_only_proves_the_handles_present(self):
        with fixture(script='qianchuan_web_draft.cjs') as page:
            page.evaluate(AUTHOR_FORM,{})
            op=open_account_picker(page,DRAFT_PID,OWNER,allow_existing=True)
            page.evaluate("""()=>{const box=document.createElement('section');box.className='aweme-table-container';
              box.innerHTML='<div class="filter-bar-container">授权类型： 授权状态： <label>'+
              '<input type="checkbox" id="eligibleOnly">只看可投抖音号</label></div>';picker.prepend(box);return true}""",None)
            self.assertTrue(read_picker(op,DRAFT_PID,OWNER)['roster_complete'])
            page.evaluate('()=>eligibleOnly.checked=true',None)
            partial=read_picker(op,DRAFT_PID,OWNER)
            self.assertFalse(partial['roster_complete'])
            self.assertIn('筛选',partial['message'])
            self.assertTrue(next(r for r in partial['accounts'] if r['id']=='demo002')['eligible'])

    def test_exact_19_digit_sku_across_async_list_and_product_id_search_mode(self):
        with fixture(script='qianchuan_web_draft.cjs') as page:
            for mode in ('cards','official','typed','generic'):
                with self.subTest(mode=mode):
                    page.evaluate(FORM,dict(mode=mode,delay=420))
                    outcome=read_accounts(page,PID,OWNER)
                    self.assertEqual(outcome['product_id'],PID)
                    self.assertTrue(outcome['accounts_complete'])
                    self.assertEqual([r['id'] for r in outcome['accounts']],['samplealpha1','demo002'])
                    self.assertEqual(page.evaluate('()=>window.selectedProducts',None),[PID])
                    self.assertEqual(page.evaluate('()=>window.selectedAtTotal',None),['共 1 条记录'])
                    self.assertEqual(set(page.evaluate('()=>window.searches',None)),{PID})

    def test_absent_denied_ambiguous_and_different_final_digit_stay_distinct(self):
        with fixture(script='qianchuan_web_draft.cjs') as page, patch('qianchuan_web_accounts.PRODUCT_SEARCH_TIMEOUT',1.2):
            for mode,expected in [('official_denied','product_unavailable'),('empty','product_no_match'),
                                  ('ambiguous','product_search_unverified'),('wrong','product_search_unverified'),
                                  ('official_duplicate','product_search_unverified'),('official_wrong','product_search_unverified'),
                                  ('stale_empty','product_search_unverified')]:
                with self.subTest(mode=mode):
                    page.evaluate(FORM,dict(mode=mode))
                    with self.assertRaises(SessionError) as caught:
                        read_accounts(page,PID,OWNER)
                    self.assertEqual(caught.exception.code,expected,str(caught.exception))
                    self.assertIn(PID,str(caught.exception))
                    self.assertEqual(page.evaluate('()=>window.selectedProducts',None),[])

    def test_draft_search_waits_for_the_full_store_to_settle_and_restores_only_a_reset_empty_input(self):
        with fixture(script='qianchuan_web_draft.cjs') as page:
            for mode,timeout,delay,attempts in [('official_slow',.72,1000,1),('official_reset',2.2,60,2)]:
                with self.subTest(mode=mode),patch('qianchuan_web_accounts.PRODUCT_SEARCH_TIMEOUT',timeout):
                    page.evaluate(FORM,dict(mode=mode,pid=PID,delay=delay))
                    result=read_accounts(page,PID,OWNER)
                    self.assertTrue(result['accounts_complete'])
                    self.assertEqual(page.evaluate('()=>window.selectedProducts',None),[PID])
                    self.assertEqual(page.evaluate('()=>window.searches',None),[PID]*attempts)

    def test_only_the_unverified_result_of_a_bound_product_is_a_retryable_item_failure(self):
        with fixture(script='qianchuan_web_draft.cjs') as page,patch('qianchuan_web_accounts.PRODUCT_SEARCH_TIMEOUT',.7):
            page.evaluate(FORM,dict(mode='official_no_box',pid=PID))
            with self.assertRaisesRegex(SessionError,'唯一的商品行') as caught:
                Draft(page,PID,OWNER)._account_picker()
            cause=caught.exception
            self.assertEqual((cause.code,cause.account_id,cause.product_id),('product_search_unverified',OWNER,PID))
            self.assertEqual((cause.kind,cause.query_bound),('qianchuan',True))
            self.assertEqual(page.evaluate('()=>window.selectedProducts',None),[])
            self.assertEqual(page.evaluate('()=>window.writeCount',None),0)
            page.evaluate(FORM,dict(mode='official_global',pid=PID))
            with self.assertRaises(SessionError) as caught:
                Draft(page,PID,OWNER)._account_picker()
            self.assertEqual(caught.exception.code,'picker_service_error')
            self.assertFalse(getattr(caught.exception,'query_bound',False))
            self.assertEqual(page.evaluate('()=>window.selectedProducts',None),[])

    def test_one_reopen_of_the_verified_empty_form_and_verified_item_failures(self):
        with fixture(script='qianchuan_web_draft.cjs') as page,patch('qianchuan_web_accounts.PRODUCT_SEARCH_TIMEOUT',1.2):
            page.evaluate(FORM,dict(mode='official_scope_reopen',pid=PID))
            self.assertTrue(read_accounts(page,PID,OWNER)['accounts_complete'])
            self.assertEqual(page.evaluate('()=>window.searches',None),[PID,PID])
            self.assertEqual(page.evaluate('()=>window.selectedProducts',None),[PID])
            for mode,attempts,msg in [('closed',2,'再次关闭'),('bound',1,'仍在原选品抽屉')]:
                with self.subTest(mode=mode):
                    page.evaluate(FORM,dict(mode='official_scope_'+mode,pid=PID))
                    with self.assertRaisesRegex(SessionError,msg) as caught:
                        Draft(page,PID,OWNER)._account_picker()
                    reason=caught.exception
                    self.assertEqual((reason.code,reason.account_id,reason.product_id),('product_search_unverified',OWNER,PID))
                    self.assertEqual((reason.kind,reason.query_bound),('qianchuan',True))
                    self.assertEqual(page.evaluate('()=>window.searches',None),[PID]*attempts)
                    self.assertEqual(page.evaluate('()=>window.selectedProducts',None),[])
                    self.assertEqual(page.evaluate('()=>window.writeCount',None),0)

    def test_unidentified_overlay_changed_form_foreign_product_and_wrong_owner_never_reopen(self):
        with fixture(script='qianchuan_web_draft.cjs') as page,patch('qianchuan_web_accounts.PRODUCT_SEARCH_TIMEOUT',1):
            for mode in ('modal','page','other_product','owner'):
                with self.subTest(mode=mode):
                    page.evaluate(FORM,dict(mode='official_scope_'+mode,pid=PID))
                    with self.assertRaises(SessionError) as caught:
                        Draft(page,PID,OWNER)._account_picker()
                    self.assertFalse(getattr(caught.exception,'query_bound',False))
                    self.assertFalse(getattr(caught.exception,'product_id',None))
                    self.assertEqual(page.evaluate('()=>window.searches',None),[PID])
                    self.assertEqual(page.evaluate('()=>window.selectedProducts',None),[])

    def test_owner_switch_between_url_check_and_drawer_reopen_does_not_dispatch(self):
        with fixture(script='qianchuan_web_draft.cjs') as page,patch('qianchuan_web_accounts.PRODUCT_SEARCH_TIMEOUT',1.2):
            page.evaluate(FORM,dict(mode='official_scope_closed',pid=PID))
            evaluate=page.evaluate
            def switch_before_reopen(script,args):
                if args and args.get('op')=='reopenProducts':
                    evaluate("()=>{history.replaceState(null,'','?aavid=77777777');return true}",None)
                return evaluate(script,args)
            with patch.object(page,'evaluate',side_effect=switch_before_reopen):
                with self.assertRaisesRegex(SessionError,'广告账户') as caught:
                    Draft(page,PID,OWNER)._account_picker()
            self.assertFalse(getattr(caught.exception,'product_id',None))
            self.assertEqual(page.evaluate('()=>window.searches',None),[PID])
            self.assertEqual(page.evaluate('()=>window.selectedProducts',None),[])

    def test_exact_product_empty_in_eligible_view_is_only_explained_with_fresh_all_product_evidence(self):
        pid='2000000000000003083'
        cases=[
            ('denied','product_unavailable','不可选',[False,True]),
            ('all','product_no_match','取消「只看可投商品」后',[False,True]),
            ('enabled','product_search_unverified','取消筛选后找到了完整商品 ID',[False,True]),
            ('notice_non_sale','product_unavailable','商品为非卖品，暂不支持投放',[False,True]),
            ('notice_wrong_id','product_search_unverified','官方空结果说明中的商品 ID 与本次查询不同',[False,True]),
            ('notice_temporary','picker_service_error','查询繁忙，请稍后重试',[False,True]),
            ('notice_foreign','product_search_unverified','未读到可核实的空结果文案',[False,True]),
            ('stale_all','product_search_unverified','尚未核实本次查询已完成',[False,True]),
            ('loading','product_search_unverified','仍在加载',[]),
            ('stale','product_search_unverified','尚未核实本次查询已完成',[]),
        ]
        with fixture(script='qianchuan_web_draft.cjs') as page, patch('qianchuan_web_accounts.PRODUCT_SEARCH_TIMEOUT',1.35):
            for mode,code,message,filters in cases:
                with self.subTest(mode=mode):
                    page.evaluate(FORM,{'mode':'official_empty_'+mode,'pid':pid})
                    with self.assertRaises(SessionError) as caught:
                        read_accounts(page,pid,OWNER)
                    exc=caught.exception
                    self.assertEqual(exc.code,code,str(exc))
                    self.assertIn(message,str(exc))
                    if code in ('product_unavailable','product_no_match'):
                        self.assertEqual((exc.product_id,exc.account_id),(pid,OWNER))
                    self.assertEqual(page.evaluate('()=>window.filterChanges',None),filters)
                    self.assertEqual(page.evaluate('()=>window.selectedProducts',None),[])

    def test_numbered_product_denial_preserves_each_scoped_official_reason(self):
        pid='2000000000000001952'
        prize='商品为奖品，暂不支持投放'
        detail='商品详情内容缺失，暂不支持推广，请前往「抖店-商品管理」中进行补充'
        with fixture(script='qianchuan_web_draft.cjs') as page, patch('qianchuan_web_accounts.PRODUCT_SEARCH_TIMEOUT',1.35):
            page.evaluate(FORM,{'mode':'official_empty_notice_numbered','pid':pid,'noticeLines':['1、',prize,'2、',detail]})
            with self.assertRaises(SessionError) as caught:
                read_accounts(page,pid,OWNER)
            exc=caught.exception
            self.assertEqual((exc.code,exc.product_id,exc.account_id),('product_unavailable',pid,OWNER))
            self.assertIn('1、'+prize+' 2、'+detail,str(exc))
            self.assertEqual(page.evaluate('()=>window.selectedProducts',None),[])
            self.assertEqual(page.evaluate('()=>window.filterChanges',None),[False,True])
            self.assertEqual(page.evaluate('()=>window.writeCount',None),0)

            # Exercise malformed and unknown notices without repeating the asynchronous search.
            for rows in (['1、',prize,'3、',detail],['1、',prize,'1、',detail],['1、',prize,'2、'],
                         [prize,detail],['1、',prize,'2、','请检查网络后重试']):
                with self.subTest(rows=rows):
                    page.evaluate("""({pid,rows})=>{
                      const field=document.querySelector('#query');
                      document.querySelector('#goods').hidden=false;
                      document.querySelector('#filterSwitch').checked=false;
                      field.value=pid;
                      document.querySelector('#spinner').replaceChildren();
                      const target=document.querySelector('#items');
                      target.innerHTML='<div class="list-empty-update list-empty-update-qianchuan"><div class="empty-content"></div></div>';
                      const box=target.querySelector('.empty-content');
                      for(const line of ['未找到商品(ID：'+pid+')，原因如下：',...rows]){
                        const e=document.createElement('div');e.textContent=line;box.append(e);
                      }
                      document.querySelector('#total').textContent='共 0 条记录';
                      return true;
                    }""",{'pid':pid,'rows':rows})
                    self.assertEqual(page.evaluate(_DOM,dict(op='result',product=pid))['kind'],'notice_unverified')
