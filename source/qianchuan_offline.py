"""Compare exported plan relations locally without asserting live coverage."""
import csv
import json
import re
from collections import defaultdict
from pathlib import Path

from qianchuan_product_file import ID_HEADERS, _header, _identifier, iter_sheets


COLUMNS = {
    'product': ID_HEADERS | {'推广商品id', '投放商品id', '商品id列表', '商品ids', 'productids'},
    'plan': {'计划id', '广告计划id', '投放计划id', '推广计划id', '营销计划id', '投放id', 'adid', 'planid'},
    'status': {'计划状态', '投放状态', '推广状态', '操作状态', '状态', 'optstatus', 'adstatus', 'status'},
    'type': {'营销目标', '推广目标', '投放目标', '投放场景', '计划类型', '投放方式', 'marketinggoal', 'adlabscene'},
    'mall': {'可投商城', '是否可投商城', '商城投放', '商城资格', 'isallowmall'},
    'account': {'广告账户id', '投放账户id', '千川账户id', '广告主id', 'advertiserid'},
    'plan_name': {'计划名称', '推广计划名称', '投放计划名称'},
}
DELETED = {'已删除', '删除', 'delete', 'deleted', 'statusdelete'}
ENDED = {'已终止', '已完成', '已结束', 'frozen', 'timedone'}
PAUSED = {'已暂停', '暂停', '系统暂停', 'disable', 'paused', 'systemdisable', 'quotadisable'}
CURRENT = {'开启', '已开启', '投放中', '推广中', '投放中学习中', '审核中', '新建审核中', '修改审核中',
           '待投放', '未开始', '已创建', '预算不足', 'deliveryok', 'audit', 'reaudit', 'enable',
           'noschedule', 'offlinebalance', 'offlinebudget', 'timenoreach', 'create'}
YES = {'是', '支持', '可投商城', '可投', '有', 'true', '1'}
NO = {'否', '不支持', '不可投商城', '不可投', '无', 'false', '0'}
EMPTY_ID = {'', '-', '—', '--', '/'}


def _column_indices(cells):
    names = {col: _header(text) for col, (text, _) in cells.items()}
    matches = {field: [col for col, name in names.items() if name in aliases]
               for field, aliases in COLUMNS.items()}
    if not matches['plan']:
        return None
    # Duplicate ID headers permit conflicting interpretations of the same row.
    for field in ('product', 'plan', 'account'):
        if len(matches[field]) > 1:
            raise ValueError('关系表含有多列可能的商品、计划或账户 ID，请只保留各自对应的一列。')
    return matches


def _ids(cell, label, multiple=False):
    raw, kind = cell
    value = raw.strip()
    if value in EMPTY_ID:
        return []
    tokens = [value]
    if multiple and kind == 'text' and value.startswith('['):
        try:
            tokens = json.loads(value, parse_int=str)
        except ValueError as exc:
            raise ValueError(f'{label}的商品 ID 列表格式无效。') from exc
        if not isinstance(tokens, list) or any(not isinstance(t, str) for t in tokens):
            raise ValueError(f'{label}请使用完整数字商品 ID。')
    elif multiple and kind == 'text' and not value.startswith('='):
        tokens = re.split(r'[、,，;；|\s]+', value)
    try:
        return list(dict.fromkeys(_identifier(v, kind, label) for v in tokens))
    except ValueError as exc:
        raise ValueError(f'{label}有无效 ID 或精度可能丢失，请保留原始完整数字文本。') from exc


def _values(cells, columns, field):
    return [cells[col][0].strip() for col in columns[field] if col in cells and cells[col][0].strip()]


def _state(text):
    norm = _header(text)
    for values, result in ((PAUSED, 'paused'), (CURRENT, 'current'), (DELETED, 'deleted'), (ENDED, 'ended')):
        if norm in values:
            return result
    return 'unknown'


