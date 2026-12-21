"""Native background contract tests. All windows and products in these tests are synthetic."""
import sys
import unittest
from contextlib import nullcontext
from pathlib import Path
from types import SimpleNamespace as Node
from unittest.mock import MagicMock, Mock, patch

sys.path.insert(0,str(Path(__file__).resolve().parents[1]/'source'))
import doudian_workbench as shop
import qianchuan_background as bg
import workbench_quiet as quiet
from qianchuan_workbench_form import DraftWindow, _account_row, _options
from qianchuan_workbench_receipt import OfficialPlanView
from qianchuan_workbench_roi import _LogWindow


def surface(hwnd=10,pid=20,owner='600000',mode='商品视图',minimized=False):
    return bg.Surface(hwnd,pid,'合成窗口',owner,mode,minimized,object())


def lease(fg=lambda:99):
    return quiet.Lease(10,20,fg,lambda hwnd:20)


class WindowSelectionTests(unittest.TestCase):
    def test_one_covered_or_minimized_window_requires_no_binding(self):
        for minimized in (False,True):
            window=surface(minimized=minimized)
            self.assertEqual(bg._selection([window],[],None),(window,''))
            self.assertEqual(window.public()['minimized'],minimized)
            self.assertEqual(window.public()['id'],'10')

    def test_ambiguous_windows_pid_reuse_and_account_change(self):
        one,two=surface(),surface(11)
        self.assertIn('多个',bg._selection([one,two],[],None)[1])
        self.assertEqual(bg._selection([one,two],[],(10,20,'600000'))[0],one)
        for binding in [(10,21,'600000'),(10,20,'999999'),(100,20,'600000')]:
            self.assertIsNone(bg._selection([one,two],[],binding)[0])
        self.assertIn('已编辑',bg._selection([],['已编辑'],None)[1])

    def test_account_probe_returns_to_original_plan_view_on_exception(self):
        chosen=surface(mode='计划视图')
        inv=Mock()
        inv.surfaces.return_value=([chosen],[])
        with patch.object(bg,'_com',return_value=nullcontext()),patch.object(bg,'_Inventory',return_value=inv),\
                patch.object(bg.quiet,'Lease',return_value=lease()),patch.object(bg,'_get_binding',return_value=None):
            with self.assertRaisesRegex(ValueError,'test'):
                with bg.background_workbench('accounts',chosen.account):
                    raise ValueError('test')
        self.assertEqual([c.args[1] for c in inv.select.call_args_list],['商品视图','计划视图'])
        self.assertIsNone(quiet.current())

    def test_windows_rejected_for_existing_draft_wrong_account_and_foreground(self):
        inventory=object.__new__(bg._Inventory)
        ordinary, draft=object(),object()
        inventory.docs=lambda hwnd:[ordinary,draft] if hwnd==12 else [ordinary]
        inventory.url=lambda n:'https://qianchuan.jinritemai.com/create-ad/overall-product?aavid=123456' if n is draft else ''
        inventory._mode=lambda doc,kind:('600000','商品视图') if doc is ordinary else None
        inventory.draft_product=lambda doc:None
        release=Mock()
        with patch('ctypes.windll.user32',release),patch.object(shop,'_workbench_handles',return_value=[10,11,12]),\
                patch.object(quiet,'foreground_owner',return_value=10),patch.object(quiet,'window_group',side_effect=lambda hwnd:hwnd):
            windows,issues=inventory.surfaces('accounts','111111')
        self.assertEqual(windows,[])
        self.assertTrue(any('前台' in msg for msg in issues))
        self.assertTrue(any('账户' in msg for msg in issues))
        self.assertEqual(inventory.docs(12),[ordinary,draft])

    def test_unknown_kind_and_bad_product_before_any_com_call(self):
        with patch.object(bg,'_com',side_effect=AssertionError):
            with self.assertRaises(ValueError): bg.read_background_accounts('123x')
            with self.assertRaises(ValueError): bg.background_status('publish')

    def test_window_used_by_person_interrupts_and_is_never_reclaimed(self):
        foreground=[99]
        binding=lease(lambda:foreground[0])
        call=Mock()
        with quiet.use(binding):
            action=quiet.pattern(call)
            action.Invoke()
            foreground[0]=10
            with self.assertRaises(quiet.BackgroundUnavailable): action.Invoke()
            foreground[0]=99
            with self.assertRaises(quiet.BackgroundUnavailable): action.Toggle()
        call.Invoke.assert_called_once()
        call.Toggle.assert_not_called()

    def test_mid_action_foreground_takeover_prevents_cleanup(self):
        foreground=[99]
        binding=lease(lambda:foreground[0])
        pattern=Mock()
        pattern.Invoke.side_effect=lambda:foreground.__setitem__(0,10)
        with quiet.use(binding):
            with self.assertRaises(quiet.BackgroundUnavailable): quiet.pattern(pattern).Invoke()
            with self.assertRaises(quiet.BackgroundUnavailable):quiet.pattern(pattern).Toggle()
        pattern.Toggle.assert_not_called()

    def test_configure_and_check_no_automatic_focus(self):
        raw=Node(AutoSetFocus=True)
        types=Node(CUIAutomation8='8',IUIAutomation2='2')
        create=Mock(return_value=raw)
        self.assertIs(quiet.client(create,types,True),raw)
        create.assert_called_once_with('8',interface='2')
        self.assertIs(raw.AutoSetFocus,False)
        with self.assertRaises(quiet.BackgroundUnavailable):
            quiet.client(Mock(side_effect=AttributeError),types,True)

    def test_unlabelled_details_and_search_do_not_focus_or_post_keys(self):
        ui=Mock()
        ui._nodes.return_value=[]
        field=Mock()
        ui.api.RawViewWalker.GetParentElement.return_value=None
        with quiet.use(lease()):
            with self.assertRaisesRegex(quiet.BackgroundUnavailable,'关闭控件'): shop.dismiss_detail(ui,10,object())
            with self.assertRaisesRegex(quiet.BackgroundUnavailable,'回车'): OfficialPlanView._search(ui,field,'test')
        ui.api.GetFocusedElement.assert_not_called()
        field.SetFocus.assert_not_called()

    def test_plain_text_without_semantic_action_has_no_mouse_fallback(self):
        ui=Mock()
        ui.u=Node(UIA_DocumentControlTypeId=1,UIA_TextControlTypeId=2,UIA_DataItemControlTypeId=3)
        ui._pattern.return_value=None
        ui.api.RawViewWalker.GetParentElement.return_value=None
        node=Node(CurrentName='日志',CurrentControlType=2,CurrentIsEnabled=True)
        with quiet.use(lease()),patch('ctypes.windll.user32',side_effect=AssertionError):
            with self.assertRaisesRegex(quiet.BackgroundUnavailable,'日志'):_LogWindow._click_text(ui,node)
        self.assertFalse(ui.api.ElementFromPoint.called)

    def test_semantic_leaf_action_runs_while_covered(self):
        ui=Mock()
        ui.u=Node(UIA_DocumentControlTypeId=1,UIA_TextControlTypeId=2,UIA_DataItemControlTypeId=3)
        action=Mock(CurrentDefaultAction='点击')
        ui._pattern.side_effect=lambda n,k:quiet.pattern(action) if k=='LegacyIAccessible' else None
        node=Node(CurrentName='日志',CurrentControlType=2,CurrentIsEnabled=True)
        with quiet.use(lease()): _LogWindow._click_text(ui,node)
        action.DoDefaultAction.assert_called_once_with()


