"""Private receipt lookup may reload one identified read, never a publish or pause."""
import shutil
import unittest
from contextlib import contextmanager
from unittest.mock import Mock, patch

from test_qianchuan_web_plan_filter import search_page
from test_qianchuan_web_plans import CHROME, OWNER, PLAYWRIGHT, PRODUCT
from test_qianchuan_web_receipts import OBSERVED_LAYOUT, PLAN, reference
from qianchuan_web_plans import _View, IncompleteProductResult, UnverifiedPlanScope
from qianchuan_web_receipts import ReceiptView
from qianchuan_webview2 import SessionError


LOST_CONTROLS = """()=>{
  document.querySelector('input[placeholder="开始日期"]').value='';
  [...document.querySelectorAll('button')].find(x=>x.textContent==='更多筛选')?.remove();
  return true;
}"""


@contextmanager
def private_receipt(*,permanent=False):
    original=_View.wait
    def shorter(view,fn,**kwargs):
        return original(view,fn,**{**kwargs,'timeout':min(kwargs.get('timeout',4),1.2)})
    with search_page('matches') as page, patch.object(_View,'wait',shorter):
        page.evaluate(OBSERVED_LAYOUT,None)
        addresses=[]
        def navigate(address):
            addresses.append(address)
            page.evaluate('entry=>window.restoreFixture(entry)',address)
            if permanent:
                page.evaluate(LOST_CONTROLS,None)
        page.navigate=navigate
        yield page,ReceiptView(page,OWNER),addresses
        if page.evaluate('()=>window.deliveryClicks+window.otherClicks+window.writeCount',None):
            raise AssertionError('回执读取触发了平台动作。')


class ReceiptMaterialVerificationTests(unittest.TestCase):
    def test_formal_material_read_requires_exact_name_product_and_empty_videos_for_every_actor(self):
        rec=reference(plan=PLAN)
        for variant in ('empty','name','product','actor','videos','incomplete'):
            with self.subTest(variant=variant):
                view=object.__new__(ReceiptView)
                view.account=rec['account']
                view.page=Mock()
                view.entry='official-plan-list'
                view._restart_read=Mock()
                view.locate=Mock(return_value={'id':PLAN,'state':'active'})
                products={rec['product']:{a:{'videos':[]} for a in rec['authors']}}
                actors=products[rec['product']]
                name=rec['name']
                if variant=='name':
                    name+=' 已修改'
                if variant=='product':
                    products['22222222']={}
                if variant=='actor':
                    actors['unexpected']={'videos':[]}
                if variant in ('videos','incomplete'):
                    actors[rec['authors'][0]]={'videos':['33333333']} if variant=='videos' else {}
                snapshot=dict(products=products,settings={'fields':{'计划名称':{'value':name}}})
                with patch('qianchuan_web_receipts.DOMEditor') as editor, patch('qianchuan_web_receipts._View'):
                    editor.return_value.snapshot.return_value=snapshot
                    result=view.verify_empty(rec,PLAN)
                editor.assert_called_once_with(view.page,dict(advertiser_id=rec['account'],product_id=rec['product'],
                                                             plan_id=PLAN),'fresh_read')
                view._restart_read.assert_called_once_with(rec['product'])
                view.page.navigate.assert_called_once_with(view.entry)
                if variant=='empty':
                    self.assertEqual(result['id'],PLAN)
                    view.locate.assert_called_once_with(rec)
                else:
                    self.assertIsNone(result)
                    view.locate.assert_not_called()


