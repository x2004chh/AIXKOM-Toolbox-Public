import copy
import json
import sqlite3
import sys
import unittest
from pathlib import Path

sys.path.insert(0,str(Path(__file__).resolve().parents[1]/'source'))
from qianchuan_batch_guidance import row_guidance
from qianchuan_errors import diagnostic, public_reason
from qianchuan_webview2 import SessionError


ITEM='batch-row-1'
PLAN='2000000000001301'


def failed(message='',status='product_failed',code=''):
    row={'item_id':ITEM,'product_id':'2000000000000004012','status':status,'message':message}
    if code:
        row['recorded_diagnostic']=diagnostic(SessionError(message,code=code,kind='qianchuan'),'draft')
    return row


def setUpModule():
    import qianchuan_account_lookup as lookup
    import qianchuan_account_registry as registry
    from unittest.mock import patch
    fixtures = (
        dict(id='samplealpha1', name='示例账号甲', official_name='示例账号甲', verified_name=True),
        dict(id='demo002', name='示例账号乙', official_name='示例账号乙', verified_name=True),
    )
    for module in (lookup, registry):
        account_patch = patch.object(module, 'ACCOUNTS', fixtures)
        account_patch.start()
        unittest.addModuleCleanup(account_patch.stop)


class RowGuidanceTests(unittest.TestCase):
    def test_old_pending_retry_message_does_not_claim_an_idle_batch_is_running(self):
        row=failed('当前页未读全，将自动重试。专用选号面板无法翻到下一页。','needs_draft')
        result=row_guidance(row,state={'activity':None})
        self.assertEqual(result['category'],'read_unverified')
        self.assertIn('无法翻到下一页',result['cause'])
        self.assertIn('当前没有运行中的自动重试',result['effect'])
        self.assertEqual((result['retry_kind'],result['evidence_level']),('manual_retry','recorded'))
        other=row_guidance(row,state={'activity':{'phase':'retry_wait','item_id':'other'}})
        self.assertNotEqual(other['retry_kind'],'auto_limited')

    def test_current_scoped_retry_and_exhaustion_describe_different_actions(self):
        row=failed('本款抖音号分页尚未回显新记录。','needs_draft','author_picker_unverified')
        state={'activity':{'phase':'retry_wait','retry_item_ids':[ITEM]}}
        active=row_guidance(row,state=state)
        self.assertEqual(active['retry_kind'],'auto_limited')
        self.assertIn('当前运行',active['effect'])
        row.update(status='product_failed',message='自动重试已达 3 轮，本款已跳过。本款抖音号分页尚未回显新记录。')
        final=row_guidance(row,state=state)
        self.assertIn('已完成 3 轮',final['effect'])
        self.assertEqual(final['retry_kind'],'manual_retry')
        self.assertIn('仅重试失败商品',final['solution'])

    def test_shared_read_failure_explains_whole_batch_stop(self):
        row=failed('连续 5 款未能读取共用的千川页面，本批暂停。官方页面加载超时。','needs_draft','browser_timeout')
        result=row_guidance(row,state={'activity':None,'last_stop_item_id':ITEM})
        self.assertIn('整批已暂停',result['effect'])
        self.assertNotEqual(result['retry_kind'],'auto_limited')

    def test_old_managed_authorization_hint_never_claims_the_author_has_no_permission(self):
        row=failed('demo002 · 官方显示「投放即生效 / 已开启托管授权」，当前尚未显示已生效授权。')
        result=row_guidance(row)
        self.assertEqual((result['category'],result['evidence_level']),('author_unverified','recorded'))
        self.assertIn('不能证明未授权',result['cause'])
        self.assertIn('不自动申请新授权',result['retry_policy'])
        denied=row_guidance(failed('该商品没有选中账号的投放授权。'))
        self.assertEqual((denied['category'],denied['retry_kind']),('author_unavailable','manual_after_fix'))

    def test_explicit_product_denial_retains_the_real_reason(self):
        for row in (failed('千川：商品已下架，暂不支持投放。'),
                    {**failed('商品已下架，暂不支持投放。',code='product_unavailable'),'status':'skipped','product_outcome':'product_unavailable'}):
            with self.subTest(row=row):
                result=row_guidance(row)
                self.assertEqual(result['category'],'product_unavailable')
                self.assertIn('已下架',result['cause'])
                self.assertIn('恢复商品',result['solution'])
                self.assertEqual(result['retry_kind'],'manual_after_fix')
        unknown=row_guidance(failed('无法确认商品是否已下架。'))
        self.assertNotEqual(unknown['category'],'product_unavailable')

    def test_no_match_does_not_invent_a_sold_out_or_offline_reason(self):
        result=row_guidance(failed('取消筛选后仍未找到完整商品 ID。',code='product_no_match'))
        self.assertEqual(result['category'],'product_no_match')
        self.assertIn('所属店铺',result['solution'])
        self.assertNotIn('已下架',result['cause'])

    def test_aigc_lock_requires_fixing_the_requested_setting(self):
        result=row_guidance(failed('千川已将本款所选抖音号的「AIGC 动态创意」锁定为关闭，本次要求开启。'))
        self.assertEqual((result['category'],result['retry_kind']),('setting_unsupported','manual_after_fix'))
        self.assertIn('锁定为关闭',result['cause'])
        self.assertIn('设置改为官方允许值',result['solution'])

    def test_explicit_material_mismatch_is_distinct_from_an_old_ambiguous_read(self):
        mismatch=row_guidance(failed('选择器中已有本次范围之外的作品。'))
        self.assertEqual((mismatch['category'],mismatch['retry_kind']),('material_mismatch','manual_after_fix'))
        unknown=row_guidance(failed('抖音号 demo002 的主页素材未核实，本款尚未提交。主页素材来源、筛选、分页或空态未核实。'))
        self.assertEqual((unknown['category'],unknown['evidence_level']),('material_unverified','unknown'))
        self.assertIn('没有记录具体是哪一项',unknown['cause'])
        self.assertNotIn('网络',unknown['cause'])

    def test_typed_material_loading_and_scope_loss_have_opposite_retry_policies(self):
        for code,kind in (('material_read_unverified','auto_limited'),('material_scope_unverified','manual_continue')):
            with self.subTest(code=code):
                row=failed('当前视频库尚未核实。','needs_draft',code)
                result=row_guidance(row,state={'activity':{'phase':'retry_wait','retry_item_ids':[ITEM]}})
                self.assertEqual(result['retry_kind'],kind)
        source=diagnostic(SessionError('归属变化。',code='material_scope_unverified'),'draft')
        self.assertFalse(source['retryable'])
        self.assertEqual(source['next_action'],'check_workbench')

    def test_login_owner_and_permission_errors_do_not_promise_automatic_continuation(self):
        for code in ('login_required','account_mismatch','permission_required','browser_closed','draft_identity_mismatch','picker_service_error'):
            with self.subTest(code=code):
                row=failed('',status='needs_draft',code=code)
                result=row_guidance(row,state={'activity':{'phase':'retry_wait','retry_item_ids':[ITEM]}})
                self.assertEqual((result['category'],result['retry_kind']),('session','manual_continue'))
                self.assertIn('未自动继续',result['effect'])
        legacy=row_guidance(failed('官方登录已过期。','needs_draft'))
        self.assertEqual(legacy['category'],'session')

    def test_submission_evidence_always_wins_over_a_retryable_or_failed_stage(self):
        for evidence in ({'has_submission_evidence':True},{'plan_id':PLAN},{'submitted':0},{'has_receipt':1}):
            with self.subTest(evidence=evidence):
                row={**failed('当前页未读全，将自动重试。',code='browser_timeout'),**evidence}
                result=row_guidance(row,state={'activity':{'phase':'retry_wait','retry_item_ids':[ITEM]}})
                self.assertEqual((result['category'],result['retry_kind']),('receipt_pending','receipt_only'))
                self.assertIn('不重新提交',result['retry_policy'])
        row=failed('发布后唯一计划 ID 未匹配。','submitted')
        self.assertIn('未能唯一匹配',row_guidance(row)['cause'])

    def test_unknown_write_diagnostic_does_not_become_create_retry(self):
        row=failed('登录已过期。','needs_draft')
        info=diagnostic(SessionError('登录已过期。',code='login_required'),'publish',write_state='unknown')
        result=row_guidance(row,info)
        self.assertEqual(result['retry_kind'],'receipt_only')
        self.assertIn('完成登录',result['solution'])
        self.assertIn('然后核对本款回执',result['solution'])

    def test_same_product_sibling_receipt_hold_does_not_claim_this_row_was_submitted(self):
        result=row_guidance({**failed(status='ready'),'blocked_by_receipt':True})
        self.assertEqual((result['category'],result['retry_kind']),('held_by_receipt','receipt_only'))
        self.assertIn('另一个任务',result['cause'])
        self.assertNotIn('本款已有提交记录',result['cause'])

    def test_pause_pending_never_recommends_toggling_pause_again(self):
        result=row_guidance({**failed('暂停状态尚未核实。','published_pause_pending'),'plan_id':PLAN})
        self.assertEqual(result['category'],'pause_pending')
        self.assertIn('不重复切换暂停开关',result['effect'])
        self.assertEqual(result['retry_kind'],'receipt_only')

    def test_conflict_choice_requires_both_matching_run_and_item_evidence(self):
        row=failed('已取消千川的互斥确认，本款尚未发布。','delivery_conflict')
        row['last_attempt']={'run_id':'r1','accept_delivery_conflicts':True}
        run={'run_id':'r1','item_ids':[ITEM],'accept_delivery_conflicts':True}
        accepted=row_guidance(row,state={'last_run':run})
        self.assertIn('本次已记录允许',accepted['cause'])
        for changed in ({'run_id':'r2'},{'item_ids':['other']},{'accept_delivery_conflicts':'true'},
                        {'accept_delivery_conflicts':False}):
            with self.subTest(changed=changed):
                result=row_guidance(row,state={'last_run':{**run,**changed}})
                self.assertIn('未保存当时的开关记录',result['cause'])
                self.assertNotIn('未勾选',result['cause'])
        row['attempt_run']=run
        old_attempt=row_guidance(row,state={'last_run':{**run,'run_id':'newer'}})
        self.assertIn('本次已记录允许',old_attempt['cause'])

    def test_conflict_checkbox_and_api_permissions_do_not_convert_pending_receipt_to_success(self):
        row=failed('官方回执尚未核实。','submitted')
        row['last_attempt']={'run_id':'r1','accept_delivery_conflicts':True}
        state={'last_run':{'run_id':'r1','item_ids':[ITEM],'accept_delivery_conflicts':True},
               'api_authorized':True,'api_connected':False}
        result=row_guidance(row,state=state)
        self.assertEqual((result['category'],result['retry_kind']),('receipt_pending','receipt_only'))
        self.assertNotIn('已成功',result['cause'])
        self.assertNotIn('API',result['solution'])

    def test_observed_submission_events_explain_receipt_without_inventing_conflict_failure(self):
        row=failed('旧泛化原因。','submitted')
        row['last_attempt']={'run_id':'r1','submission_events':[{'code':'primary_dispatched','at':1},
                                                           {'code':'conflict_confirmed','at':2}]}
        row['attempt_run']={'run_id':'r1','item_ids':[ITEM]}
        confirmed=row_guidance(row)
        self.assertIn('已确认投放互斥',confirmed['cause'])
        self.assertEqual(confirmed['retry_kind'],'receipt_only')
        for event,phrase in (('confirmation_unverified','确认页面未能核实'),('receipt_timeout','等待官方回执超时'),
                             ('receipt_multiple','多个可能的计划 ID'),('receipt_navigation','页面发生跳转'),
                             ('receipt_verified','仍需完成最终核实')):
            with self.subTest(event=event):
                row['last_attempt']['submission_events']=row['last_attempt']['submission_events'][:2]+[{'code':event,'at':3}]
                result=row_guidance(row)
                self.assertIn(phrase,result['cause'])
                self.assertNotIn('互斥确认失败',result['cause'])
                self.assertEqual((result['category'],result['retry_kind']),('receipt_pending','receipt_only'))
        row['attempt_run']['run_id']='other'
        self.assertNotIn('已确认投放互斥',row_guidance(row)['cause'])

    def test_a_prior_dispatchs_conflict_event_does_not_explain_the_later_dispatch(self):
        row=failed('','submitted')
        row['last_attempt']={'run_id':'r1','submission_events':[{'code':code,'at':i} for i,code in enumerate(
            ('primary_dispatched','conflict_confirmed','primary_dispatched','confirmation_unverified'))]}
        row['attempt_run']={'run_id':'r1','item_ids':[ITEM]}
        result=row_guidance(row)
        self.assertIn('确认页面未能核实',result['cause'])
        self.assertNotIn('已确认投放互斥',result['cause'])

    def test_user_paused_batch_and_paused_official_plan_are_different(self):
        manual=row_guidance(failed(status='ready'),state={'user_paused':True})
        self.assertEqual((manual['category'],manual['retry_kind']),('user_paused','manual_continue'))
        official=row_guidance({**failed(status='paused'),'plan_id':PLAN},state={'user_paused':True})
        self.assertEqual((official['category'],official['retry_kind']),('paused','none'))
        self.assertIn('已核实暂停',official['cause'])
        archived=row_guidance(failed(status='ready'),state={'archived':True,'paused':True,'stop_reason':'merchant_pause'})
        self.assertEqual(archived['category'],'user_paused')
        requested=row_guidance(failed(status='ready'),state={'archived':True,'pause_requested':True,'stop_reason':'merchant_pause'})
        self.assertEqual(requested['category'],'user_pausing')
        self.assertIn('正在收尾',requested['effect'])
        reading=failed('当前页未读全，将自动重试。分页没有刷新。','needs_draft','author_picker_unverified')
        held=row_guidance(reading,state={'activity':{'phase':'retry_wait','retry_item_ids':[ITEM]},
                                       'archived':True,'pause_requested':True,'stop_reason':'merchant_pause'})
        self.assertEqual(held['retry_kind'],'manual_continue')
        self.assertIn('正在收尾',held['effect'])

    def test_success_requires_a_saved_plan_id_and_is_not_overridden_by_old_errors(self):
        row={**failed('旧网络错误。','published',code='browser_timeout'),'plan_id':PLAN}
        self.assertEqual(row_guidance(row)['category'],'published')
        row.pop('plan_id')
        self.assertEqual(row_guidance(row)['retry_kind'],'receipt_only')

    def test_exclusions_coverage_and_ready_rows_have_actionable_nonfailure_explanations(self):
        cases=[({'merchant_excluded':True},'excluded'),
               ({'status':'skipped','message':'所选抖音号都已在已有计划中。'},'already_covered'),
               ({'status':'ready'},'ready')]
        for row,category in cases:
            with self.subTest(category=category):
                result=row_guidance(row)
                self.assertEqual(result['category'],category)
                self.assertTrue(all(result[k] for k in ('cause','effect','solution','retry_policy')))

    def test_unknown_history_never_invents_a_network_or_login_cause(self):
        result=row_guidance(failed('未能完成本款草稿。'))
        self.assertEqual((result['category'],result['evidence_level']),('unknown','unknown'))
        self.assertIn('不足以确定',result['cause'])
        self.assertNotIn('网络',result['cause'])
        self.assertNotIn('登录',result['cause'])

    def test_inputs_are_not_mutated_and_sqlite_rows_are_accepted(self):
        row=failed('官方页面仍在加载。','needs_draft','page_loading')
        state={'activity':None,'last_run':{'run_id':'r1','item_ids':[ITEM]}}
        before=copy.deepcopy((row,state))
        row_guidance(row,state=state)
        self.assertEqual((row,state),before)
        with sqlite3.connect(':memory:') as db:
            db.row_factory=sqlite3.Row
            saved=db.execute("SELECT 'product_failed' AS stage, '未能完成本款草稿。' AS message").fetchone()
            self.assertEqual(row_guidance(saved)['category'],'unknown')


