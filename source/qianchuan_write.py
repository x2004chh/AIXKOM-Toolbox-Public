"""Official Qianchuan PC writes for one selected product and its eligible accounts.

The caller verifies per-product mall eligibility and plan conflicts immediately
before creation. Creating publishes the plan. The create API does not expose an
initial paused state. Never retry an ambiguous write without reconciling it.
"""
from __future__ import annotations

from collections.abc import Mapping
from datetime import date, datetime, timedelta, timezone
from decimal import Decimal, InvalidOperation
import math
import re


# https://open.oceanengine.com/labels/12/docs/1872485038037385
CREATE_PATH = "/open_api/v1.0/qianchuan/overall_video/create/"
# https://open.oceanengine.com/labels/12/docs/1804364027501580
STATUS_PATH = "/open_api/v1.0/qianchuan/uni_promotion/ad/status/update/"
# https://open.oceanengine.com/labels/12/docs/1841394087572811
ROI_PATH = "/open_api/v1.0/qianchuan/uni_promotion/ad/roi2_goal/update/"
# https://open.oceanengine.com/labels/12/docs/1832813828161028
LOG_PATH = "/open_api/v1.0/qianchuan/tools/log_search/"
NET_ROI = "AD_CONVERT_TYPE_LIVE_PURE_PAY_ROI"
CHINA_TIME = timezone(timedelta(hours=8))


class WriteRejected(ValueError):
    """Local validation failed, or the platform explicitly rejected the write."""


class WriteUncertain(RuntimeError):
    """The write may already have succeeded. Reconcile against the platform."""


def _identifier(value, label):
    if type(value) not in (str, int):
        raise WriteRejected(f"{label}必须是数字 ID。")
    digits = str(value).strip()
    if not digits.isascii() or not digits.isdigit() or len(digits) > 19:
        raise WriteRejected(f"{label}必须是有效的数字 ID。")
    result = int(digits)
    if not 0 < result <= 2**63 - 1:
        raise WriteRejected(f"{label}超出平台 ID 范围。")
    return result


def _number(value, label):
    try:
        dec = Decimal(str(value))
        if not dec.is_finite() or dec <= 0:
            raise ValueError
        numeric = float(dec)
        # Reject any silent rounding in the outbound JSON number.
        if not math.isfinite(numeric) or Decimal(str(numeric)) != dec:
            raise ValueError
        if dec != dec.quantize(Decimal("0.01")):
            raise ValueError
        return numeric
    except (ValueError, InvalidOperation, OverflowError) as exc:
        raise WriteRejected(f"{label}请输入正数，最多保留两位小数。") from exc


def delivery_schedule(settings):
    """Validate the publish schedule against the platform's China date."""
    start = settings.get("start_date")
    end = settings.get("end_date")
    if start in (None, "") and end in (None, ""):
        return {"video_schedule_type": "SCHEDULE_FROM_NOW"}
    try:
        first, last = date.fromisoformat(start), date.fromisoformat(end)
        if first.isoformat() != start or last.isoformat() != end:
            raise ValueError
    except (TypeError, ValueError) as exc:
        raise WriteRejected("请同时填写开始和结束日期，格式为 YYYY-MM-DD。") from exc
    today = datetime.now(CHINA_TIME).date()
    if first < today:
        raise WriteRejected("投放开始日期不能早于北京时间今天。")
    if last < first:
        raise WriteRejected("投放结束日期不能早于开始日期。")
    return {"video_schedule_type": "SCHEDULE_START_END", "start_time": start, "end_time": end}


def _delivery(settings):
    if not isinstance(settings, Mapping):
        raise WriteRejected("请填写计划预算和 ROI。")
    extra = set(settings) - {"roi", "budget", "commission", "aigc", "start_date", "end_date"}
    if extra:
        raise WriteRejected("当前创编暂不支持这些设置：" + "、".join(map(str, extra)))
    for key, label in (("commission", "含达人佣金出价"), ("aigc", "AIGC 动态创意")):
        if type(settings.get(key, False)) is not bool:
            raise WriteRejected(f"{label}须明确选择开启或关闭。")
    return {
        "smart_bid_type": "SMART_BID_CUSTOM",
        "deep_external_action": NET_ROI,
        "roi2_goal": _number(settings.get("roi"), "综合营销 ROI"),
        "budget": _number(settings.get("budget"), "日预算"),
        **delivery_schedule(settings),
        "no_aweme_id": False,
        "enable_aigc_creative": settings.get("aigc", False),
        "overall_cost_items": {
            "alliance_commision_switch": settings.get("commission", False),
            "star_task_material_switch": False,
        },
    }