class ScratchTests(unittest.TestCase):
    def setUp(self):
        self.surface=surface()
        self.ui=Mock()
        self.ui.docs.return_value=[]
        self.ui.fresh.return_value=object()
        self.ui._nodes.return_value=[object()]
        self.form=Mock()
        self.form._words.return_value=['选择要投放的商品']
        self.form._main.return_value=None
        self.form.account_page.return_value=None
        self.result=dict(product_id='123456',account_id='600000',accounts_complete=True,
                         accounts=[dict(id='shop',name='本店',eligible=True,selected=False,mall=True)],message='ok')
        self.form.run.return_value=self.result

    def probe(self):
        with quiet.use(lease()),patch.object(bg,'_OwnedDraft',return_value=self.form):
            return bg._probe(self.ui,self.surface,'123456')

    def test_one_exact_product_returns_verified_handle_and_removes_temp_form(self):
        result=self.probe()
        self.assertEqual(result,self.result)
        self.form.run.assert_called_once_with({'expected_account_id':'600000'},'123456','accounts')
        self.form.discard.assert_called_once_with('123456')

    def test_only_new_empty_form_may_be_queried_or_discarded(self):
        self.form._main.return_value=object()
        with self.assertRaisesRegex(bg.Unavailable,'已有商品'): self.probe()
        self.form.run.assert_not_called()
        self.form.discard.assert_not_called()

    def test_separate_list_never_reuses_pre_existing_draft(self):
        old=object()
        self.ui.docs.return_value=[old]
        self.ui.url.return_value='https://qianchuan.jinritemai.com/create-ad/overall-product?aavid=600000'
        self.ui.fresh.return_value=None
        def once(fn,message,*args):
            if not fn(): raise ValueError(message)
        with patch.object(bg,'_wait',side_effect=once),self.assertRaisesRegex(ValueError,'保留原草稿'):
            self.probe()
        self.ui.fresh.assert_called_once_with(self.surface,(old,))
        self.form.discard.assert_not_called()

    def test_incomplete_candidates_not_presented_as_zero_and_error_restores(self):
        self.result.update(accounts_complete=False,accounts=[])
        self.assertFalse(self.probe()['accounts_complete'])
        self.setUp()
        self.form.run.side_effect=ValueError('未读全')
        with self.assertRaisesRegex(ValueError,'未读全'): self.probe()
        self.form.discard.assert_called_once_with('123456')

    def test_changed_owner_and_failed_restoration_never_report_success(self):
        self.result.update(account_id='888888')
        with self.assertRaisesRegex(bg.Unavailable,'不一致'): self.probe()
        self.form.discard.assert_called_once_with('123456')
        self.setUp()
        self.form.discard.side_effect=bg.Unavailable('未返回原列表')
        with self.assertRaisesRegex(bg.Unavailable,'未返回'): self.probe()

    def test_absent_authorization_evidence_stays_unknown(self):
        self.assertIsNone(_account_row(['本店','ID: abc'],False,True)['eligible'])
        self.assertIs(_account_row(['本店','ID: abc','未授权'],False,True)['eligible'],False)

    def test_candidate_pagination_keeps_equal_names_with_different_handles(self):
        first=dict(total=2,selected=1,previous=False,next=object(),rows=[dict(id='a',name='同名',selected=True)])
        second=dict(total=2,selected=1,previous=True,next=None,rows=[dict(id='b',name='同名',selected=False)])
        self.form.account_page.side_effect=[first,second]
        self.result['accounts_complete']=False
        result=self.probe()
        self.assertTrue(result['accounts_complete'])
        self.assertEqual([r['id'] for r in result['accounts']],['a','b'])
        self.form._invoke.assert_called_once_with(first['next'])

    def test_candidate_pagination_wrong_total_or_selected_count_is_incomplete(self):
        self.result.update(accounts_complete=False,accounts=[])
        self.form.account_page.return_value=dict(total=2,selected=2,previous=False,next=None,
                                                rows=[dict(id='a',selected=False)])
        self.assertFalse(self.probe()['accounts_complete'])