class SensitiveDiagnosticTests(unittest.TestCase):
    def test_redaction_retains_the_actual_reason_without_returning_credentials_or_paths(self):
        messages=[
            '商品已下架，无法投放。 access_token=topsecret1 refresh_token="top secret2"',
            '素材数量不符。 {"appSecret":"topsecret3","密码":"topsecret4"}',
            '官方登录已过期。 Authorization: Bearer topsecret5',
            '官方页面加载失败。 https://example.invalid/callback?auth_code=topsecret6',
            '素材来源不符。 "C:\\Users\\private user\\topsecret7.txt"',
            '官方会话失效。 Cookie: sid=topsecret8; device=topsecret9',
            '商品不可投放。 &quot;client_secret&quot;=&quot;topsecret10&quot;',
            '草稿校验失败。 验证码：12345678',
            '官方登录失效。 {"Cookie":"session=topsecret11"}',
            '素材列表读取失败。 App Secret：topsecret12',
            '草稿校验失败。 {"password":"topsecret13\\"topsecret14"}',
            '本地记录读取失败。 \\\\private-server\\topsecret15',
        ]
        for message in messages:
            with self.subTest(message=message):
                result=row_guidance(failed(message))
                encoded=json.dumps(result,ensure_ascii=False)
                self.assertNotIn('topsecret',encoded)
                self.assertNotIn('top secret',encoded)
                self.assertNotIn('12345678',encoded)
                self.assertNotIn('example.invalid',encoded)
                self.assertNotIn('private user',encoded)
                self.assertIn(message.split('。')[0],public_reason(message))

    def test_a_pure_secret_or_traceback_is_not_presented_as_a_meaningful_cause(self):
        for raw in ('access_token=topsecret','https://example.invalid/?secret=topsecret',
                    'Traceback (most recent call last): C:\\private\\topsecret.txt'):
            with self.subTest(raw=raw):
                self.assertEqual(public_reason(raw),'当前步骤未取得可核实的结果。')
                result=row_guidance(failed(raw))
                self.assertEqual(result['evidence_level'],'unknown')
                self.assertNotIn('topsecret',json.dumps(result))

    def test_diagnostic_keeps_backward_fields_and_adds_original_code_evidence(self):
        error=SessionError('视频库仍在加载。 access_token=topsecret',code='material_read_unverified',kind='qianchuan')
        result=diagnostic(error,'draft')
        required={'code','kind','stage','product_id','plan_id','reason','recovery','retryable','next_action','write_state'}
        self.assertTrue(required<=result.keys())
        self.assertEqual((result['reported_code'],result['evidence_level']),('material_read_unverified','structured'))
        self.assertIn('视频库仍在加载',result['reason'])
        self.assertNotIn('topsecret',json.dumps(result))
        self.assertEqual(diagnostic('未能完成本款草稿。','draft')['evidence_level'],'recorded')


if __name__=='__main__':
    unittest.main()
