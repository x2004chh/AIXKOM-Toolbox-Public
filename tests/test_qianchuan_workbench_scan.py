import sys
import unittest
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import Mock, patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'source'))
from doudian_workbench import DoudianWorkbenchError
from qianchuan_workbench_scan import _collect, _official, _row_evidence, _ProductView, read_product_view


P1, P2, P3 = ('2000000000000031567', '2000000000000031568', '2000000000000031569')
SHOP = [{'id': p, 'name': '相同商品名'} for p in (P1, P2, P3)]


class View:
    def __init__(self, *pages):
        self.pages, self.index, self.clicks = pages, 0, 0

    def stable(self, previous=None):
        page = self.pages[self.index]
        if previous == page['key']:
            raise DoudianWorkbenchError('分页未更新')
        return page

    def next_page(self):
        self.index += 1
        self.clicks += 1


def page(rows, index, count, prev, following):
    return {'key': str(index), 'scope': '全店有 121 件，当前商品视图 2 个，日期和账户以当前页面为准',
            'total': count, 'rows': rows, 'prev': prev, 'next': following}


class ProductTree(_ProductView):
    """Shape observed in the merchant workbench, with invented identifiers and data."""
    def __init__(self):
        self.index = 5
        self.visits = []
        self.missing_first = False
        self.missing_pager = False
        self.ids = [str(int(P1) + i) for i in range(45)]
        self.u = SimpleNamespace(UIA_DataItemControlTypeId='DataItem')
        self.api = SimpleNamespace(ControlViewWalker=SimpleNamespace(
            GetParentElement=lambda node: node.parent,
            GetNextSiblingElement=lambda node: node.sibling))
        self.build()

    @staticmethod
    def node(kind, name='', parent=None, value='', enabled=True):
        n = SimpleNamespace(CurrentName=name, CurrentIsEnabled=enabled, CurrentIsOffscreen=False,
                            CurrentControlType=kind, CurrentHelpText='', parent=parent, sibling=None,
                            value=value, children=[], selected=False)
        if parent is not None:
            parent.children.append(n)
        return n

    def build(self):
        self.doc = self.node('Document', '投放管理', value='https://qianchuan.jinritemai.com/overall-prom?aavid=180000000000001')
        for label in ('直播', '商品', '商品视图', '计划视图'):
            self.node('TabItem', label, self.doc).selected = label in ('商品', '商品视图')
        for name, value in (('开始日期', '2026-11-30'), ('结束日期', '2026-11-30'), ('输入商品名称/ID后回车搜索', '')):
            self.node('Edit', name, self.doc, value=value)
        summary = self.node('Table', parent=self.doc)
        self.node('DataItem', '共 45 个', summary)
        self.node('DataItem', '0.00', summary)
        table = self.node('Table', parent=self.doc)
        for pid in self.ids[(self.index-1)*10:self.index*10]:
            row = self.node('Group', parent=table)
            info = self.node('DataItem', f'商品自选 ID {pid} 价格 ¥399.90 计划 2 抖音号 2 素材', row)
            info.sibling = self.node('DataItem', '投放中', row)
        if self.missing_pager:
            return
        group = self.node('List', parent=self.doc)
        self.node('ListItem', '上一页' if self.index == 1 else 'left', group, enabled=self.index > 1)
        for i in range(2 if self.missing_first else 1, 6):
            self.node('ListItem', str(i), group)
        self.node('ListItem', '下一页' if self.index == 5 else 'right', group, enabled=self.index < 5)
        for el in group.children:
            el.CurrentIsOffscreen = True

    def _nodes(self, root, kind, name=None):
        result = []
        for child in root.children:
            if child.CurrentControlType == kind and (name is None or child.CurrentName == name):
                result.append(child)
            result.extend(self._nodes(child, kind, name))
        return result

    def _value(self, node):
        return node.value

    def _pattern(self, node, kind):
        return SimpleNamespace(CurrentIsSelected=node.selected) if kind == 'SelectionItem' else None

    def _invoke(self, node):
        if node.CurrentName == '1':
            self.index = 1
        elif node.CurrentName == 'right' and self.index < 5:
            self.index += 1
        else:
            raise AssertionError('非分页交互')
        self.visits.append(self.index)
        self.build()