class OptionTests(unittest.TestCase):
    def test_explicit_boolean_or_keep_backend_default(self):
        self.assertEqual(_options(dict(commission=None,smart_coupon=False,aigc_creative=True)),
                         {'smart_coupon':False,'aigc_creative':True})
        with self.assertRaises(ValueError): _options({'aigc_creative':'false'})

    def option(self,label,role,checked=True,kind='Button',toggle=True):
        node=Mock(CurrentName=label,CurrentAriaRole=role,CurrentIsEnabled=True)
        node.GetCurrentPropertyValue.return_value='checked='+str(checked).lower()
        pattern=Mock(CurrentToggleState=int(checked))
        form=object.__new__(DraftWindow)
        form.u=Node(UIA_AriaPropertiesPropertyId=1)
        form.doc=object()
        form._nodes=lambda doc,k:[node] if k==kind else []
        form._pattern=lambda n,k:pattern if ((k=='Toggle' and toggle) or (k=='Invoke' and not toggle)) else None
        form._guard=lambda:None
        return form,node,pattern

    def test_coupon_and_aigc_only_use_explicitly_associated_checkable_controls(self):
        for label,role in [('联盟合作达人自动投','switch'),('智能优惠券','button'),('开启智能优惠券后流量提升','switch')]:
            form,node,toggle=self.option(label,role)
            self.assertIsNone(form._optional_value('smart_coupon'))
            with self.assertRaisesRegex(ValueError,'无法|未提供'): form._apply_option('smart_coupon',False)
            toggle.Toggle.assert_not_called()
        form,node,toggle=self.option('AIGC 动态创意','switch',False)
        self.assertIs(form._optional_value('aigc_creative'),False)
        toggle.Toggle.side_effect=lambda:setattr(toggle,'CurrentToggleState',1)
        form._apply_option('aigc_creative',True)
        toggle.Toggle.assert_called_once()
        self.assertIs(form._optional_value('aigc_creative'),True)
        self.assertIsNone(form._optional_value('smart_coupon'))

    def test_aria_switch_reads_state_and_duplicate_labels_stop(self):
        form,node,action=self.option('智能优惠券','switch',True,toggle=False)
        action.Invoke.side_effect=lambda:setattr(node.GetCurrentPropertyValue,'return_value','checked=false')
        form._apply_option('smart_coupon',False)
        action.Invoke.assert_called_once()
        form._nodes=lambda doc,k:[node,node] if k=='Button' else []
        self.assertIsNone(form._optional_value('smart_coupon'))

    def test_anonymous_real_chromium_switch_requires_adjacent_text_in_right_region(self):
        form,node,toggle=self.option('','switch',True)
        form.u=Node(UIA_TextControlTypeId=20,UIA_GroupControlTypeId=26,UIA_DocumentControlTypeId=30,
                    UIA_AriaPropertiesPropertyId=1)
        node.CurrentLabeledBy=None
        walker=Mock()
        form.api=Node(RawViewWalker=walker)
        section=Node(CurrentControlType=26,CurrentName='增值权益')
        caption=Node(CurrentControlType=20,CurrentName='智能优惠券')
        walker.GetNextSiblingElement.return_value=caption
        walker.GetParentElement.side_effect=lambda n:section if n is node else None
        self.assertIs(form._optional_value('smart_coupon'),True)
        section.CurrentName='素材创意'
        self.assertIsNone(form._optional_value('smart_coupon'))
        caption.CurrentName='AIGC动态创意'
        self.assertIs(form._optional_value('aigc_creative'),True)
        caption.CurrentName='已启用'
        self.assertIsNone(form._optional_value('aigc_creative'))


