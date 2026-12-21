"""Exercise exact Qianchuan request and receipt shapes with no network transport."""
import sys
import unittest
from datetime import datetime, timedelta, timezone
from pathlib import Path
from unittest.mock import Mock, patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "source"))
from qianchuan_write import CHINA_TIME, CREATE_PATH, LOG_PATH, NET_ROI, ROI_PATH, STATUS_PATH
from qianchuan_write import QianchuanWrite, WriteRejected, WriteUncertain


class QianchuanWriteTests(unittest.TestCase):
    def setUp(self):
        self.client = Mock(advertiser_id="8500000000000000001")
        self.writer = QianchuanWrite(self.client)
        self.args = ["125", ["31", "32"], {"31": ["41", "41"], "32": []},
                     {"roi": "3.10", "budget": "200.20", "commission": True, "aigc": False},
                     "商品卡计划"]

    def test_create_maps_accounts_homepage_ids_and_costs(self):
        self.client.request.return_value = {"ad_id": 8500000000000000900}
        self.assertEqual(self.writer.create(*self.args), "8500000000000000900")
        self.client.request.assert_called_once_with(CREATE_PATH, {
            "advertiser_id": 8500000000000000001, "name": "商品卡计划",
            "marketing_goal": "VIDEO_PROM_GOODS", "product_ids": [125],
            "delivery_setting": {
                "smart_bid_type": "SMART_BID_CUSTOM", "deep_external_action": NET_ROI,
                "roi2_goal": 3.1, "budget": 200.2, "video_schedule_type": "SCHEDULE_FROM_NOW",
                "no_aweme_id": False, "enable_aigc_creative": False,
                "overall_cost_items": {"alliance_commision_switch": True,
                                       "star_task_material_switch": False},
            },
            "multi_product_creative_list": [
                {"product_id": 125, "aweme_uid": 31, "video_material": [{"aweme_item_id": 41}]},
                {"product_id": 125, "aweme_uid": 32},
            ]
        }, method="POST")

    def test_zero_videos_basic_bid_and_aigc(self):
        self.args[2:4] = [{}, {"roi": 2, "budget": 100, "aigc": True}]
        self.client.request.return_value = {"ad_id": "123"}
        self.writer.create(*self.args)
        body = self.client.request.call_args.args[1]
        self.assertEqual(len(body["multi_product_creative_list"]), 2)
        self.assertTrue(all("video_material" not in row for row in body["multi_product_creative_list"]))
        self.assertFalse(body["delivery_setting"]["overall_cost_items"]["alliance_commision_switch"])
        self.assertTrue(body["delivery_setting"]["enable_aigc_creative"])

    def test_range_schedules_use_china_dates(self):
        today = datetime.now(timezone(timedelta(hours=8))).date()
        start, end = today.isoformat(), (today + timedelta(days=2)).isoformat()
        self.args[3].update(start_date=start, end_date=end)
        self.client.request.return_value = {"ad_id": 123}
        self.writer.create(*self.args)
        setting = self.client.request.call_args.args[1]["delivery_setting"]
        self.assertEqual(setting["video_schedule_type"], "SCHEDULE_START_END")
        self.assertEqual((setting["start_time"], setting["end_time"]), (start, end))
        self.client.request.reset_mock()
        for first, last in [(start, ""), ("", end), (end, start), (start.replace("-", ""), end),
                            ((today - timedelta(days=1)).isoformat(), end)]:
            with self.subTest(first=first, last=last):
                self.args[3].update(start_date=first, end_date=last)
                with self.assertRaises(WriteRejected):
                    self.writer.create(*self.args)
        self.client.request.assert_not_called()

    def test_preflight_rejections_make_no_call(self):
        for index, value in [
            (0, 1.2), (0, 2**63), (1, []), (1, list(range(1, 32))),
            (2, {"999": ["1"]}), (2, {"31": ["7"], "32": [7]}), (2, {"31": "42"}),
            (3, {"roi": 1, "budget": -9}), (3, {"roi": "NaN", "budget": 5}),
            (3, {"roi": 1.234, "budget": 5}), (3, {"roi": 2, "budget": 5, "aigc": "false"}),
            (3, {"roi": 1, "budget": 100, "auto_expand": True}), (4, ""),
        ]:
            with self.subTest(index=index, value=value):
                args = self.args.copy()
                args[index] = value
                with self.assertRaises(WriteRejected):
                    self.writer.create(*args)
        self.client.request.assert_not_called()

    def test_status_and_roi_match_ids_and_parse_each_item(self):
        self.client.request.return_value = {"results": [{"ad_id": "123", "flag": True}]}
        self.writer.pause("123")
        self.client.request.assert_called_once_with(STATUS_PATH, {"ad_ids": [123],
            "opt_status": "DISABLE", "advertiser_id": 8500000000000000001}, method="POST")
        self.client.request.return_value = {"results": [{"ad_id": 123, "status": "SUCCESS"}]}
        self.writer.update_roi(123, "2.77")
        self.client.request.assert_called_with(ROI_PATH, {"advertiser_id": 8500000000000000001,
            "update_roi2_infos": [{"ad_id": 123, "roi2_goal": 2.77,
                                   "deep_external_action": NET_ROI}]}, method="POST")
        self.client.request.return_value = {"results": [{"ad_id": 123, "status": "FAILED",
                                                        "error_message": "ROI 受限"}]}
        with self.assertRaisesRegex(WriteRejected, "ROI 受限"):
            self.writer.update_roi(123, 4)
        self.client.request.return_value = {"results": [{"ad_id": 123, "flag": False,
                                                   "error": {"error_message": "计划已结束"}}]}
        with self.assertRaisesRegex(WriteRejected, "计划已结束"):
            self.writer.pause(123)

    def test_unknown_receipt_or_timeout_never_retried(self):
        self.client.request.return_value = {"ad_id": 0}
        with self.assertRaises(WriteUncertain):
            self.writer.create(*self.args)
        self.client.request.return_value = {"results": [{"ad_id": 11, "status": "SUCCESS"}]}
        with self.assertRaises(WriteUncertain):
            self.writer.update_roi(123, 2)
        self.client.request.return_value = {"results": [{"ad_id": 123}]}
        with self.assertRaises(WriteUncertain):
            self.writer.pause(123)
        self.client.request.side_effect = TimeoutError()
        with self.assertRaises(WriteUncertain):
            self.writer.create(*self.args)
        timeout = RuntimeError("系统请求超时")
        timeout.business_code = 50000
        self.client.request.side_effect = timeout
        with self.assertRaises(WriteUncertain):
            self.writer.create(*self.args)
        self.assertEqual(self.client.request.call_count, 5)

    def test_explicit_platform_rejection_is_distinct(self):
        rejection = RuntimeError("投放授权已失效")
        rejection.business_code = 40000
        self.client.request.side_effect = rejection
        with self.assertRaisesRegex(WriteRejected, "授权已失效"):
            self.writer.create(*self.args)
        self.client.request.assert_called_once()

    def test_roi_log_window_handles_midnight_sublogs_epoch_units_and_unknown_edits(self):
        now = datetime(2026, 12, 1, 0, 15, 0, tzinfo=CHINA_TIME)
        start = now - timedelta(hours=1)
        rows = [
            {"object_id": 123, "content_title": "调整计划预算", "create_time": now.isoformat(),
             "content_log": ["100 到 200"]},
            {"object_id": 123, "content_title": "调整计划预算", "create_time": start.isoformat(),
             "sub_logs": [{"content_title": "修改营销 ROI", "create_time": int(start.timestamp())}]},
            {"content_title": "编辑计划", "create_time": (int(start.timestamp()) + 12) * 1000},
            {"content_title": "修改ROI", "create_time": "2026-11-30 23:14:59"},
        ]
        self.client.request.return_value = {"logs": rows,
            "page_info": {"page": 1, "total_number": len(rows), "total_page": 1}}
        with patch("qianchuan_write.datetime", wraps=datetime) as clock:
            clock.now.return_value = now
            self.assertEqual(self.writer.roi_last_changed(123), start.timestamp() + 12)
        self.client.request.assert_called_once_with(LOG_PATH, {
            "advertiser_id": 8500000000000000001, "object_type": "AD", "object_id": 123,
            "start_time": "2026-11-30 23:15:00", "end_time": "2026-12-01 00:15:00",
            "page": 1, "page_size": 20}, method="GET")

    def test_roi_log_reads_all_pages_and_includes_exact_boundary(self):
        now = datetime(2026, 11, 30, 12, 5, tzinfo=CHINA_TIME)
        boundary = now - timedelta(hours=1)
        page1 = [{"log_id": str(i), "content_title": "更新日预算", "create_time": now.isoformat()}
                 for i in range(20)]
        page2 = [{"log_id": "21", "content_title": "调整ROI",
                  "create_time": boundary.strftime("%Y-%m-%d %H:%M:%S")}]
        self.client.request.side_effect = [
            {"logs": rows, "page_info": {"page": page, "total_number": 21, "total_page": 2}}
            for page, rows in enumerate((page1, page2), start=1)]
        with patch("qianchuan_write.datetime", wraps=datetime) as clock:
            clock.now.return_value = now
            self.assertEqual(self.writer.roi_last_changed(123), boundary.timestamp())
        self.assertEqual(self.client.request.call_count, 2)

    def test_roi_logs_distinguish_clear_from_incomplete(self):
        self.client.request.return_value = {"logs": [], "page_info": {"page": 1, "total_page": 0,
                                                                      "total_number": 0}}
        self.assertEqual(self.writer.roi_last_changed(123), 0.0)
        for broken in [{"logs": []}, {"logs": [], "page_info": {"page": 1, "total_page": 1,
                                                                "total_number": 1}},
                       {"logs": [{"create_time": "bad"}], "page_info": {
                           "page": 1, "total_page": 1, "total_number": 1}}]:
            self.client.request.return_value = broken
            with self.assertRaises(RuntimeError):
                self.writer.roi_last_changed(123)
        self.client.request.side_effect = PermissionError("无权限")
        with self.assertRaises(RuntimeError):
            self.writer.roi_last_changed(123)


if __name__ == "__main__":
    unittest.main()
