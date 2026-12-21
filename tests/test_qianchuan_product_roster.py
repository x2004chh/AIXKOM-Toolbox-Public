import contextlib
import sys
import tempfile
import threading
import unittest
from pathlib import Path
from unittest.mock import Mock

sys.path.insert(0,str(Path(__file__).resolve().parents[1]/'source'))
from qianchuan_batch_accounts import BatchAccountJobs
from qianchuan_read import QianchuanRead, QianchuanReadError
from qianchuan_service import QianchuanService
from qianchuan_webview2 import SessionError


OWNER='1800000000000001'
A,B='3700000000000000001','3700000000000000002'
X,Y='First_A','Second_B'


def official(pid,internal,handle,*,mall=True,occupied=False,limited=False,authorized=True,disabled=False):
    return {'product_info':{'product_id':int(pid)},'aweme_user_info':{
                'aweme_id':internal,'aweme_name':'两个账号同名','aweme_show_id':handle},
            'has_authorized':authorized,'is_product_uni_prom_disabled':disabled,
            'product_uni_prom_limit_info':{'is_roi2group_created':occupied,'is_roi2delivery_limit':limited},
            'product_uni_prom_info':{'is_allow_mall':mall}}


def page(rows,*,number=1,pages=1):
    return {'bind_aweme_user_infos':rows,'pagination':{'page':number,'total_page':pages}}


def web_page(pid,owner,handles=(X,)):
    return {'product_id':pid,'account_id':owner,'accounts_complete':True,'accounts':[
        {'id':handle,'name':'网页候选人','eligible':True,'mall':True} for handle in handles]}


