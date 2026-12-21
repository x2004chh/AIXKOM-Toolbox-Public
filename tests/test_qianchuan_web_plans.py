import json
import os
import shutil
import subprocess
import sys
import unittest
from contextlib import contextmanager
from unittest.mock import Mock
from pathlib import Path

HERE=Path(__file__).resolve().parent
sys.path.insert(0,str(HERE.parent/'source'))
from qianchuan_web_plans import _owner, _View, read_plan_relations, read_product_view
from qianchuan_webview2 import PageTransition
from qianchuan_account_lookup import accounts, compare

OWNER='88888888'
PRODUCT='3911111111111111111'
OTHER='3933333333333333333'
PLAYWRIGHT=Path(os.environ.get('AIXKOM_PLAYWRIGHT_CORE',
    Path.home()/'.cache/codex-runtimes/codex-primary-runtime/dependencies/node/node_modules/playwright-core'))
CHROME=Path(os.environ.get('AIXKOM_TEST_CHROMIUM','C:/Program Files/Google/Chrome/Application/chrome.exe'))


class Page:
    def __init__(self,pipe):
        self.pipe=pipe

    def request(self,op,**kw):
        self.pipe.stdin.write(json.dumps(dict(op=op,**kw))+'\n')
        self.pipe.stdin.flush()
        result=json.loads(self.pipe.stdout.readline())
        if 'error' in result:
            raise RuntimeError(result['error'])
        return result['value']

    def url(self):
        return self.request('url')

    def evaluate(self,script,args):
        return self.request('eval',script=script,args=args)


@contextmanager
def fixture(config='', script='qianchuan_web_plans.cjs'):
    with subprocess.Popen(['node',str(HERE/'fixtures'/script),str(PLAYWRIGHT),
                           str(CHROME),config],stdin=subprocess.PIPE,stdout=subprocess.PIPE,
                           encoding='utf-8') as pipe:
        if pipe.stdout.readline().strip()!='ready':
            raise RuntimeError('测试浏览器没有启动。')
        page=Page(pipe)
        try:
            yield page
        finally:
            try:
                if page.request('writeCount')!=0:
                    raise AssertionError('只读采集触发了模拟写入。')
            finally:
                pipe.stdin.write('{"finish":true}\n')
                pipe.stdin.flush()
                pipe.stdin.close()
                pipe.wait(timeout=15)


class IdentityTests(unittest.TestCase):
    def test_navigation_retries_known_unexecuted_steps_but_never_repeats_an_uncertain_click(self):
        page=Mock()
        page.url.return_value='https://qianchuan.jinritemai.com/overall-prom?aavid='+OWNER
        view=_View(page,'计划视图',OWNER,lookup=True)
        page.evaluate.side_effect=[PageTransition('before',executed=False),{'done':True}]
        self.assertTrue(view.call('next')['done'])
        self.assertEqual(page.evaluate.call_count,2)
        page.evaluate.reset_mock()
        page.evaluate.side_effect=PageTransition('unknown',executed=None)
        with self.assertRaises(PageTransition):
            view.call('next')
        self.assertEqual(page.evaluate.call_count,1)

    def test_owner_requires_exact_page_and_single_account(self):
        base='https://qianchuan.jinritemai.com/overall-prom?aavid='+OWNER
        self.assertEqual(_owner(base),OWNER)
        self.assertEqual(_owner(base+'#?overallPromViewTab=plan&page=1',lookup=True),OWNER)
        for dangerous in ('#edit','#?overallPromViewTab=plan&aavid='+OWNER,'#?adId=99999999','#?overallPromViewTab=other'):
            with self.assertRaises(RuntimeError):
                _owner(base+dangerous,lookup=True)
        for address in (base+'&aavid=12345678',base+'#edit',base.replace('.com/','.com.example/'),
                        base.replace('overall-prom','campaign/edit')):
            with self.assertRaises(RuntimeError):
                _owner(address)


@unittest.skipUnless(PLAYWRIGHT.is_dir() and CHROME.is_file() and shutil.which('node'),
                     '离线 DOM 真浏览器测试需要 Playwright Core、Node 及 Chromium。')