class WorkbenchViewTests(unittest.TestCase):
    def test_card_plan_status_requires_explicit_count_after_product_id(self):
        basic = f'商品自选 ID {P1} 价格 ¥399 计划 2 抖音号 2 素材'
        self.assertEqual(_row_evidence(basic+' 投放中')['card_coverage'],'unknown')
        self.assertEqual(_row_evidence('商品卡计划数：5 '+basic)['card_coverage'],'unknown')
        self.assertEqual(_row_evidence(basic+' 商品卡计划数：0')['card_coverage'],'unknown')
        self.assertEqual(_row_evidence(basic+' 已建商品卡计划数：1')['card_coverage'],'confirmed')

    def test_workbench_entry_reads_45_then_restarts_at_first_on_second_scan(self):
        tree = ProductTree()
        products = [{'id': pid, 'name':'测试'} for pid in tree.ids]
        # Simulate the public Windows entry point while replacing only COM objects and time delays.
        with patch.dict(sys.modules, {'comtypes': Mock()}), patch('qianchuan_workbench_scan.sys.platform','win32'), \
                patch('qianchuan_workbench_scan._ProductView', return_value=tree), \
                patch('qianchuan_workbench_scan.time.sleep'):
            for _ in range(2):
                comparison = read_product_view(products)
                self.assertEqual(comparison['view_total'], 45)
                self.assertEqual(comparison['read_count'], 45)
                self.assertTrue(comparison['complete'])
                self.assertTrue(all(item['status']=='matched' for item in comparison['items']))
                self.assertIn('2026-11-30', comparison['scope'])
        self.assertEqual(tree.visits, [1, 2, 3, 4, 5]*2)

    def test_missing_first_control_identifies_recovery_without_false_absences(self):
        for issue in ('missing_first', 'missing_pager'):
            tree = ProductTree()
            setattr(tree, issue, True)
            tree.build()
            with patch('qianchuan_workbench_scan.time.sleep'), self.assertRaisesRegex(DoudianWorkbenchError,'第 1 页'):
                tree.first_page()
            self.assertEqual(tree.visits, [])

    def test_exact_visible_ids_separate_from_plan_and_account_ids(self):
        row = _row_evidence(f'商品自选 同名 ID {P1} | 价格 ￥399.90 计划 2 > 抖音号 2 > 已暂停 计划ID: {P2}')
        self.assertEqual((row['id'], row['status'], row['plan_ids']), (P1, 'matched', [P2]))
        self.assertIn('暂停', row['reason'])
        self.assertIn('商城资格待核对', row['reason'])
        self.assertEqual(_row_evidence(f'抖音号ID {P1} 计划ID {P2} 计划 2 >')['id'], '')

    def test_truncated_ids_need_exposed_full_accessible_details_or_official_links(self):
        text = '商品自选 同名 ID 381234... | 价格 ￥399.90 计划 2 > 抖音号 2 > 投放中'
        self.assertFalse(_row_evidence(text)['id'])
        self.assertEqual(_row_evidence(text, [P1])['id'], P1)
        self.assertEqual(_row_evidence(text, links=[f'https://haohuo.jinritemai.com/views/product/item2?id={P1}'])['id'], P1)
        self.assertFalse(_row_evidence(text, links=[f'https://example.com/product/detail/{P1}'])['id'])
        self.assertFalse(_row_evidence(text, links=[f'https://qianchuan.jinritemai.com/ad/detail?id={P1}'])['id'])
        self.assertFalse(_row_evidence(text, [P1, P2])['id'])

    def test_coverage_scoped_to_view_and_requires_all_pages(self):
        a = _row_evidence(f'ID {P1} | 价格 ￥399.90 计划 2 > 抖音号 2 > 投放中')
        b = _row_evidence(f'ID {P2} | 价格 ￥399.90 计划 0 > 抖音号 0 > 待投放')
        ui = View(page([a], 1, 2, False, True), page([b], 2, 2, True, False))
        out = _collect(ui, SHOP)
        self.assertEqual((ui.clicks, out['complete'], out['view_total'], out['total']), (1, True, 2, 3))
        self.assertEqual([x['status'] for x in out['items']], ['matched', 'absent', 'absent'])
        self.assertIn('当前账户', out['items'][2]['reason'])

    def test_unknown_id_partial_scan_or_nonfirst_page_preserves_only_proven_positives(self):
        a = _row_evidence(f'ID {P1} | 价格 ￥399.90 计划 2 > 投放中')
        b = _row_evidence(f'ID {P2} | 价格 ￥399.90 计划 0 > 待投放')
        for ui in [View(page([a, b], 1, 3, False, False)),
                   View(page([a, b], 2, 2, True, False)),
                   View(page([a, _row_evidence('ID 381234… | 计划 0 > 待投放')], 1, 2, False, False))]:
            out = _collect(ui, SHOP)
            self.assertFalse(out['complete'])
            self.assertTrue(out['warnings'])
            self.assertEqual([r['status'] for r in out['items']], ['matched', 'review', 'review'])

    def test_changed_scope_and_ended_plan_stay_in_review(self):
        a = _row_evidence(f'ID {P1} | 计划 1 > 已删除')
        self.assertEqual(a['status'], 'review')
        other = page([_row_evidence(f'ID {P2} | 计划 3 >')], 2, 2, True, False)
        other['scope'] = '另一账户'
        result = _collect(View(page([a], 1, 2, False, True), other), SHOP)
        self.assertFalse(result['complete'])
        self.assertTrue(all(r['status'] == 'review' for r in result['items']))

    def test_workbench_documents_require_official_origin(self):
        self.assertTrue(_official('https://qianchuan.jinritemai.com/'))
        self.assertFalse(_official('https://qianchuan.jinritemai.com.example.com/'))
        self.assertFalse(_official('file:///temp/商品视图'))


if __name__ == '__main__':
    unittest.main()
