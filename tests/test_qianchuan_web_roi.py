from contextlib import contextmanager
import shutil
import time
import unittest

from test_qianchuan_web_plans import fixture, PLAYWRIGHT, CHROME, OWNER
from qianchuan_workbench_roi import _check_log, NotSubmitted
from qianchuan_web_roi import DedicatedROI
from qianchuan_web_receipts import ReceiptView


@unittest.skipUnless(PLAYWRIGHT.is_dir() and CHROME.is_file() and shutil.which('node'),'需要本地测试浏览器。')
class DedicatedControlsTests(unittest.TestCase):
    def test_log_and_confirm_only_once_one_hour_rule(self):
        with fixture('roi-fixture') as browser:
            class Session:
                @contextmanager
                def page(self,kind,route,expected=None):
                    if expected:
                        selftest.assertEqual(expected,OWNER)
                    try:
                        yield browser,OWNER
                    finally:
                        browser.evaluate("()=>{document.querySelector('[role=dialog] [aria-label=关闭]')?.click();return true}",None)
            selftest=self
            adapter=DedicatedROI(Session(),OWNER)
            with self.assertRaisesRegex(NotSubmitted,'投放账户'):
                adapter.submit('8999999999999999','88111111','3.20','3.80')
            evidence=adapter.read('88111111')
            self.assertEqual(evidence['current_roi'],'3.20')
            self.assertEqual(_check_log(evidence,'88111111',time.time()),(0,True))
            self.assertEqual(browser.evaluate('()=>window.roiConfirm',None),0)
            adapter.submit(OWNER,'88111111','3.20','3.80')
            with self.assertRaises(NotSubmitted):
                adapter.submit(OWNER,'88111111','3.80','4.10')
            self.assertEqual(browser.evaluate('()=>window.roiConfirm',None),1)

    def test_receipt_spans_pages_and_rechecks_zero_before_pause(self):
        with fixture('roi-fixture') as browser:
            target={'name':'86013 26.11.30','plan':'88111111','account':OWNER,
                    'product':'3911111111111111111','authors':['demo002'],'named':True}
            view=ReceiptView(browser,OWNER)
            hit=view.locate(target)
            self.assertEqual(hit['state'],'active')
            self.assertTrue(view.unchanged_empty(target,hit))
            self.assertFalse(view.unchanged_empty({**target,'authors':['another']},hit))
            self.assertEqual(browser.evaluate('()=>window.pauseConfirm',None),0)
            view.pause(target,hit['id'],False)
            self.assertEqual(view.find(target)['state'],'paused')
            self.assertEqual(browser.evaluate('()=>window.pauseConfirm',None),1)

