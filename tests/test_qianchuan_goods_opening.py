"""Open only the same product picker after a verified no-op in a background form."""
import shutil
import unittest
from unittest.mock import patch

from test_qianchuan_web_accounts import FORM, OWNER, PID
from test_qianchuan_web_plans import CHROME, PLAYWRIGHT, fixture
from qianchuan_web_accounts import read_accounts
from qianchuan_web_draft import Draft
from qianchuan_webview2 import SessionError


OPENING = r"""mode=>{
 const field=document.getElementById('query'),goods=document.getElementById('goods'),button=document.getElementById('add');
 const reveal=button.onclick;
 window.goodsEntryClicks=0;window.foreignClicks=0;
 button.onclick=()=>{
   ++window.goodsEntryClicks;
   if(mode==='recover'){if(window.goodsEntryClicks===2)reveal();return}
   if(mode==='no-op')return;
   if(mode==='delayed'){setTimeout(reveal,240);return}
   if(mode==='offscreen'){
     goods.classList.add('ovui-drawer');
     goods.style='position:fixed;left:100vw;top:0;width:650px;height:550px';
     reveal();return;
   }
   if(mode==='unknown'||mode==='unknown-with-picker'){
     if(mode==='unknown-with-picker')reveal();
     const other=document.createElement('section');other.setAttribute('role','alertdialog');
     other.innerHTML='<h2>其他操作需要确认</h2><button>确定</button>';
     other.querySelector('button').onclick=()=>window.foreignClicks++;
     document.body.append(other);return;
   }
   if(mode==='login'){const e=document.createElement('input');e.type='password';document.body.append(e);return}
   if(mode==='owner'){history.replaceState(null,'','?aavid=77777777');return}
   if(mode==='draft'){document.getElementById('added').textContent='已添加：1/30';return}
   if(mode==='replacement'){button.replaceWith(button.cloneNode(true));return}
   if(mode==='remounted'){const e=document.getElementById('added');e.replaceWith(e.cloneNode(true));return}
   if(mode==='loading'){const e=document.createElement('div');e.setAttribute('aria-busy','true');e.textContent='加载中';document.body.append(e);return}
   if(mode==='service'){const e=document.createElement('div');e.setAttribute('role','alert');e.textContent='千川服务繁忙，请稍后重试';document.body.append(e)}
 };
 return true;
}"""


@unittest.skipUnless(PLAYWRIGHT.is_dir() and CHROME.is_file() and shutil.which('node'), '需要 Chromium 验证本地选品面板。')
class ProductDrawerOpeningTests(unittest.TestCase):
    def test_only_reopens_the_original_empty_form_once_and_never_reissues_a_successful_id_search(self):
        with fixture(script='qianchuan_web_draft.cjs') as page, patch('qianchuan_web_accounts.PRODUCT_PICKER_OPEN_WAIT', .5):
            for mode, clicks in [('recover', 2), ('delayed', 1), ('offscreen', 1)]:
                with self.subTest(mode=mode):
                    page.evaluate(FORM, {'mode': 'official', 'pid': PID})
                    page.evaluate(OPENING, mode)
                    result=read_accounts(page, PID, OWNER)
                    self.assertTrue(result['accounts_complete'])
                    self.assertEqual(page.evaluate('()=>[window.goodsEntryClicks,window.searches,window.selectedProducts]',None),
                                     [clicks, [PID], [PID]])

    def test_repeated_verified_no_op_is_a_retryable_product_issue_with_no_id_search_or_submission(self):
        with fixture(script='qianchuan_web_draft.cjs') as page, patch('qianchuan_web_accounts.PRODUCT_PICKER_OPEN_WAIT', .35):
            page.evaluate(FORM, {'mode': 'official', 'pid': PID})
            page.evaluate(OPENING, 'no-op')
            with self.assertRaisesRegex(SessionError, '两次未打开') as error:
                Draft(page,PID,OWNER)._account_picker()
            original=error.exception
            self.assertEqual((original.product_id, original.account_id, original.code), (PID, OWNER, 'product_search_unverified'))
            self.assertEqual(original.kind, 'qianchuan')
            self.assertEqual(page.evaluate('()=>[window.goodsEntryClicks,window.searches,window.selectedProducts]',None), [2, [], []])
            self.assertEqual(page.evaluate('()=>window.writeCount',None),0)

    def test_service_login_unknown_drawer_wrong_account_or_modified_entry_never_become_item_failures(self):
        with fixture(script='qianchuan_web_draft.cjs') as page, patch('qianchuan_web_accounts.PRODUCT_PICKER_OPEN_WAIT', .35):
            for mode in ('service','unknown','unknown-with-picker','login','draft','replacement','remounted','loading','owner'):
                with self.subTest(mode=mode):
                    page.evaluate(FORM, {'mode': 'official', 'pid': PID})
                    page.evaluate(OPENING, mode)
                    with self.assertRaises(SessionError) as error:
                        Draft(page,PID,OWNER)._account_picker()
                    self.assertFalse(hasattr(error.exception,'product_id'))
                    if mode=='service':
                        self.assertEqual(error.exception.code,'picker_service_error')
                    if mode=='login':
                        self.assertEqual(error.exception.code,'login_required')
                    self.assertEqual(page.evaluate('()=>[window.goodsEntryClicks,window.foreignClicks,window.searches,window.selectedProducts]',None),
                                     [1,0,[],[]])