def _read_evidence(path):
    relations = defaultdict(set)
    unassigned, accounts = set(), set()
    has_relation_header = False
    try:
        for label, rows in iter_sheets(path):
            columns = None
            for line, cells in rows:
                if not cells or not any(t.strip() for t, _ in cells.values()):
                    continue
                header = _column_indices(cells)
                if header:
                    columns = header
                    has_relation_header |= bool(columns['product'])
                    continue
                if not columns:
                    continue
                location = f'{label}第 {line} 行'

                def cell(field):
                    cols = columns[field]
                    return cells.get(cols[0], ('', 'text')) if cols else ('', 'text')

                types = ' '.join(_values(cells, columns, 'type'))
                if '直播' in types or 'LIVE_PROM_GOODS' in types.upper():
                    continue
                product_cell, plan_cell = cell('product'), cell('plan')
                names = ' '.join(_values(cells, columns, 'plan_name'))
                whole = '全店' in types or '全店托管' in names
                if all(c[0].strip() in EMPTY_ID for c in (product_cell, plan_cell)) and not whole:
                    continue
                pids = _ids(product_cell, location + '商品列', multiple=True)
                plans = _ids(plan_cell, location + '计划列')
                owners = _ids(cell('account'), location + '账户列')
                owner = owners[0] if owners else ''
                if owner:
                    accounts.add(owner)
                statuses = {_state(s) for s in _values(cells, columns, 'status')} or {'unreported'}
                # Two status columns can describe delivery and activation separately.
                if 'deleted' in statuses or 'ended' in statuses:
                    state = 'deleted' if 'deleted' in statuses else 'ended'
                elif 'paused' in statuses:
                    state = 'paused'
                else:
                    state = next(iter(statuses)) if len(statuses) == 1 else 'unknown'
                if not pids or whole:
                    if state not in ('deleted', 'ended'):
                        unassigned.add((owner, '全店托管' if whole else '缺少商品 ID 的计划'))
                    if not pids:
                        continue
                flags = {_header(x) for x in _values(cells, columns, 'mall')}
                mall = 'yes' if flags and flags <= YES else 'no' if flags and flags <= NO else 'unknown'
                for pid in pids:
                    relations[pid].add((plans[0] if plans else '', owner, state, mall))
    except csv.Error as exc:
        raise ValueError('无法读取关系表的 CSV 行，请检查分隔符和编码。') from exc
    if not has_relation_header:
        raise ValueError('未找到同时含“商品ID”和“计划ID”的表头，请选择商品与计划的关系明细。')
    return relations, unassigned, accounts


def _compare(rows, ambiguous):
    if not rows:
        if ambiguous:
            return 'review', '表中含' + '、'.join(sorted(ambiguous)) + '，无法确定该商品是否在其范围内'
        return 'absent', '仅在这份关系表内未见该商品。范围取决于导出的账户、日期、状态和页数'
    by_plan = defaultdict(set)
    for plan, owner, status, mall in rows:
        by_plan[(plan, owner)].add((status, mall))
    notes, matched = set(), False
    for (plan, _), evidence in by_plan.items():
        states = {s for s, _ in evidence}
        malls = {m for _, m in evidence}
        if not plan:
            notes.add('有商品行缺少计划 ID')
            continue
        if states & {'deleted', 'ended'}:
            if states <= {'deleted', 'ended'}:
                notes.add('有已删除或结束的历史计划')
            else:
                notes.add('同一计划出现历史和其他状态')
            continue
        if 'unknown' in states or {'paused', 'current'} <= states:
            notes.add('计划状态未知或记录不一致')
            continue
        matched = True
        if 'paused' in states:
            notes.add('有关联计划已暂停')
        if 'unreported' in states:
            notes.add('未披露计划状态')
        if 'yes' in malls:
            notes.add('表中标记可投商城')
        elif malls == {'no'}:
            notes.add('表中标记不可投商城')
        else:
            notes.add('商城资格待核对')
    return ('matched' if matched else 'review',
            ('表内已关联。' if matched else '请核对。') + '，'.join(sorted(notes)))


def reconcile_plan_file(path, shop_products):
    """Return evidence from the submitted file. No result authorizes publication."""
    products = {}
    for row in shop_products:
        value = row.get('id') if isinstance(row, dict) else None
        if type(value) not in (int, str):
            raise ValueError('店铺商品清单需要完整数字商品 ID。')
        pid = _identifier(str(value), 'text', '店铺商品清单')
        owner = row.get('advertiser_id')
        owner = _identifier(str(owner), 'text', '店铺清单的账户 ID') if owner else ''
        products[(pid, owner)] = str(row.get('name') or pid)
    if not products:
        raise ValueError('请先载入在售商品清单。')
    path = Path(path)
    relations, unassigned, accounts = _read_evidence(path)
    items = []
    for (pid, owner), name in products.items():
        rows = relations.get(pid, set())
        ambiguous = {description for account, description in unassigned if not owner or account in ('', owner)}
        if owner:
            if any(not r[1] for r in rows):
                ambiguous.add('账户未标明的关联记录')
            rows = {r for r in rows if r[1] == owner}
        status, reason = _compare(rows, ambiguous)
        if len(accounts) > 1 and not owner:
            reason += '。此表包含多个投放账户'
        items.append({'id': pid, 'name': name, 'status': status,
                      'plan_ids': sorted({r[0] for r in rows if r[0]}), 'reason': reason})
    return {'items': items, 'total': len(items), 'filename': path.name}