class ProductRosterTests(unittest.TestCase):
    def setUp(self):
        folder=tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.client=QianchuanRead('synthetic-fixture',OWNER)
        self.client.request=Mock()
        self.service=QianchuanService(Path(folder.name))
        self.service.primary=OWNER
        self.service.clients={OWNER:self.client}
        self.web=Mock(side_effect=web_page)
        self.access=Mock(side_effect=contextlib.nullcontext)

    def roster(self,pid,owner):
        return self.service.dispatch('product_roster',{'product_id':pid,'expected_advertiser_id':owner})

    def run_batch(self,products,*,api=None,handles=()):
        finished=threading.Event()
        jobs=BatchAccountJobs(self.access,lambda *args:finished.set(),self.web,
                              api_reader=api or self.roster)
        jobs.action('start',{'advertiser_id':OWNER,'product_ids':products,'account_ids':list(handles)})
        self.assertTrue(finished.wait(3),'batch did not complete')
        return jobs.action('status',{})['rows']

    def test_complete_per_product_api_has_no_web_dependency(self):
        self.client.request.side_effect=[
            page([official(A,10,X),official(A,20,Y,mall=False),
                  official(A,30,'Occupied',occupied=True),official(A,40,'Limited',limited=True),
                  official(A,50,'Unauthorised',authorized=False),official(A,60,'Disabled',disabled=True)]),
            page([official(B,10,X,occupied=True),official(B,20,Y)])]
        a,b=self.run_batch([A,B])
        self.assertEqual([a['source'],b['source']],['api','api'])
        self.assertTrue(all(r['accounts_complete'] and r['requires_mall'] for r in [a,b]))
        x,y,*blocked=a['accounts']
        self.assertEqual((x['id'],x['api_id'],x['eligible'],x['mall']),(X,'10',True,True))
        self.assertEqual((y['id'],y['api_id'],y['eligible'],y['mall']),(Y,'20',True,False))
        self.assertTrue(all(p['eligible'] is False for p in blocked))
        self.assertEqual([p['eligible'] for p in b['accounts']],[False,True])
        for call,pid in zip(self.client.request.call_args_list,[A,B],strict=True):
            path,args=call.args
            self.assertEqual(path,'overall_aweme/list')
            self.assertEqual(args['advertiser_id'],int(OWNER))
            self.assertEqual(args['filter'],{'product_id':int(pid),'filter_can_apply':False})
        self.web.assert_not_called()
        self.access.assert_not_called()

    def test_missing_fields_duplicate_public_handle_and_product_mismatch_stay_unverified(self):
        unknown=official(A,10,X)
        del unknown['product_uni_prom_limit_info']['is_roi2delivery_limit']
        no_mall=official(A,20,Y)
        del no_mall['product_uni_prom_info']
        self.client.request.side_effect=[
            page([unknown,no_mall,official(A,30,'clipped...'),official(A,40,None)]),
            page([official(A,10,X),official(A,11,X.lower())]),
            page([official(B,10,X)]),page([no_mall])]
        result=self.roster(A,OWNER)
        self.assertFalse(result['accounts_complete'])
        self.assertEqual([p['id'] for p in result['accounts']],[X,Y])
        self.assertIsNone(result['accounts'][0]['eligible'])
        self.assertIsNone(result['accounts'][1]['mall'])
        duplicate=self.roster(A,OWNER)
        self.assertFalse(duplicate['accounts_complete'])
        self.assertIsNone(duplicate['accounts'][0]['api_id'])
        self.assertIsNone(duplicate['accounts'][0]['eligible'])
        mismatch=self.roster(A,OWNER)
        self.assertFalse(mismatch['accounts_complete'])
        self.assertEqual(mismatch['accounts'],[])
        self.assertFalse(self.roster(A,OWNER)['accounts_complete'])
        for other in ['', '1800000000000002']:
            with self.assertRaises(ValueError):self.roster(A,other)
        self.assertEqual(self.client.request.call_count,4)

    def test_partial_api_gets_independent_web_verification(self):
        unknown=official(A,10,X)
        del unknown['product_uni_prom_limit_info']['is_roi2group_created']
        self.client.request.return_value=page([unknown])
        row,=self.run_batch([A])
        self.assertEqual(row['source'],'web+api')
        self.assertTrue(row['accounts_complete'])
        self.assertTrue(row['accounts'][0]['eligible'])
        self.assertEqual(set(row['source_notes']),{'api','web'})
        self.web.assert_called_once_with(A,OWNER)
        self.access.assert_called_once_with()

    def test_api_only_confirms_selected_pair_while_an_unselected_accounts_restriction_is_unknown(self):
        other=official(A,30,'extra_account')
        del other['product_uni_prom_limit_info']['is_roi2delivery_limit']
        self.client.request.return_value=page([official(A,10,X),official(A,20,Y,mall=False),other])
        row,=self.run_batch([A],handles=[X,Y])
        self.assertEqual((row['source'],row['roster_complete'],row['selection_ready']),('api',True,True))
        self.assertIsNone(row['accounts'][-1]['eligible'])
        self.assertIn('投放限制',row['accounts'][-1]['reason'])
        self.web.assert_not_called()

    def test_api_missing_page_or_selected_mall_block_without_sibling_qualifications(self):
        self.client.request.side_effect=[page([official(A,10,X)],pages=2),QianchuanReadError('分页中断'),
                                         page([official(B,10,X,mall=False),official(B,20,Y)])]
        self.web.side_effect=SessionError('无网页数据',code='author_picker_unverified',kind='qianchuan')
        a,b=self.run_batch([A,B],handles=[X])
        self.assertFalse(a['selection_ready'])
        self.assertFalse(a['roster_complete'])
        self.assertFalse(b['selection_ready'])
        self.assertIn('不可投商城',b['selection_reason'])
        self.web.assert_called_once_with(A,OWNER)

    def test_rate_limit_stops_the_endpoint_for_the_batch_without_web_fallback(self):
        self.client.request.side_effect=[page([official(A,10,X,occupied=True)],pages=2),
                                         QianchuanReadError('接口限流 40100',40100)]
        a,b=self.run_batch([A,B])
        self.assertFalse(a['accounts_complete'])
        self.assertEqual(a['api_issue'],'rate_limited')
        self.assertIn('40100',a['message'])
        self.assertFalse(b['accounts_complete'])
        self.assertTrue(b['undispatched'])
        self.assertIn('尚未向该接口发出请求',b['message'])
        self.assertEqual(self.client.request.call_count,2)
        self.web.assert_not_called()
        self.access.assert_not_called()

    def test_conflict_between_web_and_partial_response_is_not_selectable(self):
        self.client.request.side_effect=[page([official(A,10,X,occupied=True)],pages=2),
                                        QianchuanReadError('分页未读全')]
        row,=self.run_batch([A])
        self.assertIsNone(row['accounts'][0]['eligible'])
        self.assertIn('不一致',row['source_notes']['web'])

    def test_web_picker_code_survives_fallback_and_access_error(self):
        self.client.request.side_effect=[page([official(A,10,X)],pages=2),
                                         QianchuanReadError('官方分页不完整')]
        error=SessionError('该商品未命中',code='product_no_match',kind='qianchuan')
        error.product_id,error.account_id=A,OWNER
        self.web.side_effect=error
        a,=self.run_batch([A])
        self.assertEqual((a['status'],a['product_outcome'],a['account_id']),('skipped','product_no_match',OWNER))
        self.assertEqual(a['diagnostic']['code'],'product_no_match')
        self.assertEqual(a['diagnostic']['product_id'],A)
        self.assertEqual(a['accounts'],[])
        self.assertIn('分页不完整',a['source_notes']['api'])
        self.assertIn('该商品未命中',a['source_notes']['web'])
        self.web.reset_mock()
        self.access.side_effect=SessionError('候选面板未就绪',code='author_picker_unverified',kind='qianchuan')
        b,=self.run_batch([B],api=lambda *_:None)
        self.assertEqual((b['source'],b['status'],b['diagnostic']['code']),('web','failed','author_picker_unverified'))
        self.web.assert_not_called()

    def test_preview_and_legacy_account_list_require_known_product_restrictions(self):
        unknown=official(A,10,X)
        del unknown['product_uni_prom_limit_info']['is_roi2delivery_limit']
        self.client.request.return_value=page([unknown])
        self.assertEqual(self.service.dispatch('accounts',{'product_ids':[A]})['items'],[])
        row,videos=self.service._build_row({'id':A,'name':'测试商品','reason':'缺计划','status':'missing'},
                                           ['10'],{'include_videos':False,'pause_when_empty':False})
        self.assertEqual(row['action'],'skip')
        self.assertEqual(videos,{})
