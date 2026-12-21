"""Partition the selected accounts for one product into the plans the merchant requested."""


def validate_independent(selected, requested):
    if (not isinstance(requested, list) or not all(isinstance(i, str) and i in selected for i in requested)
            or len(set(requested)) != len(requested)):
        raise ValueError('单独建计划的抖音号须来自本次已选账号，且不能重复。')
    return [i for i in selected if i in requested]


def plan_groups(selected, independent):
    shared = [i for i in selected if i not in independent]
    groups = [('shared', shared)] if shared else []
    return groups + [('independent', [i]) for i in selected if i in independent]


def group_plan_name(base_name, handles, kind, *, display=None):
    if not base_name or kind != 'independent':
        return base_name
    if len(handles) != 1:
        raise ValueError('独立计划需要且只能选择一个抖音号。')
    name = f'{base_name} @{display or handles[0]}'
    if len(name.encode('utf-16-le')) // 2 > 50:
        raise ValueError('加上抖音号后计划名称超过 50 个字符，请缩短命名格式。')
    return name
