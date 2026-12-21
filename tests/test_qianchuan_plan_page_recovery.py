"""The single-product preflight can replace one incomplete, private account page."""
import shutil
import unittest
from contextlib import contextmanager
from unittest.mock import patch

from test_qianchuan_web_plan_filter import search_page
from test_qianchuan_web_plans import CHROME, OTHER, OWNER, PLAYWRIGHT
from qianchuan_dedicated import DedicatedReader
from qianchuan_web_plans import _View, IncompleteProductResult, ProductFilterUnavailable, UnverifiedPlanScope
from qianchuan_webview2 import SessionError


INCOMPLETE = r"""({problem,pid})=>{
 const after=()=>new URLSearchParams(location.hash.slice(2)).get('searchValue')===pid;
 const damage=()=>{
   const region=document.getElementById('results'),body=region?.querySelector('tbody');
   if(!body)return;
   if(problem==='before'){
     if(body.children.length)body.replaceChildren(); // Full index footer remains, no readable rows yet.
     return;
   }
   if(!after())return;
   if(problem==='service'||problem==='login'){
     if(document.getElementById('service-blocker'))return;
     const el=document.createElement(problem==='service'?'div':'input');el.id='service-blocker';
     if(problem==='service'){el.setAttribute('role','alert');el.textContent='网络异常，请稍后重试';}
     else el.type='password';
     document.body.append(el);return;
   }
   if(problem==='scope')document.querySelector('input[placeholder="开始日期"]').value='2026-11-27';
   // The filtered footer can report zero without any empty cell or table summary.
   if(body.textContent.includes('共0条计划'))body.replaceChildren();
 };
 damage();
 if(problem!=='ok')new MutationObserver(damage).observe(document.querySelector('main'),{subtree:true,childList:true});
 return true
}"""


class PrivatePages:
    def __init__(self,scenarios,owner_mismatch=False):
        self.scenarios=iter(scenarios)
        self.owner_mismatch=owner_mismatch
        self.pinned=[]
        self.queries=[]
        self.drawers=[]

    @contextmanager
    def page(self,_kind,_path,expected):
        self.pinned.append(expected)
        with search_page('empty-from-69') as page:
            stage=next(self.scenarios)
            if stage!='ok':
                page.evaluate(INCOMPLETE,{'problem':stage,'pid':OTHER})
            try:
                yield page,('77777777' if self.owner_mismatch and len(self.pinned)>1 else OWNER)
            finally:
                self.queries.append(page.evaluate('()=>window.filterQueries',None))
                self.drawers.append(page.evaluate('()=>window.visitedDrawers',None))

    def run(self):
        original=_View.wait
        def shorter(view,fn,**kwargs):
            return original(view,fn,**{**kwargs,'timeout':min(kwargs.get('timeout',4),1.2)})
        with patch.object(_View,'wait',shorter):
            return DedicatedReader(self).plan_relations(product_ids=[OTHER],single_product_only=True)


@unittest.skipUnless(PLAYWRIGHT.is_dir() and CHROME.is_file() and shutil.which('node'), '需要 Chromium 以验证本地计划页。')
class ExactPageRecoveryTests(unittest.TestCase):
    def test_unread_initial_index_reopens_without_any_search_or_unfiltered_drawers_on_first_page(self):
        session=PrivatePages(['before','ok'])
        snapshot=session.run()
        self.assertTrue(snapshot['complete'] and snapshot['scope_verified'])
        self.assertEqual((snapshot['filter_product_ids'],snapshot['total']),([OTHER],0))
        self.assertEqual(session.pinned,[None,OWNER])
        self.assertEqual(session.queries,[[],[OTHER]])
        self.assertEqual(session.drawers,[[],[]])

    def test_incomplete_exact_result_can_reopen_once_and_only_fresh_proven_zero_can_succeed(self):
        for second in ('ok','after'):
            with self.subTest(second=second):
                session=PrivatePages(['after',second])
                if second=='ok':
                    snap=session.run()
                    self.assertTrue(snap['complete'] and snap['scope_verified'])
                    self.assertEqual((snap['advertiser_id'],snap['total']),(OWNER,0))
                else:
                    with self.assertRaisesRegex(IncompleteProductResult,'完整的行数或明确的空结果') as error:
                        session.run()
                    self.assertEqual((error.exception.account_id,error.exception.product_id),(OWNER,OTHER))
                self.assertEqual(session.queries,[[OTHER],[OTHER]])
                self.assertEqual(session.drawers,[[],[]])

    def test_two_unfiltered_failures_are_global_and_share_one_retry_with_earlier_exact_failure(self):
        for first in ('before','after'):
            with self.subTest(first=first):
                session=PrivatePages([first,'before'])
                with self.assertRaises(UnverifiedPlanScope) as error:
                    session.run()
                self.assertFalse(isinstance(error.exception,IncompleteProductResult))
                self.assertEqual(session.queries,[[OTHER] if first=='after' else [],[]])

    def test_mismatched_scope_service_login_and_replaced_advertiser_never_become_product_specific(self):
        for problem in ('scope','service','login'):
            with self.subTest(problem=problem):
                session=PrivatePages([problem])
                with self.assertRaises(ProductFilterUnavailable if problem=='scope' else SessionError) as caught:
                    session.run()
                self.assertNotIsInstance(caught.exception,IncompleteProductResult)
                self.assertEqual(session.queries,[[OTHER]])
                self.assertEqual(session.drawers,[[]])
        foreign=PrivatePages(['before','ok'],owner_mismatch=True)
        with self.assertRaises(SessionError) as caught:
            foreign.run()
        self.assertEqual(caught.exception.code,'account_mismatch')
        self.assertEqual(foreign.queries,[[],[]])
