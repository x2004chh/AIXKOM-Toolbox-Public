"""Offline Chromium regression for the merchant's unpaginated homepage-video cards."""
import shutil
import unittest
from contextlib import contextmanager
from pathlib import Path
from unittest.mock import patch

from test_qianchuan_web_plans import CHROME, PLAYWRIGHT, fixture
from qianchuan_errors import ProductDraftIssue
from qianchuan_web_draft import Draft
from qianchuan_web_materials import ProductMaterials, assets_from
from qianchuan_webview2 import SessionError


PRODUCT = '3911111111111111111'
OTHER = '3933333333333333333'
IDS = ['7710000000000000001', '7710000000000000002', '7710000000000000003', '7710000000000000004']
ACTORS = [{'id': 'first', 'name': '店铺0'}, {'id': 'second', 'name': '店铺1'}]
LIBRARY = (Path(__file__).parent/'fixtures/qianchuan_rolling_materials.js').read_text(encoding='utf-8')


@contextmanager
def rolling(**options):
    with fixture('native-settings', script='qianchuan_web_draft.cjs') as page:
        page.evaluate(LIBRARY, {'product': PRODUCT, 'other': OTHER, 'ids': IDS, **options})
        draft = Draft(page, PRODUCT, '88888888')
        try:
            yield page, draft
        finally:
            if page.evaluate('()=>window.submissions', None):
                raise AssertionError('素材操作触发了发布按钮。')


def opened_library(draft):
    material = draft._materials(ACTORS[0], ACTORS)
    material._open()
    if not material._op('openV'):
        raise AssertionError('未从当前商品和抖音号打开主页库。')
    material.owns_library = True
    return material


def choose(material, page, index):
    row = page['rows'][index]
    return material._op('choose', index=index, rowText=row['text'], links=row['links'])


def counts(page):
    return page.evaluate('()=>window.rollingCounts', None)


