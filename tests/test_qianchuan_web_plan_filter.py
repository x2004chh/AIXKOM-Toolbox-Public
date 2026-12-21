import shutil
import time
import unittest
from contextlib import contextmanager
from pathlib import Path

from test_qianchuan_web_plans import CHROME, OTHER, OWNER, PLAYWRIGHT, PRODUCT, accounts, compare, fixture, read_plan_relations
from qianchuan_account_lookup import plan_action
from qianchuan_web_plans import IncompleteProductResult,ProductFilterUnavailable
from qianchuan_webview2 import PageTransition


@contextmanager
def search_page(scenario):
    script=Path(__file__).with_name('fixtures').joinpath('qianchuan_web_plan_filter.js').read_text('utf8')
    with fixture() as page:
        page.evaluate(script,scenario)
        if scenario=='foreign-account':
            page.navigate=lambda address:page.evaluate('entry=>window.restoreFixture(entry)',address)
        yield page


@unittest.skipUnless(PLAYWRIGHT.is_dir() and CHROME.is_file() and shutil.which('node'),'需要 Chromium 以验证离线 DOM。')
class FilterModeTests(unittest.TestCase):
    def test_single_product_search_waits_for_dates_to_mount_before_issuing_its_only_query(self):
        with search_page('empty-from-69') as page:
            evaluate=page.evaluate
            delayed=False
            def read_after_mount(script,args):
                nonlocal delayed
                if isinstance(args,dict) and args.get('op')=='page' and not delayed:
                    delayed=True
                    evaluate("""()=>{const date=document.querySelector('input[placeholder="开始日期"]');
                        const value=date.value;date.value='';setTimeout(()=>{date.value=value},750);return true}""",None)
                return evaluate(script,args)
            page.evaluate=read_after_mount
            snap=read_plan_relations(page,accounts(),[OTHER],OWNER,single_product_only=True)
            self.assertTrue(snap['complete'] and snap['scope_verified'])
            self.assertEqual(evaluate('()=>window.filterQueries',None),[OTHER])

    def test_single_product_worker_searches_once_without_restoring_or_scanning_the_index(self):
        for scenario,pid,opened,action in (
                ('empty-from-69',OTHER,[],'new'),('matches',PRODUCT,['88111111'],'repair'),
                ('split-accounts',PRODUCT,['88111111','88222222'],'skip'),
                ('split-from-69',PRODUCT,['88111111','88111112'],'skip'),
                ('unfiltered-69',OTHER,['88111111'],'review')):
            with self.subTest(scenario=scenario),search_page(scenario) as page:
                snapshot=read_plan_relations(page,accounts(),[pid],OWNER,single_product_only=True)
                row=compare({pid:pid},accounts(),snapshot)['items'][0]
                self.assertEqual(plan_action(row),action)
                self.assertEqual(page.evaluate('()=>window.filterQueries',None),[pid])
                self.assertEqual(page.evaluate('()=>window.visitedDrawers',None),opened)
                if scenario=='unfiltered-69':
                    self.assertFalse(snapshot['complete'])
                    self.assertIn('未确认本次搜索',snapshot['exact_search_error'])

    def test_single_product_worker_cannot_use_a_stale_empty_list_without_an_acknowledged_search(self):
        with search_page('stale-zero') as page:
            with self.assertRaisesRegex(IncompleteProductResult,'搜索结果') as caught:
                read_plan_relations(page,accounts(),[OTHER],OWNER,single_product_only=True)
            self.assertEqual((caught.exception.account_id,caught.exception.product_id),(OWNER,OTHER))
            self.assertEqual(page.evaluate('()=>window.filterQueries',None),[OTHER])
            self.assertEqual(page.evaluate('()=>window.visitedDrawers',None),[])

    def test_zero_on_double_wrapped_plan_table_requires_its_own_loading_overlay(self):
        for scenario in ('nested-overlay','transient-nested','shared-nested'):
            with self.subTest(scenario=scenario),search_page(scenario) as page:
                if scenario=='shared-nested':
                    with self.assertRaises(ProductFilterUnavailable):
                        read_plan_relations(page,accounts(),[OTHER],OWNER,single_product_only=True)
                else:
                    snapshot=read_plan_relations(page,accounts(),[OTHER],OWNER,single_product_only=True)
                    self.assertTrue(snapshot['complete'] and snapshot['scope_verified'])
                    self.assertEqual((snapshot['lookup'],snapshot['total']),('product_filter',0))
                self.assertEqual(page.evaluate('()=>window.filterQueries',None),[OTHER])
                self.assertEqual(page.evaluate('()=>window.visitedDrawers',None),[])
                self.assertFalse(page.evaluate('()=>window.overlap',None))

    def test_query_waits_for_a_delayed_previous_refresh_before_dispatching_the_only_enter(self):
        with search_page('racing-nested') as page:
            evaluate=page.evaluate
            attempts=[]
            def delayed(script,args):
                if isinstance(args,dict) and args.get('op')=='set_filter' and args.get('pid')==OTHER:
                    if not attempts:
                        evaluate("""()=>{const overlay=document.createElement('div');overlay.className='loadingOverlay-recent';
                            overlay.id='initial-loader';overlay.textContent='加载中';
                            document.querySelector('.tableContainer-fixture').append(overlay);
                            setTimeout(()=>overlay.remove(),550);return true;}""",None)
                    result=evaluate(script,args)
                    attempts.append(result)
                    return result
                return evaluate(script,args)
            page.evaluate=delayed
            snapshot=read_plan_relations(page,accounts(),[OTHER],OWNER,single_product_only=True)
            self.assertEqual(attempts,[{'wait_for_idle':True},{'done':True}])
            self.assertTrue(snapshot['complete'])
            self.assertEqual(snapshot['total'],0)
            self.assertEqual(evaluate('()=>window.filterQueries',None),[OTHER])
            self.assertFalse(evaluate('()=>window.overlap',None))

    def test_search_mode_targets_only_matching_plan_details_and_restores_the_plan_search(self):
        with search_page('matches') as page:
            snap=read_plan_relations(page,accounts(),[PRODUCT],OWNER)
            self.assertEqual(snap['lookup'],'product_filter')
            self.assertEqual([p['plan_id'] for p in snap['plans']],['88111111'])
            self.assertEqual(page.evaluate('()=>window.visitedDrawers',None),['88111111'])
            self.assertEqual(page.evaluate('()=>window.filterQueries',None),[PRODUCT,''])
            self.assertEqual(page.evaluate('()=>document.querySelector("#term").placeholder',None),'输入计划名称/ID后回车搜索')

    def test_observed_exact_empty_search_is_complete_without_opening_other_plans(self):
        with search_page('empty') as page:
            snap=read_plan_relations(page,accounts(),[OTHER],OWNER)
            self.assertEqual((snap['lookup'],snap['scope_verified'],snap['total']),('product_filter',True,0))
            self.assertEqual(compare({OTHER:'无计划',PRODUCT:'范围外'},accounts(),snap)['items'][0]['status'],'missing')
            self.assertEqual(page.evaluate('()=>window.visitedDrawers',None),[])

    def test_real_table_wrapper_and_fast_removed_overlay_confirm_only_this_query(self):
        for scenario in ('outer-overlay','transient-overlay','other-overlay'):
            with self.subTest(scenario=scenario),search_page(scenario) as page:
                snap=read_plan_relations(page,accounts(),[OTHER],OWNER)
                if scenario=='other-overlay':
                    self.assertEqual((snap['lookup'],snap['total']),('plan_index',2))
                else:
                    self.assertEqual((snap['lookup'],snap['total']),('product_filter',0))
                    self.assertEqual(page.evaluate('()=>window.visitedDrawers',None),[])
                self.assertFalse(page.evaluate('()=>window.overlap',None))

    def test_waits_for_the_matching_results_after_url_receipt(self):
        with search_page('lag') as page:
            snap=read_plan_relations(page,accounts(),[PRODUCT],OWNER)
            self.assertEqual((snap['lookup'],snap['total']),('product_filter',1))
            self.assertEqual(page.evaluate('()=>window.visitedDrawers',None),['88111111'])

    def test_restore_waits_for_the_original_plan_ids_even_when_status_text_changes(self):
        with search_page('slow-restore') as page:
            snap=read_plan_relations(page,accounts(),[OTHER],OWNER)
            self.assertEqual((snap['lookup'],snap['total']),('product_filter',0))
            self.assertEqual(page.evaluate('()=>window.filterQueries',None),[OTHER,''])
            self.assertIn('已暂停',page.evaluate('()=>document.querySelector("#results").innerText',None))

    def test_slow_same_account_hash_change_retries_only_observation_without_another_enter(self):
        with search_page('empty') as page:
            evaluate=page.evaluate
            until=0
            def transition(script,args):
                nonlocal until
                if isinstance(args,dict):
                    if args.get('op')=='set_filter' and args.get('pid'):
                        until=time.monotonic()+3.7
                    if args.get('op')=='filter' and args.get('token') and time.monotonic()<until:
                        raise PageTransition('官方页面地址已在操作前更新，本次尚未执行。',executed=False)
                return evaluate(script,args)
            page.evaluate=transition
            snap=read_plan_relations(page,accounts(),[OTHER],OWNER)
            self.assertEqual((snap['lookup'],snap['total']),('product_filter',0))
            self.assertEqual(page.evaluate('()=>window.filterQueries',None),[OTHER,''])

    def test_no_response_stale_zero_wrong_members_or_changed_filters_fall_back(self):
        for scenario in ('no-response','stale-zero','lag-empty','wrong-members','scope','wrong-receipt','foreign-account'):
            with self.subTest(scenario=scenario),search_page(scenario) as page:
                ids=[OTHER,PRODUCT] if scenario=='lag-empty' else [PRODUCT]
                snap=read_plan_relations(page,accounts(),ids,OWNER)
                self.assertEqual((snap['lookup'],snap['complete'],snap['total']),('plan_index',True,2))
                self.assertEqual(compare({PRODUCT:'已有一个号'},accounts(),snap)['items'][0]['status'],'partial')
                self.assertIn(ids[0],page.evaluate('()=>window.filterQueries',None))
                self.assertNotIn('searchValue',page.url())