def _creatives(product_id, account_ids, videos_by_account):
    if not isinstance(account_ids, (list, tuple)) or not account_ids:
        raise WriteRejected("请先选择此商品可投的抖音号。")
    accounts = list(dict.fromkeys(_identifier(item, "抖音号") for item in account_ids))
    if len(accounts) > 30:
        raise WriteRejected("每个商品最多可选 30 个抖音号。")
    if not isinstance(videos_by_account, Mapping):
        raise WriteRejected("请按抖音号提供主页作品 ID，暂无作品可传空列表。")
    materials = {}
    owners = {}
    for account, videos in videos_by_account.items():
        owner = _identifier(account, "素材所属抖音号")
        if owner not in accounts or owner in materials:
            raise WriteRejected("素材须对应本次选择的唯一抖音号。")
        if not isinstance(videos, (list, tuple)):
            raise WriteRejected("主页视频须以作品 ID 列表传入。")
        items = []
        for video in videos:
            item = _identifier(video, "主页作品")
            if item in owners:
                if owners[item] != owner:
                    raise WriteRejected("同一主页作品不能挂到不同抖音号。")
                continue
            owners[item] = owner
            items.append({"aweme_item_id": item})
        materials[owner] = items

    creatives = []
    for account in accounts:
        creative = {"product_id": product_id, "aweme_uid": account}
        if materials.get(account):
            creative["video_material"] = materials[account]
        creatives.append(creative)
    return creatives


def _log_time(value):
    """The documented log time is a Shanghai wall clock. Accept epoch seconds/ms too."""
    try:
        if re.fullmatch(r"[0-9]{10}|[0-9]{13}", str(value)):
            return int(value) / (1000 if len(str(value)) == 13 else 1)
        stamp = datetime.fromisoformat(value)
        if stamp.tzinfo is None:
            stamp = stamp.replace(tzinfo=CHINA_TIME)
        return stamp.timestamp()
    except (TypeError, ValueError, OverflowError) as exc:
        raise RuntimeError("平台操作日志的时间格式无法核实。") from exc


def _last_roi_log(row, plan, start, end, inherited_time=None):
    if not isinstance(row, dict):
        raise RuntimeError("平台操作日志格式不完整。")
    own_id = row.get("object_id")
    if own_id is not None and str(own_id) != str(plan) and row.get("object_type") == "AD":
        raise RuntimeError("平台返回了其他计划的操作日志。")
    raw_time = row.get("create_time") or inherited_time
    title = str(row.get("content_title") or "").strip()
    details = row.get("content_log") or []
    children = row.get("sub_logs") or []
    if not isinstance(details, list) or not isinstance(children, list):
        raise RuntimeError("平台操作日志的操作内容不完整。")
    text = " ".join([title, *(str(part) for part in details)])
    # An unrecognised edit may include ROI; keep its timestamp. Skip only a
    # clearly identified non-bid action with no bid/ROI change in its details.
    named_non_bid = re.fullmatch(
        r"(?:(?:修改|调整|更新|设置)(?:计划)?(?:日预算|预算|名称)|(?:开启|暂停|启用|恢复|关闭)(?:投放)?计划|计划(?:开启|暂停))",
        title,
    )
    stamp = 0.0
    if not named_non_bid or re.search(r"roi|投产|回报率|出价", text, re.IGNORECASE):
        stamp = _log_time(raw_time)
        if stamp > end:
            raise RuntimeError("平台操作日志超出查询结束时间。")
        if stamp < start:
            stamp = 0.0
    for child in children:
        stamp = max(stamp, _last_roi_log(child, plan, start, end, raw_time))
    return stamp


