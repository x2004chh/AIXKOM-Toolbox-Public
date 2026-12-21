import sys
import tempfile
import unittest
import zipfile
from pathlib import Path

sys.path.insert(0,str(Path(__file__).resolve().parents[1] / 'source'))
from qianchuan_product_file import load_product_file


class ProductFileTests(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)

    def test_csv_encodings_duplicate_prices_status_and_long_ids(self):
        for encoding in ('utf-8-sig','gb18030'):
            with self.subTest(encoding=encoding):
                file = self.root / '商品.csv'
                src = ('店铺在售商品\n商品标题,商品ID,售卖状态,商家编码\n'
                       '"夏装,上衣",2000000000000031567,售卖中,AB001\n'
                       '下架款,2000000000000004345,仓库中,A001\n'
                       '"夏装,上衣",2000000000000031567,售卖中,AB002')
                file.write_bytes(src.encode(encoding))
                self.assertEqual(load_product_file(file)['items'], [{'id':'2000000000000031567','name':'夏装,上衣'}])

    def test_tsv_and_csv_export_preserving_literal_string(self):
        file = self.root / '商品.tsv'
        file.write_text('商品编号\t商品名称\n="3877777777777777777"\t裤子',encoding='utf-8')
        self.assertEqual(load_product_file(file)['items'][0]['id'],'3877777777777777777')

    def test_only_explicit_style_columns_and_conflicts_per_product(self):
        path=self.root/'货号.tsv'
        path.write_text('商品ID\t商品名称\t商家编码\t货号\t款号\n'
                        '2000000000000031567\t放有999的标题\tSKU-88\t0012A\t0012A\n'
                        '2000000000000031568\t未知货号\tSKU-99\t\t\n'
                        '2000000000000031569\t冲突\tSKU-00\tA\tB\n'
                        '2000000000000031569\t冲突的重复行\tSKU-00\tA\t\n',encoding='utf-8')
        a,b,c=load_product_file(path)['items']
        self.assertEqual(a['product_code'],'0012A')
        self.assertNotIn('product_code',b)
        self.assertNotIn('product_code',c)
        self.assertIn('不同货号',c['product_code_issue'])

    def test_xlsx_labeled_zero_padded_number_static_formulas_and_unsupported_display(self):
        path=self.root/'款号.xlsx'
        with zipfile.ZipFile(path,'w') as book:
            book.writestr('xl/workbook.xml','<workbook xmlns:r="u"><sheets><sheet name="在售" r:id="r"/></sheets></workbook>')
            book.writestr('xl/_rels/workbook.xml.rels','<Relationships><Relationship Id="r" Target="worksheets/s.xml"/></Relationships>')
            book.writestr('xl/styles.xml','<styleSheet><numFmts><numFmt numFmtId="164" formatCode="00000"/>'
                          '<numFmt numFmtId="165" formatCode="000-00"/></numFmts><cellXfs><xf numFmtId="0"/>'
                          '<xf numFmtId="164"/><xf numFmtId="165"/></cellXfs></styleSheet>')
            cells=['<c r="B2" s="1"><v>37</v></c>','<c r="B3"><f>"0008X"</f></c>',
                   '<c r="B4" s="2"><v>758</v></c>','<c r="B5"><f>8+8</f><v>16</v></c>']
            rows=''.join(f'<row r="{i}"><c r="A{i}" t="inlineStr"><is><t>200000000000003156{i}</t></is></c>'+c+'</row>'
                         for i,c in enumerate(cells,2))
            book.writestr('xl/worksheets/s.xml','<worksheet><sheetData><row r="1"><c r="A1" t="inlineStr"><is><t>商品ID</t></is></c>'
                          '<c r="B1" t="inlineStr"><is><t>款号</t></is></c></row>'+rows+'</sheetData></worksheet>')
        self.assertEqual([x.get('product_code') for x in load_product_file(path)['items']],['00037','0008X',None,None])

    def test_ambiguous_and_rounded_csvs(self):
        file = self.root / '商品.csv'
        for content, error in [('SKU ID,商家编码\n123,999','表头'),
                               ('商品ID,商品名称\n3.8709876543211E+18,外套','丢失精度'),
                               ('商品ID,商品名称\n,外套','完整数字'),
                               ('商品ID,售卖状态\n385991234567890123,待审核','状态'),
                               ('商品ID,售卖状态\n385991234567890123,仓库中','没有可用')]:
            with self.subTest(content=content):
                file.write_text(content,encoding='utf-8')
                with self.assertRaisesRegex(ValueError,error):
                    load_product_file(file)

    def workbook(self, id_xml):
        file = self.root / '产品表.xlsx'
        with zipfile.ZipFile(file,'w') as book:
            book.writestr('xl/workbook.xml','<workbook xmlns:r="urn:r"><sheets><sheet name="说明" r:id="r0"/><sheet name="商品" r:id="r1"/></sheets></workbook>')
            book.writestr('xl/_rels/workbook.xml.rels', '<Relationships><Relationship Id="r0" Target="worksheets/sheet1.xml"/><Relationship Id="r1" Target="/xl/worksheets/sheet2.xml"/></Relationships>')
            book.writestr('xl/worksheets/sheet1.xml','<worksheet><sheetData/></worksheet>')
            book.writestr('xl/sharedStrings.xml','<sst><si><t>商品ID</t></si><si><t>商品名称</t></si><si><r><t>38123456</t></r><r><t>78901234567</t></r></si></sst>')
            book.writestr('xl/worksheets/sheet2.xml','<worksheet><sheetData><row r="1"><c r="B1" t="s"><v>0</v></c><c r="F1" t="s"><v>1</v></c></row>'
                          '<row r="2">'+id_xml+'<c r="F2" t="inlineStr"><is><t>羊毛外套</t></is></c></row></sheetData></worksheet>')
        return file

    def test_xlsx_real_strings_and_exact_xml_integer(self):
        value = '2000000000000031567'
        for cell in ['<c r="B2" t="s"><v>2</v></c>',
                     '<c r="B2" t="inlineStr"><is><t>'+value+'</t></is></c>',
                     '<c r="B2"><v>'+value+'</v></c>',
                     '<c r="B2" t="str"><f>"'+value+'"</f></c>']:
            with self.subTest(cell=cell):
                self.assertEqual(load_product_file(self.workbook(cell))['items'],[{'id':value,'name':'羊毛外套'}])

    def test_xlsx_precision_errors_abort_batch(self):
        for cell in ['<c r="B2"><v>2000000000000003500</v></c>',
                     '<c r="B2"><v>3.81234567890124E+18</v></c>',
                     '<c r="B2"><f>A2+1</f><v>2000000000000003500</v></c>']:
            with self.subTest(cell=cell), self.assertRaisesRegex(ValueError,'丢失精度'):
                load_product_file(self.workbook(cell))


if __name__ == '__main__':
    unittest.main()