class ExistingDraftTests(unittest.TestCase):
    def setUp(self):
        self.surface=surface(mode='已有草稿')
        self.surface.product='123456'
        self.ui=Mock()
        self.ui.draft_product.return_value=('600000','123456')
        self.form=Mock()
        self.row=object()
        self.form._main.return_value=self.row
        self.form._read_accounts.return_value=([(dict(id='first',eligible=True,selected=True),object())],True)

    def run_probe(self):
        with quiet.use(lease()),patch.object(bg,'_OwnedDraft',return_value=self.form):
            return bg._probe(self.ui,self.surface,'123456')

    def test_current_author_selector_is_only_read_and_keeps_filter_and_page(self):
        self.form._words.return_value=['为商品添加抖音号']
        self.form._read_accounts.return_value=([],False)
        result=self.run_probe()
        self.assertFalse(result['accounts_complete'])
        self.form._invoke.assert_not_called()
        self.form._pick_button.assert_not_called()
        self.form.account_page.assert_not_called()
        self.form.discard.assert_not_called()
        self.form.run.assert_not_called()

    def test_open_and_cancel_only_the_same_products_account_picker(self):
        window={'open':False}
        button=Node(CurrentName='管理手动添加抖音号')
        self.form._nodes.return_value=[button]
        self.form._invoke.side_effect=lambda n:window.update(open=True)
        self.form._words.side_effect=lambda:['为商品添加抖音号'] if window['open'] else []
        self.form._pick_button.side_effect=lambda label,scope:window.update(open=False)
        result=self.run_probe()
        self.assertTrue(result['accounts_complete'])
        self.form._invoke.assert_called_once_with(button)
        self.form._pick_button.assert_called_once_with('取消','当前商品已选：')
        self.form.discard.assert_not_called()
        self.form._new_product.assert_not_called()
        self.form._select_accounts.assert_not_called()
        self.assertFalse(window['open'])

    def test_different_product_uses_separate_regular_list_or_resumable_message(self):
        self.ui.draft_product.return_value=('600000','888888')
        with self.assertRaisesRegex(bg.Unavailable,'发生变化'): self.run_probe()
        self.form._invoke.assert_not_called()
        working=surface(hwnd=11)
        self.assertIs(bg._selection([self.surface,working],[],None,'999999')[0],working)
        self.assertIn('另开',bg._selection([self.surface],[],None,'999999')[1])
        self.assertIs(bg._selection([self.surface],[],None,'123456')[0],self.surface)

    def test_background_apply_keeps_draft_does_not_select_tabs(self):
        self.surface.mode='商品乘方草稿'
        self.ui.surfaces.return_value=([self.surface],[])
        with patch.object(bg,'_com',return_value=nullcontext()),patch.object(bg,'_Inventory',return_value=self.ui),\
                patch.object(bg.quiet,'Lease',return_value=lease()),patch.object(bg,'_get_binding',return_value=None):
            with bg.background_action('draft','600000','123456') as claimed:
                self.assertIs(claimed,self.surface)
                self.assertIs(quiet.current().draft_source,self.surface)
            with self.assertRaisesRegex(bg.Unavailable,'保留'):
                with bg.background_action('draft','600000','999999',allow_open=True): pass
        self.ui.select.assert_not_called()
        self.ui._invoke.assert_not_called()

    def test_nested_separate_list_has_its_own_handle_and_restores_parent(self):
        work=surface(hwnd=22,mode='计划视图')
        outer=lease()
        inner=quiet.Lease(22,20,lambda:99,lambda h:20)
        self.ui.surfaces.return_value=([work],[])
        with quiet.use(outer),patch.object(bg,'_com',return_value=nullcontext()),patch.object(bg,'_Inventory',return_value=self.ui),\
                patch.object(bg.quiet,'Lease',return_value=inner),patch.object(bg,'_preserve_page',return_value=nullcontext()) as pages:
            with bg.separate_background_list(work.account,10) as chosen:
                self.assertEqual(chosen.hwnd,22)
                self.assertIs(quiet.current().parent,outer)
            self.assertIs(quiet.current(),outer)
            pages.assert_called_once()
            self.ui.surfaces.return_value=([],[])
            with self.assertRaises(bg.NoSeparateWindow):
                with bg.separate_background_list(work.account,10): pass
            outer.interrupted=True
            with self.assertRaises(quiet.WindowInterrupted):
                with bg.separate_background_list(work.account,10): pass

    def test_existing_editor_is_preferred_to_list_and_neither_enters_other_account(self):
        editing=surface(mode='现有计划编辑')
        listing=surface(hwnd=22,mode='计划视图')
        self.ui.surfaces.return_value=([editing,listing],[])
        with patch.object(bg,'_com',return_value=nullcontext()),patch.object(bg,'_Inventory',return_value=self.ui),\
                patch.object(bg.quiet,'Lease',return_value=lease()),patch.object(bg,'_get_binding',return_value=None):
            with bg.background_action('existing','600000','987654') as chosen:
                self.assertIs(chosen,editing)
        self.ui.select.assert_not_called()
        self.ui.surfaces.assert_called_once_with('existing','600000',plan_id='987654')


if __name__=='__main__':
    unittest.main()