@unittest.skipUnless(PLAYWRIGHT.is_dir() and CHROME.is_file() and shutil.which('node'), '需要本机 Chromium 验证原生素材列表。')
class RollingMaterialTests(unittest.TestCase):
    def test_selects_four_exact_posts_then_verifies_other_author_empty_and_first_author_still_has_four(self):
        with rolling() as (page, draft):
            first = draft._materials(ACTORS[0], ACTORS)
            result = first.videos(add=True, expected=IDS)
            self.assertEqual((result['account_id'], result['status'], result['video_ids'], result['selected_ids']),
                             ('first', 'matched', IDS, IDS))
            second = draft._materials(ACTORS[1], ACTORS).videos(add=True)
            self.assertEqual((second['account_id'], second['status'], second['count'], second['selected_ids']),
                             ('second', 'eligible_empty', 0, []))
            self.assertEqual(draft._materials(ACTORS[0], ACTORS).assets()['videos'], IDS)
            events = counts(page)
            self.assertEqual(events['covers'], IDS)
            self.assertEqual(events['libraries'], ['first', 'second'])
            self.assertEqual((events['libraryConfirm'], events['formConfirm']), (1, 1))

    def test_stale_mismatched_or_missing_works_id_and_mismatched_selected_count_block_clicks(self):
        with rolling() as (page, draft):
            material = opened_library(draft)
            sample = material._op('page')
            self.assertEqual((sample['total'], sample['selected'], sample['next']), (4, 0, False))
            update = """a=>{
                const c=document.querySelectorAll('#rolling-library [data-auto-id="create-material-card"]')[1];
                if(a===null)c.removeAttribute('awemeitemid');else c.setAttribute('awemeitemid',a);
                return true}"""
            for invalid in (None, IDS[0], IDS[1][:-1]):
                with self.subTest(id=invalid):
                    page.evaluate(update, invalid)
                    self.assertIsNone(material._op('page'))
                    self.assertFalse(choose(material, sample, 1))
            page.evaluate(update, IDS[1])
            self.assertTrue(choose(material, sample, 1))
            self.assertEqual(material._op('page')['selected'], 1)
            self.assertEqual([row['selected'] for row in material._op('page')['rows']], [False, True, False, False])
            page.evaluate("()=>{document.querySelector('#rolling-library .selection').innerText='已选择 0：';return true}", None)
            self.assertIsNone(material._op('page'))
            self.assertFalse(choose(material, sample, 2))
            self.assertEqual(counts(page)['covers'], [IDS[1]])

    def test_another_product_cannot_be_selected_or_added_to_the_selected_assets(self):
        with rolling(otherIndex=1) as (page, draft):
            material = opened_library(draft)
            sample = material._op('page')
            self.assertIn(OTHER, sample['rows'][1]['text'])
            self.assertFalse(choose(material, sample, 1))
            material._close(library=True)
            material._close()
            intended = [IDS[0], IDS[2], IDS[3]]
            self.assertEqual(material.videos(add=True, expected=intended)['selected_ids'], intended)
            self.assertEqual(counts(page)['covers'], intended)

    def test_two_posts_with_one_cover_and_indistinguishable_player_cannot_be_confirmed_in_the_parent(self):
        with rolling(sameCover=True, sharedVideo=True) as (page, draft):
            material = draft._materials(ACTORS[0], ACTORS)
            with self.assertRaises((ProductDraftIssue, ValueError)):
                material.videos(add=True, expected=IDS)
            self.assertEqual(counts(page)['formConfirm'], 0)

    def test_existing_four_ticks_with_zero_new_preserves_four_ids_and_never_selects_or_applies_twice(self):
        with rolling(incrementalFooter=True) as (page, draft):
            first = draft._materials(ACTORS[0], ACTORS)
            self.assertEqual(first.videos(add=True, expected=IDS)['selected_ids'], IDS)
            self.assertEqual(first.videos(add=True, expected=IDS)['selected_ids'], IDS)
            saved = draft._materials(ACTORS[0], ACTORS)
            saved._open()
            self.assertEqual(assets_from(saved._op('assets'))['videos'], IDS)
            self.assertTrue(saved._op('openV'))
            saved.owns_library = True
            self.assertEqual(page.evaluate("()=>document.querySelector('#rolling-library .selection').innerText", None),
                             '已选择 0：')
            self.assertEqual(saved._op('page')['selected'], 4)
            self.assertTrue(all(row['selected'] for row in saved._op('page')['rows']))
            page.evaluate("""()=>{for(const c of document.querySelectorAll('#rolling-library .oc-create-material-card-selected')){
                c.classList.add('oc-create-material-card-disabled')}return true}""", None)
            self.assertTrue(all(row['enabled'] and row['selected'] for row in saved._op('page')['rows']))
            self.assertFalse(saved._op('choose', index=0, rowText='作品ID：'+IDS[0]+'\n商品ID：'+PRODUCT, links=[]))
            page.evaluate("""()=>{document.querySelector('#rolling-library .oc-create-material-card-selected')
                .classList.remove('oc-create-material-card-selected');return true}""", None)
            self.assertIsNone(saved._op('page'))
            self.assertFalse(saved._op('choose', index=0, rowText='作品ID：'+IDS[0]+'\n商品ID：'+PRODUCT, links=[]))
            saved._close(library=True)
            saved._close()
            # Losing the current parent's ID evidence also forbids accepting four ticks against a zero footer.
            unbound = opened_library(draft)
            self.assertIsNone(unbound._op('page'))
            self.assertEqual(counts(page)['covers'], IDS)
            self.assertEqual((counts(page)['libraryConfirm'], counts(page)['formConfirm']), (1, 1))

    def test_one_existing_tick_plus_three_new_is_verified_with_incremental_footer(self):
        with rolling(incrementalFooter=True) as (page, draft):
            first = opened_library(draft)
            initial = first._op('page')
            self.assertTrue(choose(first, initial, 0))
            first._close(library=True, confirm=True)
            self.assertEqual(assets_from(first._op('assets'))['videos'], [IDS[0]])
            first._close(confirm=True)
            copied = draft._materials(ACTORS[0], ACTORS).videos(add=True, expected=IDS)
            self.assertEqual(copied['selected_ids'], IDS)
            self.assertEqual(counts(page)['covers'], IDS)
            self.assertEqual((counts(page)['libraryConfirm'], counts(page)['formConfirm']), (2, 2))

    def test_list_without_end_marker_can_scroll_once_per_count_but_never_authorizes_selection(self):
        with rolling(unfinished=True) as (page, draft):
            material = opened_library(draft)
            self.assertTrue(material._op('library_status')['owned'])
            self.assertIsNone(material._op('page'))
            with patch.object(material, '_page_wait', .25):
                with self.assertRaisesRegex(ValueError, '分页'):
                    material._await_library_page()
            self.assertFalse(material._op('choose', index=0, rowText='作品ID：'+IDS[0]+'\n商品ID：'+PRODUCT, links=[]))
            self.assertEqual((counts(page)['scroll'], counts(page)['covers']), (1, []))
            page.evaluate("""()=>{const el=document.querySelector('#rolling-library .ovui-infinite-scroll');
                el.classList.add('ovui-infinite-scroll--nomore');
                const p=document.createElement('p');p.innerText='没有更多了';el.append(p);return true}""", None)
            self.assertEqual(material._op('page')['total'], 4)
            self.assertFalse(material._op('load_more'))

    def test_unknown_modal_after_verified_list_blocks_next_cover_and_all_confirmation_buttons(self):
        with rolling() as (page, draft):
            material = opened_library(draft)
            sample = material._op('page')
            page.evaluate("()=>{window.addUnknownMaterialDialog();return true}", None)
            with self.assertRaisesRegex(RuntimeError, '弹窗'):
                choose(material, sample, 0)
            events = counts(page)
            self.assertEqual((events['covers'], events['foreign'], events['libraryConfirm'], events['formConfirm']),
                             ([], 0, 0, 0))

    def test_unfinished_bound_library_can_retry_then_read_and_select_exactly_once(self):
        with rolling(unfinished=True) as (page, draft):
            material = draft._materials(ACTORS[0], ACTORS)
            with patch.object(material, '_page_wait', .25):
                with self.assertRaises(SessionError) as raised:
                    material.videos(add=True)
            error = raised.exception
            self.assertEqual((error.code, error.kind, error.product_id, error.author_id),
                             ('material_read_unverified', 'qianchuan', PRODUCT, 'first'))
            self.assertEqual(material._op('status'), {'material':False, 'library':False})
            first = counts(page)
            self.assertEqual((first['scroll'], first['covers'], first['libraryConfirm'], first['formConfirm']),
                             (1, [], 0, 0))
            page.evaluate("""()=>{
                const entry=document.querySelector('#rolling-parent .add'),open=entry.onclick;
                entry.onclick=()=>{open();const scroller=document.querySelector('#rolling-library .ovui-infinite-scroll');
                    scroller.classList.add('ovui-infinite-scroll--nomore');
                    const end=document.createElement('p');end.innerText='没有更多了';scroller.append(end);};return true
                }""", None)
            result = draft._materials(ACTORS[0], ACTORS).videos(add=True, expected=IDS)
            self.assertEqual(result['selected_ids'], IDS)
            second = counts(page)
            self.assertEqual((second['covers'], second['libraryConfirm'], second['formConfirm']), (IDS, 1, 1))

    def test_loading_bound_empty_library_keeps_structured_retry_through_actual_draft_prepare(self):
        with rolling() as (page, draft):
            page.evaluate("""()=>{
                const entry=document.querySelector('#rolling-parent .add'),open=entry.onclick;
                entry.onclick=()=>{open();const library=document.getElementById('rolling-library');
                    library.querySelector('.viewport').replaceChildren();library.setAttribute('aria-busy','true');};
                return true}""", None)
            request = dict(product_id=PRODUCT, expected_account_id='88888888', account_ids=['first','second'],
                           budget='300', roi='7.99', plan_name='53009 26.12.01', include_videos=True,
                           commission=False, smart_coupon=False, aigc_creative=False)
            with patch.object(ProductMaterials, '_page_wait', .25):
                with self.assertRaises(SessionError) as raised:
                    draft.prepare(request)
            self.assertEqual(raised.exception.code, 'material_read_unverified')
            self.assertEqual((raised.exception.product_id, raised.exception.author_id), (PRODUCT, 'first'))
            self.assertEqual(draft._materials(ACTORS[0], ACTORS)._op('status'), {'material':False, 'library':False})
            events = counts(page)
            self.assertEqual((events['covers'], events['libraryConfirm'], events['formConfirm']), ([], 0, 0))

    def test_unfinished_library_with_conflicting_scope_ids_counts_or_empty_state_is_not_retryable(self):
        faults = ('source', 'filter', 'count', 'empty', 'metadata', 'selection', 'busy-source')
        for fault in faults:
            with self.subTest(fault=fault), rolling(unfinished=True) as (page, draft):
                page.evaluate("""fault=>{
                    const entry=document.querySelector('#rolling-parent .add'),open=entry.onclick;
                    entry.onclick=()=>{open();const library=document.getElementById('rolling-library');
                        if(fault==='source'||fault==='busy-source')library.querySelector('input').value='其他素材';
                        if(fault==='busy-source')library.setAttribute('aria-busy','true');
                        if(fault==='filter')library.querySelectorAll('input[type=checkbox]')[1].checked=true;
                        if(fault==='count'||fault==='empty'){
                            const p=document.createElement('p');p.innerText=fault==='count'?'共 1 条记录':'暂无可选视频，可能原因：';
                            library.querySelector('.viewport').append(p);}
                        if(fault==='metadata')library.querySelector('[awemeitemid]').removeAttribute('awemeitemid');
                        if(fault==='selection')library.querySelector('.selection').innerText='已选择 1：';
                    };return true}""", fault)
                material = draft._materials(ACTORS[0], ACTORS)
                with patch.object(material, '_page_wait', .1):
                    with self.assertRaises(ProductDraftIssue):
                        material.videos(add=True)
                self.assertEqual(material._op('status'), {'material':False, 'library':False})
                events = counts(page)
                self.assertEqual((events['covers'], events['libraryConfirm'], events['formConfirm']), ([], 0, 0))

    def test_loading_with_foreign_dialog_or_changed_product_keeps_hard_error_and_never_confirms(self):
        for fault in ('foreign', 'product'):
            with self.subTest(fault=fault), rolling(unfinished=True) as (page, draft):
                page.evaluate("""fault=>{
                    const entry=document.querySelector('#rolling-parent .add'),open=entry.onclick;
                    entry.onclick=()=>{open();document.getElementById('rolling-library').setAttribute('aria-busy','true');
                        if(fault==='foreign')window.addUnknownMaterialDialog();
                        else document.querySelector('table').rows[0].cells[0].innerText='商品 ID：3933333333333333333';
                    };return true}""", fault)
                material = draft._materials(ACTORS[0], ACTORS)
                with patch.object(material, '_page_wait', .1):
                    with self.assertRaises(RuntimeError) as raised:
                        material.videos(add=True)
                self.assertNotEqual(getattr(raised.exception, 'code', ''), 'material_read_unverified')
                events = counts(page)
                self.assertEqual((events['covers'], events['foreign'], events['libraryConfirm'], events['formConfirm']),
                                 ([], 0, 0, 0))

    def test_author_changes_after_pending_read_are_not_retried_or_cancelled_as_owned(self):
        with rolling(unfinished=True) as (page, draft):
            material = draft._materials(ACTORS[0], ACTORS)
            wait = material._await_library_page
            def changed_author():
                try:
                    wait()
                except ValueError:
                    page.evaluate("""()=>{
                        const tabs=document.querySelectorAll('#rolling-parent .ovui-tabs__tab');
                        tabs[0].classList.remove('ovui-tabs__tab--active');
                        tabs[1].classList.add('ovui-tabs__tab--active');return true}""", None)
                    raise
            with patch.object(material, '_page_wait', .1), patch.object(material, '_await_library_page', changed_author):
                with self.assertRaises(SessionError) as raised:
                    material.videos(add=True)
            self.assertEqual(raised.exception.code, 'material_scope_unverified')
            self.assertEqual(material._op('status'), {'material':True, 'library':True})
            events = counts(page)
            self.assertEqual((events['covers'], events['foreign'], events['libraryConfirm'], events['formConfirm']),
                             ([], 0, 0, 0))