@unittest.skipUnless(PLAYWRIGHT.is_dir() and CHROME.is_file() and shutil.which('node'), '需要本地 Chromium 验证计划回执。')
class ReceiptReadRecoveryTests(unittest.TestCase):
    def test_automatic_lookup_by_new_name_and_manual_lookup_by_official_id_both_recover_then_reuse_receipt(self):
        for known in ('',PLAN):
            with self.subTest(official_id=known),private_receipt() as (page,view,addresses):
                if known:
                    page.evaluate("()=>{document.querySelector('#results table').remove();return true}",None)
                else:
                    page.evaluate(LOST_CONTROLS,None)
                rec=reference(plan=known)
                self.assertEqual(view.locate(rec)['id'],PLAN)
                self.assertTrue(view.find(rec)['submission_verified'])
                self.assertEqual(addresses,['https://qianchuan.jinritemai.com/overall-prom?aavid='+OWNER])
                self.assertEqual(page.evaluate('()=>[filterQueries,visitedDrawers]',None),[[PRODUCT],[PLAN]])

    def test_persistent_missing_filters_stop_after_one_private_reload_without_a_single_product_query(self):
        with private_receipt(permanent=True) as (page,view,addresses):
            page.evaluate(LOST_CONTROLS,None)
            with self.assertRaises(UnverifiedPlanScope):
                view.locate(reference())
            self.assertEqual(len(addresses),1)
            self.assertEqual(page.evaluate('()=>[filterQueries,visitedDrawers]',None),[[],[]])

    def test_exact_product_failure_retries_only_its_read_and_foreign_or_global_failures_are_not_replayed(self):
        with private_receipt() as (page,view,addresses):
            from qianchuan_web_receipts import read_plan_relations
            attempts=[]
            def flaky(surface,**request):
                attempts.append((surface,request['product_ids'],request['expected_account_id']))
                if len(attempts)==1:
                    raise IncompleteProductResult(OWNER,PRODUCT,'官方列表尚未回显完整行数。')
                return read_plan_relations(surface,**request)
            with patch('qianchuan_web_receipts.read_plan_relations',side_effect=flaky):
                self.assertEqual(view.locate(reference(plan=PLAN))['id'],PLAN)
            self.assertEqual(attempts,[(page,[PRODUCT],OWNER)]*2)
            self.assertEqual(len(addresses),1)
        for exc in (IncompleteProductResult(OWNER,'39999999','不同商品'),
                    IncompleteProductResult('77777777',PRODUCT,'不同投放户'),SessionError('登录失效')):
            with self.subTest(error=str(exc)),private_receipt() as (page,view,addresses):
                with patch('qianchuan_web_receipts.read_plan_relations',side_effect=exc):
                    with self.assertRaises((RuntimeError,ValueError)):
                        view.locate(reference())
                self.assertEqual(addresses,[])
                self.assertEqual(page.evaluate('()=>window.filterQueries',None),[])

    def test_login_modal_changed_route_or_unresolved_pause_claim_must_not_be_navigated_away(self):
        states=(
            "history.replaceState(null,'','?aavid=77777777')",
            "history.replaceState(null,'','?aavid=88888888#?overallPromViewTab=plan&searchOption=3&searchValue=39999999')",
            "window[Symbol.for('aixkom.merchant.pause')]={completed:false}",
            """document.body.insertAdjacentHTML('beforeend','<dialog open>请确认</dialog>')""",
            """document.body.insertAdjacentHTML('beforeend','<input type="password">')""",
        )
        for change in states:
            with self.subTest(change=change),private_receipt() as (page,view,addresses):
                def unverified(*unused,**kwargs):
                    page.evaluate('()=>{'+change+';return true}',None)
                    raise UnverifiedPlanScope('初始筛选还没就绪')
                with patch('qianchuan_web_receipts.read_plan_relations',side_effect=unverified):
                    with self.assertRaises((RuntimeError,ValueError)):
                        view.locate(reference())
                self.assertEqual(addresses,[])

    def test_pause_never_reopens_or_dispatches_a_switch_to_recover_a_read_failure(self):
        with private_receipt() as (page,view,addresses):
            rec=reference(plan=PLAN)
            with patch('qianchuan_web_receipts.read_plan_relations',side_effect=UnverifiedPlanScope('筛选未就绪')) as read:
                with self.assertRaises(UnverifiedPlanScope):
                    view.pause(rec,PLAN,True)
                self.assertEqual(read.call_count,1)
            self.assertEqual(addresses,[])
            self.assertEqual(page.evaluate('()=>window.filterQueries',None),[])

    def test_even_a_record_with_a_known_plan_needs_the_exact_owner_and_complete_product_before_reading(self):
        with private_receipt() as (page,view,addresses):
            for fields in ({'product':'39111…'},{'account':'77777777'}):
                with self.subTest(fields=fields),patch.object(page,'evaluate') as evaluate:
                    with self.assertRaisesRegex(ValueError,'商品 ID|广告账户'):
                        view.locate(reference(plan=PLAN,**fields))
                    evaluate.assert_not_called()
            self.assertEqual(addresses,[])
