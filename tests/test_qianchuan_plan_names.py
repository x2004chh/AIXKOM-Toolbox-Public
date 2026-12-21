from datetime import date, datetime, timezone
from pathlib import Path
import sys
import unittest
from unittest.mock import patch
sys.path.insert(0,str(Path(__file__).resolve().parents[1]/'source'))
from qianchuan_plan_names import build_plan_names, shanghai_naming_date


IDS=[str(3700000000000000000+i) for i in range(8)]


class PlanNameTests(unittest.TestCase):
    def test_duplicate_style_numbered_in_catalog_order_unique_never_numbered(self):
        items=[{'id':IDS[3],'product_code':'001A'}, {'id':IDS[1],'style_code':'A-1'},
               {'id':IDS[3],'style_code':'001A'}, {'id':IDS[2],'product_code':'001A'}]
        names=build_plan_names(items,'2026-11-30')
        self.assertEqual([r['product_id'] for r in names],[IDS[3],IDS[1],IDS[2]])
        self.assertEqual([r['plan_name'] for r in names],['001A 26.11.30 1号','A-1 26.11.30','001A 26.11.30 2号'])
        self.assertEqual(build_plan_names(items,date(2026,11,30)),names)
        self.assertEqual(build_plan_names(items[:1]*3,'2026-11-30')[0]['plan_name'],'001A 26.11.30')

    def test_does_not_guess_from_title_id_numeric_input_or_conflicting_rows(self):
        items=[{'id':IDS[0],'name':'28242 毛衣'},{'id':IDS[1],'product_code':123},
               {'id':IDS[2],'product_code':'01'},{'id':IDS[2],'product_code':'02'},
               {'id':IDS[3],'product_code':'A…'},{'id':IDS[4],'product_code':'--'},
               {'id':IDS[5],'name':'未知'},{'id':IDS[5],'product_code':'000'},IDS[6]]
        out=build_plan_names(items,'2026-12-01')
        self.assertEqual([r['status'] for r in out],['missing_code']*5+['ready','missing_code'])
        self.assertEqual(out[5]['plan_name'],'000 26.12.01')
        self.assertTrue(all(not r['plan_name'] for r in out if r['status']=='missing_code'))

    def test_today_uses_shanghai_date_and_original_batch_can_reuse_frozen_date(self):
        class Clock(datetime):
            @classmethod
            def now(cls,tz=None):
                actual=datetime(2026,11,29,16,5,tzinfo=timezone.utc)
                return actual.astimezone(tz) if tz else actual.replace(tzinfo=None)
        with patch('qianchuan_plan_names.datetime',Clock):
            self.assertEqual(shanghai_naming_date(),'2026-11-30')
            items=[{'id':IDS[0],'product_code':'女款 018'}]
            self.assertEqual(build_plan_names(items)[0]['plan_name'],'女款 018 26.11.30')
            self.assertEqual(build_plan_names(items,'2026-11-29')[0]['plan_name'],'女款 018 26.11.29')

    def test_invalid_dates_and_product_identifiers_are_not_named(self):
        for when in ('2026-02-30','26.11.30','20261130'):
            with self.assertRaises(ValueError):build_plan_names([IDS[0]],when)
        for p in (float(IDS[0]),'3.7e18','名称'):
            with self.assertRaises(ValueError):build_plan_names([p],date(2026,11,30))

    def test_official_utf16_limit_includes_calendar_and_sequence_with_no_truncation(self):
        exact='货'+'👕'*20
        items=[{'id':IDS[0],'product_code':exact},{'id':IDS[1],'product_code':exact+'A'},
               {'id':IDS[2],'product_code':'X'*39},{'id':IDS[3],'product_code':'X'*39},
               {'id':IDS[4],'product_code':'好'}]
        rows=build_plan_names(items,'2026-11-30')
        self.assertEqual([r['status'] for r in rows],['ready','invalid_name','invalid_name','invalid_name','ready'])
        self.assertEqual(len(rows[0]['plan_name'].encode('utf-16-le'))//2,50)
        self.assertEqual(rows[1]['product_code'],exact+'A')
        self.assertFalse(rows[1]['plan_name'])

    def test_one_selected_link_keeps_catalog_ordinal_even_when_catalog_is_reordered(self):
        ids=['999999','1000000','1000001']
        catalog=[{'id':i,'product_code':'0012'} for i in (ids[2],ids[0],ids[1],ids[0])]
        for ordering in (catalog,catalog[::-1]):
            rows=build_plan_names([ids[1]],'2026-11-30',ordering)
            self.assertEqual(len(rows),1)
            self.assertEqual((rows[0]['product_id'],rows[0]['plan_name']),(ids[1],'0012 26.11.30 2号'))
            both=build_plan_names([ids[2],ids[0]],'2026-11-30',ordering)
            self.assertEqual([r['plan_name'] for r in both],['0012 26.11.30 3号','0012 26.11.30 1号'])

    def test_explicit_batch_code_moves_link_between_catalog_groups(self):
        catalog=[{'id':IDS[0],'product_code':'09'},{'id':IDS[1],'product_code':'09'},
                 {'id':IDS[2],'product_code':'新码'}]
        batch=[{'id':IDS[1],'product_code':'新码'},IDS[0],IDS[2]]
        rows=build_plan_names(batch,'2026-12-01',catalog)
        self.assertEqual([r['plan_name'] for r in rows],['新码 26.12.01 1号','09 26.12.01','新码 26.12.01 2号'])
        cleared=build_plan_names([{'id':IDS[0],'product_code':''}],'2026-12-01',catalog)
        self.assertEqual(cleared[0]['status'],'missing_code')
        self.assertEqual(catalog[1]['product_code'],'09')

    def test_fresh_link_and_existing_catalog_members_deduplicate_before_numbering(self):
        catalog=[{'id':IDS[1],'product_code':'010'},{'id':IDS[1],'product_code':'010'}]
        fresh={'id':IDS[3],'product_code':'010'}
        rows=build_plan_names([fresh,fresh],'2026-11-30',catalog)
        self.assertEqual([r['plan_name'] for r in rows],['010 26.11.30 2号'])
        self.assertEqual(build_plan_names([fresh],'2026-11-30',[])[0]['plan_name'],'010 26.11.30')

    def test_custom_template_reorders_fields_and_suffix_keeps_full_catalog_number(self):
        catalog=[{'id':IDS[0],'product_code':'08'},{'id':IDS[2],'product_code':'08'}]
        row=build_plan_names([IDS[2]],'2026-11-30',catalog,'直播·{日期}/{商品ID}/{货号}·冬装')[0]
        self.assertEqual(row['plan_name'],'直播·26.11.30/'+IDS[2]+'/08·冬装 2号')
        self.assertEqual(build_plan_names(catalog[:1],'2026-11-30',None,'【{货号}】')[0]['plan_name'],'【08】')
        raw={'id':IDS[0],'product_code':'字面{日期}'}
        self.assertEqual(build_plan_names([raw],'2026-11-30',template='{货号}')[0]['plan_name'],'字面{日期}')

    def test_fallback_is_separate_from_style_codes_and_conflicts_stay_unresolved(self):
        codes=[{'id':IDS[0]},{'id':IDS[1],'product_code':'001A'},{'id':IDS[2],'product_code_issue':'货号冲突'}]
        rows=build_plan_names(codes,'2026-11-30',missing_code='product_id')
        self.assertEqual([r['plan_name'] for r in rows],[f'商品{IDS[0]} 26.11.30','001A 26.11.30',''])
        self.assertEqual([r['product_code'] for r in rows],['','001A',''])
        self.assertEqual(build_plan_names(codes,'2026-11-30',missing_code='skip')[0]['status'],'missing_code')

    def test_template_errors_and_final_length_are_reported_without_truncating(self):
        item={'id':IDS[0],'product_code':'08'}
        for template in ('','前缀','{日期}-{商品ID}','{货号}-{未知}','{货号}{','{{货号}}','{货号}}',
                         '{货号}\n','{货号}\t{日期}','{货号}\u0085',4):
            with self.subTest(template=template),self.assertRaises(ValueError):
                build_plan_names([item],'2026-11-30',template=template)
        pattern='衣'*48+'{货号}'
        result=build_plan_names([item,{'id':IDS[1],'product_code':'018'}],'2026-11-30',template=pattern)
        self.assertEqual(result[0]['status'],'ready')
        self.assertEqual((result[1]['status'],result[1]['plan_name']),('invalid_name',''))


if __name__=='__main__':
    unittest.main()
