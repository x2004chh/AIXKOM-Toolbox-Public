import csv
import sys
import tempfile
import unittest
import zipfile
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'source'))
from qianchuan_offline import reconcile_plan_file


class PlanFileTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.shop = [{'id': str(i), 'name': '商品' + str(i)} for i in (11, 12, 13, 14, 15)]

    def csv(self, rows, suffix='.csv'):
        path = self.root / ('商品计划' + suffix)
        with path.open('w', newline='', encoding='utf-8-sig') as output:
            csv.writer(output, delimiter='\t' if suffix == '.tsv' else ',').writerows(rows)
        return path

    def test_multi_product_plans_repeated_headers_scoped_absence(self):
        header = ['日期', '商品ID列表', '计划 ID', '计划状态', '是否可投商城', '广告账户ID']
        data = self.csv([['2026年11月报表'], header, ['2026-11-30', '11、12', '501', '已暂停', '是', '8'],
                         ['2026-11-30', '11、12', '501', '已暂停', '是', '8'], header,
                         ['2026-11-30', '["11","13"]', '502', '投放中', '', '9']], '.tsv')
        result = reconcile_plan_file(data, self.shop + self.shop[:1])
        self.assertEqual((result['total'], result['filename']), (5, data.name))
        a, b, c, d, _ = result['items']
        self.assertEqual((a['status'], a['plan_ids']), ('matched', ['501', '502']))
        self.assertIn('多个投放账户', a['reason'])
        self.assertIn('已暂停', b['reason'])
        self.assertIn('可投商城', b['reason'])
        self.assertIn('商城资格待核对', c['reason'])
        self.assertEqual((d['status'], d['plan_ids']), ('absent', []))
        self.assertIn('范围取决于', d['reason'])
        self.assertNotIn('可建', d['reason'])

    def test_deleted_unknown_missing_plan_live_and_shop_managed(self):
        path = self.csv([['商品ID', '计划ID', '计划状态', '投放场景'],
                         ['11', '501', 'DELETE', '商品乘方'], ['12', '502', '未来状态', '商品乘方'],
                         ['13', '', '已开启', '商品乘方'], ['15', '503', '投放中', '推直播'],
                         ['', '504', '已开启', '全店托管']])
        result = reconcile_plan_file(path, self.shop)['items']
        self.assertTrue(all(r['status'] == 'review' for r in result))
        self.assertIn('历史', result[0]['reason'])
        self.assertIn('未知', result[1]['reason'])
        self.assertIn('缺少计划 ID', result[2]['reason'])
        self.assertIn('全店托管', result[3]['reason'])
        self.assertEqual(result[4]['plan_ids'], [])

    def test_no_guessing_by_dates_names_sku_or_explicit_other_accounts(self):
        for header in (['商品名称', '计划名称', '日预算'], ['SKU ID', '计划ID'], ['日期', '计划ID'],
                       ['商品ID', '广告账户ID'], ['商品ID', '计划名']):
            with self.subTest(header=header), self.assertRaisesRegex(ValueError, '表头'):
                reconcile_plan_file(self.csv([header, list(range(1, len(header) + 1))]), self.shop)
        path = self.csv([['商品ID', '计划ID', '投放账户ID'], ['11', '501', '22'], ['12', '502', '']])
        items = reconcile_plan_file(path, [dict(row, advertiser_id='21') for row in self.shop])['items']
        self.assertEqual(items[0]['status'], 'absent')
        self.assertEqual(items[1]['status'], 'review')
        self.assertIn('账户', items[1]['reason'])

    def test_rejects_scientific_and_non_id_cells(self):
        for product, plan in [('3.218E18', '501'), ('11', '5.011E2'), ('11,商品12', '501'),
                              ('11', '2026-11-30'), ('["11",0.7]', '501')]:
            with self.subTest(product=product, plan=plan), self.assertRaisesRegex(ValueError, 'ID'):
                reconcile_plan_file(self.csv([['商品ID', '计划ID'], [product, plan]]), self.shop)

    def test_xlsx_multiple_sheets_preserve_ids_or_reject_rounding(self):
        path = self.root / '计划.xlsx'
        long_id = '2000000000000031567'
        def cell(ref, text):
            return f'<c r="{ref}" t="inlineStr"><is><t>{text}</t></is></c>'
        def workbook(plan_cell):
            with zipfile.ZipFile(path, 'w') as book:
                book.writestr('xl/workbook.xml', '<workbook xmlns:r="ref"><sheets>'
                              '<sheet name="封面" r:id="r1"/><sheet name="明细" r:id="r2"/></sheets></workbook>')
                book.writestr('xl/_rels/workbook.xml.rels', '<Relationships>'
                              '<Relationship Id="r1" Target="worksheets/1.xml"/>'
                              '<Relationship Id="r2" Target="worksheets/2.xml"/></Relationships>')
                book.writestr('xl/worksheets/1.xml', '<worksheet/>')
                rows = '<row r="1">' + cell('A1', '商品ID') + cell('B1', '计划ID') + '</row>'
                rows += '<row r="2">' + cell('A2', long_id) + plan_cell + '</row>'
                book.writestr('xl/worksheets/2.xml', '<worksheet><sheetData>' + rows + '</sheetData></worksheet>')
        shop = [{'id': long_id, 'name': '长 ID 商品'}]
        workbook(cell('B2', '2000000000000000256'))
        self.assertEqual(reconcile_plan_file(path, shop)['items'][0]['plan_ids'], ['2000000000000000256'])
        workbook('<c r="B2"><v>2000000000000000100</v></c>')
        with self.assertRaisesRegex(ValueError, '精度'):
            reconcile_plan_file(path, shop)

    def test_conflicts_and_gaps_do_not_override_other_proved_relation(self):
        path = self.csv([['商品ID', '计划ID', '状态'], ['11', '501', '已删除'], ['11', '501', '投放中'],
                         ['12', '502', '已删除'], ['12', '503', '已暂停'], ['', '504', '已暂停']])
        items = reconcile_plan_file(path, self.shop)['items']
        self.assertEqual(items[0]['status'], 'review')
        self.assertIn('历史和其他状态', items[0]['reason'])
        self.assertEqual(items[1]['status'], 'matched')
        self.assertEqual(items[2]['status'], 'review')
        self.assertIn('缺少商品 ID', items[2]['reason'])


if __name__ == '__main__':
    unittest.main()
