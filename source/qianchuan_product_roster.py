"""Read the product-scoped official candidate list for one authorized advertiser."""
import re

from qianchuan_account_lookup import ID


def candidate_eligibility(person):
    auth,eligible,occupied,limited=(person.get(k) for k in ('authorized','eligible','occupied','limited'))
    if auth is False or eligible is False or occupied is True or limited is True or person.get('reasons'):
        return False
    if auth is True and eligible is True and occupied is False and limited is False:
        return True
    return None


def api_product_roster(client, product_id, owner):
    if (not isinstance(owner,str) or not ID.fullmatch(owner) or client.advertiser_id!=owner or
            not isinstance(product_id,str) or not ID.fullmatch(product_id)):
        raise ValueError('API 候选号查询须绑定当前投放户及完整商品 ID。')
    page=client.accounts(product_id)
    if not isinstance(page,dict) or not isinstance(page.get('items'),list):
        raise ValueError('千川 API 未返回本款候选号分页结果。')
    warnings=list(page.get('warnings') or [])
    roster_complete=page.get('complete') is True and not warnings
    by_handle={}
    for person in page['items']:
        handle=person.get('show_id') if isinstance(person,dict) else None
        aid=person.get('id') if isinstance(person,dict) else None
        if not (isinstance(handle,str) and re.fullmatch(r'[a-zA-Z0-9_.-]{1,80}',handle) and '...' not in handle and
                isinstance(aid,str) and re.fullmatch(r'[1-9][0-9]{0,19}',aid)):
            warnings.append('有候选账号缺少完整的公开抖音号或平台账号 ID。')
            roster_complete=False
            continue
        allowed=candidate_eligibility(person)
        reason=''
        if allowed is None:
            fields={'authorized':'授权状态','eligible':'本款可投资格','occupied':'计划占用状态','limited':'投放限制'}
            reason='千川 API 未确认'+'、'.join(label for key,label in fields.items() if type(person.get(key)) is not bool)+'。'
            warnings.append(handle+' · '+reason)
        elif allowed is False:
            restrictions=[text for active,text in ((person.get('authorized') is False,'未获授权'),
                          (person.get('occupied') is True,'已被计划占用'),(person.get('limited') is True,'有投放限制')) if active]
            reason='、'.join(restrictions) or '千川 API 显示本款不可投。'
        key=handle.casefold()
        if key in by_handle:
            by_handle[key].update(api_id=None,eligible=None,mall=None,authorized=None,occupied=None,limited=None,
                                  issue='duplicate',reason='同一公开抖音号出现多条候选记录，账号身份不唯一。')
            warnings.append(handle+' 在本款候选列表中重复，请核对账号身份。')
            continue
        mall=person.get('mall')
        by_handle[key]={'id':handle,'name':person.get('name') or handle,'api_id':aid,'eligible':allowed,'reason':reason,
                        'mall':mall if type(mall) is bool else None,
                        'authorized':person.get('authorized'),'occupied':person.get('occupied'),'limited':person.get('limited')}
    eligible=[p for p in by_handle.values() if p['eligible'] is True]
    if eligible and not any(p['mall'] is True for p in eligible) and any(p['mall'] is None for p in eligible):
        warnings.append('本款可用抖音号的商城资格尚未核实。')
    complete=page.get('complete') is True and not warnings
    summary='；'.join(dict.fromkeys(str(w) for w in warnings)) or ('已按商品 ID 读取完整候选号。' if complete else '本款候选号分页尚未读全。')
    return {'product_id':product_id,'account_id':owner,'accounts':list(by_handle.values()),'accounts_complete':complete,
            'roster_complete':roster_complete,
            'source':'api','requires_mall':True,'rate_limited':bool(page.get('rate_limited')),'message':'千川 API · '+summary,
            **{key:page[key] for key in ('permission_denied','service_unavailable','retry_after') if key in page}}