class QianchuanWrite:
    def __init__(self, client):
        self.client = client

    def _post(self, path, body):
        body["advertiser_id"] = _identifier(self.client.advertiser_id, "投放账户")
        try:
            data = self.client.request(path, body, method="POST")
        except Exception as exc:
            code = getattr(exc, "business_code", None)
            # The official code table (1699633774328846) designates 4xxxx as
            # validation errors and 61002/61003 as account restrictions.
            # 50000 is a system timeout, even with a valid JSON envelope.
            if type(code) is int and (str(code).startswith("4") or code in (61002, 61003)):
                raise WriteRejected(str(exc)) from exc
            raise WriteUncertain("未取得平台写入回执，请先刷新计划核对结果。") from exc
        if not isinstance(data, dict):
            raise WriteUncertain("平台返回的写入结果不完整，请先刷新计划核对结果。")
        return data

    def create(self, product_id, account_ids, videos_by_account, settings, name) -> str:
        product = _identifier(product_id, "商品")
        if not isinstance(name, str) or not name.strip():
            raise WriteRejected("计划名称不能为空。")
        # Official PC create is specific to product Chengfang. The documented
        # self-selection flow binds exactly the supplied account creatives.
        body = {
            "name": name.strip(),
            "marketing_goal": "VIDEO_PROM_GOODS",
            "product_ids": [product],
            "delivery_setting": _delivery(settings),
            "multi_product_creative_list": _creatives(product, account_ids, videos_by_account),
        }
        data = self._post(CREATE_PATH, body)
        try:
            return str(_identifier(data.get("ad_id"), "新建计划"))
        except WriteRejected as exc:
            raise WriteUncertain("创建回执缺少有效计划 ID，请先按商品和名称核对。") from exc

    def _row(self, path, body, plan):
        rows = self._post(path, body).get("results")
        if isinstance(rows, list):
            matches = [r for r in rows if isinstance(r, dict) and str(r.get("ad_id")) == str(plan)]
            if len(matches) == 1:
                return matches[0]
        raise WriteUncertain("回执未能唯一匹配所选计划，请刷新计划核对。")

    def pause(self, plan_id):
        plan = _identifier(plan_id, "计划")
        row = self._row(STATUS_PATH, {"ad_ids": [plan], "opt_status": "DISABLE"}, plan)
        if row.get("flag") is True:
            return
        if row.get("flag") is False:
            error = row.get("error")
            reason = error.get("error_message") if isinstance(error, dict) else None
            raise WriteRejected(reason or "平台未接受暂停操作。")
        raise WriteUncertain("平台暂未明确返回暂停结果，请刷新核对。")

    def update_roi(self, plan_id, target):
        plan = _identifier(plan_id, "计划")
        update = {"ad_id": plan, "roi2_goal": _number(target, "综合营销 ROI"),
                  "deep_external_action": NET_ROI}
        row = self._row(ROI_PATH, {"update_roi2_infos": [update]}, plan)
        if row.get("status") == "SUCCESS":
            return
        if row.get("status") == "FAILED":
            raise WriteRejected(row.get("error_message") or "平台未接受本次 ROI 调整。")
        raise WriteUncertain("平台暂未明确返回 ROI 调整结果，请刷新核对。")

    def roi_last_changed(self, plan_id) -> float:
        """Latest possible ROI edit in the last hour, or zero for a verified clear window."""
        plan = _identifier(plan_id, "计划")
        end = datetime.now(CHINA_TIME).replace(microsecond=0)
        start = end - timedelta(hours=1)
        params = {
            "advertiser_id": _identifier(self.client.advertiser_id, "投放账户"),
            "object_type": "AD", "object_id": plan, "page_size": 20,
            "start_time": start.strftime("%Y-%m-%d %H:%M:%S"),
            "end_time": end.strftime("%Y-%m-%d %H:%M:%S"),
        }
        page, seen, latest = 1, set(), 0.0
        expected = None
        while True:
            try:
                data = self.client.request(LOG_PATH, {**params, "page": page}, method="GET")
            except Exception as exc:
                raise RuntimeError("暂时无法取得该计划的操作日志。") from exc
            meta = data.get("page_info") if isinstance(data, dict) else None
            rows = data.get("logs") if isinstance(data, dict) else None
            if not isinstance(meta, dict) or not isinstance(rows, list) or meta.get("page") != page:
                raise RuntimeError("平台操作日志分页不完整。")
            count, pages = meta.get("total_number"), meta.get("total_page")
            if (type(count) is not int or type(pages) is not int or count < 0 or pages < 0
                    or pages != (count + 19) // 20 and not (count == 0 and pages == 1)
                    or expected is not None and expected != count):
                raise RuntimeError("平台操作日志总数或页数不一致。")
            expected = count
            for i, row in enumerate(rows):
                log_id = row.get("log_id") if isinstance(row, dict) else None
                if not log_id and pages > 1:
                    raise RuntimeError("跨页操作日志缺少日志 ID。")
                key = ("id", str(log_id)) if log_id else ("row", i)
                if key in seen:
                    raise RuntimeError("平台操作日志翻页重复。")
                seen.add(key)
                latest = max(latest, _last_roi_log(row, plan, start.timestamp(), end.timestamp()))
            if page >= pages:
                if len(seen) != count:
                    raise RuntimeError("平台操作日志未全部返回。")
                return latest
            if not rows:
                raise RuntimeError("平台操作日志提前结束。")
            page += 1
