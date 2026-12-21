"""DOM-free fixtures for signed-in Workbench completeness and identity checks."""
import sys
import unittest
from unittest.mock import patch
from pathlib import Path
sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "source"))
from doudian_workbench import _UI, _unfiltered_query, _collect, _official, _page, DoudianWorkbenchError


class Pages:
    def __init__(self, *pages):
        self.pages, self.i = pages, 0
    def reset(self):
        self.i = 0
    def stable(self, previous=None):
        return self.pages[self.i]
    def prev_enabled(self):
        return self.i > 0
    def full_page(self, total, initial):
        return initial
    def next_enabled(self):
        return self.i < len(self.pages)-1
    def next_page(self):
        self.i += 1


class WorkbenchTests(unittest.TestCase):
    def test_official_host_and_route(self):
        self.assertTrue(_official("https://fxg.jinritemai.com/ffa/g/list?a=2"))
        for url in ("http://fxg.jinritemai.com/ffa/g/list","https://fxg.jinritemai.com.example/ffa/g/list",
                    "https://fxg.jinritemai.com/ffa/g/listing", "file:///goods/商品管理"):
            self.assertFalse(_official(url))

    def test_id_is_preserved_as_string(self):
        row = ". AIXKOM｜测试商品 ID：2000000000000004012 货号：28242 复制货号"
        self.assertEqual(_page(["共 1 件商品"], [row, "经营状态"]), (1, {"2000000000000004012": "AIXKOM｜测试商品"}))

    def test_reads_only_labeled_code_after_product_id_and_carries_it_across_pages(self):
        page1=_page(['共 4 件商品'],['标题里货号：错误 ID：3700000000000000001 货号：0012 复制货号',
                                         '测试商品 ID：3700000000000000002 款号：A 025 复制款号'],include_codes=True)
        page2=_page(['共 4 件商品'],['标题0018 ID：3700000000000000003 商家编码：0018',
                                      '冲突 ID：3700000000000000004 货号：78 复制货号 款号：87 复制款号'],include_codes=True)
        items=_collect(Pages(page1,page2))['items']
        self.assertEqual([i.get('product_code') for i in items],['0012','A 025',None,None])
        self.assertIn('不同货号',items[3]['product_code_issue'])

    def test_incomplete_or_duplicate_is_rejected(self):
        for pages in ([(2, {"1": "甲"})], [(2, {"1": "甲"}), (2, {"1": "甲"})],
                      [(2, {"1":"甲"}), (3, {"2":"乙"})], [(1,{"1":"甲"}),(1,{"2":"乙"})]):
            with self.subTest(pages=pages), self.assertRaises(DoudianWorkbenchError):
                _collect(Pages(*pages))

    def test_complete_pagination(self):
        got=_collect(Pages((2,{"1":"甲"}),(2,{"2":"乙"})))
        self.assertTrue(got['complete'])
        self.assertEqual(got['items'],[{"id":"1","name":"甲"},{"id":"2","name":"乙"}])

    def test_filtered_row_count_is_never_inferred(self):
        for totals, cells in (([], []), (["共 100 件商品"], []), (["共 1 件商品","共 2 件商品"], [])):
            with self.assertRaises(DoudianWorkbenchError):
                _page(totals, cells)


    def test_filtered_address_refuses_unknown_parameters(self):
        base = "https://fxg.jinritemai.com/ffa/g/list?"
        self.assertTrue(_unfiltered_query(base + "pigeon_desk_act_id=45&sov_draft_status=0&sov_goodsType=0"))
        self.assertFalse(_unfiltered_query(base + "product_id=keyword"))
        self.assertFalse(_unfiltered_query(base + "sov_goodsType=1"))
        self.assertFalse(_unfiltered_query(base + "unknown_category=3"))

    def test_virtual_rows_are_materialized_in_both_directions(self):
        class Virtual:
            windows = [["1","2"],["2","3"],["3","4"]]
            position = 1
            def _mounted_rows(self):
                return [(x, "商品"+x, x) for x in self.windows[self.position]]
            def _pattern(self, el, kind):
                delta = -1 if el == self.windows[self.position][0] else 1
                def scroll():
                    self.position = max(0, min(len(self.windows)-1, self.position+delta))
                return type("Scroll", (), {"ScrollIntoView":staticmethod(scroll)})()
        with patch("doudian_workbench.time.sleep"):
            rows = _UI.full_page(Virtual(), 10, {"2":"商品2","3":"商品3"})
        self.assertEqual(set(rows), {"1","2","3","4"})