class ChromiumTests(unittest.TestCase):
    def test_sticky_header_and_sibling_delivery_table_in_plan_drawer(self):
        with fixture('split_portal') as page:
            snapshot=read_plan_relations(page,expected_account_id=OWNER)
            self.assertTrue(snapshot['complete'],snapshot['warnings'])
            results=compare({PRODUCT:'已有两号',OTHER:'无计划'},accounts(),snapshot)['items']
            self.assertEqual([r['status'] for r in results],['covered','missing'])

    def test_current_official_product_mode_and_read_only_delivery_roster(self):
        with fixture('official_roster') as page:
            result=read_plan_relations(page,expected_account_id=OWNER)
            self.assertTrue(page.evaluate('() => window.selfSelected',None))
            self.assertTrue(result['scope_verified'],result['warnings'])
            self.assertEqual([p['relations_complete'] for p in result['plans']],[True,True])
            classified=compare({PRODUCT:PRODUCT,OTHER:OTHER},accounts(),result)['items']
            self.assertEqual([r['status'] for r in classified],['covered','missing'])

    def test_native_rendered_tables_pagination_and_split_plan_coverage(self):
        with fixture() as page:
            result=read_plan_relations(page,accounts(),[PRODUCT],OWNER)
            self.assertTrue(result['complete'],result['warnings'])
            self.assertTrue(result['scope_verified'])
            self.assertEqual([p['status'] for p in result['plans']],['active','paused'])
            self.assertTrue(all(p['relations_complete'] for p in result['plans']))
            goods=compare({PRODUCT:'商品',OTHER:'列表外'},accounts(),result)
            self.assertEqual([r['status'] for r in goods['items']],['covered','missing'])
            self.assertEqual(goods['items'][0]['repair_options'],[])
            self.assertEqual([a['plan_ids'] for a in goods['items'][0]['accounts']],[['88111111'],['88222222']])
            by_product=read_product_view(page,[{'id':PRODUCT},{'id':OTHER}],OWNER)
            self.assertTrue(by_product['complete'],by_product['warnings'])
            self.assertEqual([i['status'] for i in by_product['items']],['matched','absent'])

    def test_filtered_data_only_proves_positive_observations(self):
        with fixture('filtered') as page:
            result=read_plan_relations(page,expected_account_id=OWNER)
            self.assertFalse(result['complete'])
            mapped=compare({PRODUCT:PRODUCT,OTHER:OTHER},accounts(),result)['items']
            self.assertEqual([r['status'] for r in mapped],['covered','review'])
            products=read_product_view(page,[{'id':OTHER}],OWNER)
            self.assertEqual(products['items'][0]['status'],'review')

    def test_performance_details_do_not_establish_current_membership(self):
        with fixture('financial') as page:
            result=read_plan_relations(page,expected_account_id=OWNER)
            self.assertFalse(any(p['relations_complete'] for p in result['plans']))
            self.assertEqual(compare({PRODUCT:PRODUCT},accounts(),result)['items'][0]['status'],'review')

    def test_dedicated_product_filter_requires_applied_evidence_and_current_members(self):
        with fixture('product_filter') as page:
            result=read_plan_relations(page,accounts(),[PRODUCT],OWNER)
            self.assertEqual(result['lookup'],'product_filter',result['warnings'])
            self.assertEqual(result['filter_product_ids'],[PRODUCT])
            self.assertEqual(page.evaluate('a => window.filters',None),[PRODUCT,''])
            self.assertTrue(result['scope_verified'])
            pairs=compare({PRODUCT:PRODUCT,OTHER:OTHER},accounts(),result)['items']
            self.assertEqual([r['status'] for r in pairs],['covered','review'])
            empty=read_plan_relations(page,accounts(),[OTHER],OWNER)
            self.assertEqual(empty['lookup'],'plan_index')
            self.assertTrue(empty['complete'])
            self.assertNotIn('productId',page.url())
        with fixture('no_filter_receipt') as page:
            result=read_plan_relations(page,accounts(),[PRODUCT],OWNER)
            self.assertEqual(result['lookup'],'plan_index')
            self.assertTrue(result['complete'])

    def test_repair_subset_searches_product_ids_even_with_more_than_three_products(self):
        with fixture('product_filter') as page:
            ids=[PRODUCT,OTHER,'3933333333333333334','3933333333333333335']
            result=read_plan_relations(page,accounts(),ids,OWNER,prefer_product_filter=True)
            filters=page.evaluate('() => window.filters',None)
            self.assertEqual(filters[:2],ids[:2])
            self.assertEqual(filters[-1],'')
            self.assertEqual(result['lookup'],'plan_index')  # The empty second search required a verified full index.


if __name__=='__main__':
    unittest.main()
