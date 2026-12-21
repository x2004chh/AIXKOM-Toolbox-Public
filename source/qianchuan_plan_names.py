"""Name plans from verified product style codes and a Shanghai calendar date."""
import re
import unicodedata
from collections import defaultdict
from datetime import date, datetime, timedelta, timezone

SHANGHAI=timezone(timedelta(hours=8))
PRODUCT_ID=re.compile(r'[1-9][0-9]{5,19}')
EMPTY_CODES={'','-','—','--','/','无','暂无','未设置','未填写','无货号','无款号','复制货号','复制款号'}
DEFAULT_TEMPLATE='{货号} {日期}'
PLACEHOLDER=re.compile(r'\{([^{}]*)\}')


def shanghai_naming_date():
    return datetime.now(SHANGHAI).date().isoformat()


def preview_names(data):
    if not isinstance(data,dict):
        raise ValueError('请先选择要命名的商品。')
    day=data.get('naming_date') or shanghai_naming_date()
    rows=build_plan_names(data.get('products'),day,data.get('catalog_products'),data.get('template'),data.get('missing_code','skip'))
    return {'rows':rows,'naming_date':day}


def product_code(raw):
    """Preserve the exact text displayed in a labeled field, including leading zeroes."""
    if not isinstance(raw,str):
        return ''
    code=raw.strip()
    if code in EMPTY_CODES or '…' in code or '...' in code or any(
            unicodedata.category(c) in ('Cc','Cs','Zl','Zp') for c in code):
        return ''
    return code


def _day(raw):
    if raw is None:
        raw=shanghai_naming_date()
    if isinstance(raw,datetime):
        return raw.astimezone(SHANGHAI).date() if raw.tzinfo else raw.date()
    if isinstance(raw,date):
        return raw
    if isinstance(raw,str) and re.fullmatch(r'[0-9]{4}-[0-9]{2}-[0-9]{2}',raw):
        try:
            return date.fromisoformat(raw)
        except ValueError:
            pass
    raise ValueError('命名日期须为有效的年-月-日。')


def _link_codes(products):
    if not isinstance(products,(list,tuple)):
        raise ValueError('请选择需要命名的商品清单。')
    links={}
    explicit=set()
    for item in products:
        if isinstance(item,str):
            item={'id':item}
        if not isinstance(item,dict):
            raise ValueError('商品清单格式无效。')
        pid=item.get('id') or item.get('product_id')
        if not isinstance(pid,str) or not PRODUCT_ID.fullmatch(pid):
            raise ValueError('商品 ID 须为完整数字文本。')
        codes=links.setdefault(pid,set())
        if 'product_code' in item or 'style_code' in item or item.get('product_code_issue'):
            explicit.add(pid)
        codes.update(code for key in ('product_code','style_code') if (code:=product_code(item.get(key))))
    return links,explicit


def _template(raw):
    if raw is None:
        return DEFAULT_TEMPLATE
    if not isinstance(raw,str) or not raw.strip():
        raise ValueError('请填写计划命名格式。')
    if any(unicodedata.category(c) in ('Cc','Cs','Zl','Zp') for c in raw):
        raise ValueError('命名格式不能包含换行、制表符或其他控制字符。')
    tokens=PLACEHOLDER.findall(raw)
    remaining=PLACEHOLDER.sub('',raw)
    if '{' in remaining or '}' in remaining or any(k not in ('货号','日期','商品ID') for k in tokens):
        raise ValueError('命名格式只支持 {货号}、{日期}、{商品ID}，请核对花括号和字段名称。')
    if '货号' not in tokens:
        raise ValueError('命名格式须包含 {货号}。')
    return raw


def build_plan_names(products,naming_date=None,catalog_products=None,template=None,missing_code='skip'):
    """Name selected links, using full-catalog ID order when the catalog is supplied."""
    day=_day(naming_date).strftime('%y.%m.%d')
    pattern=_template(template)
    if missing_code not in ('skip','product_id'):
        raise ValueError('请选择缺货号商品的命名方式。')
    selected,explicit=_link_codes(products)
    issues={p['id'] if 'id' in p else p.get('product_id') for p in products if isinstance(p,dict) and p.get('product_code_issue')}
    catalog,_=_link_codes(catalog_products) if catalog_products is not None else ({},set())
    links=dict(catalog)
    for pid,codes in selected.items():
        if pid in explicit or pid not in catalog:
            links[pid]=codes
    groups=defaultdict(list)
    for pid in sorted(links,key=int) if catalog else links:
        if len(links[pid])==1:
            groups[next(iter(links[pid]))].append(pid)
    ordinal={pid:i for group in groups.values() if len(group)>1 for i,pid in enumerate(group,1)}
    rows=[]
    for pid in selected:
        codes=links[pid]
        if len(codes)!=1 or pid in issues:
            conflict=bool(codes) or pid in issues
            if not conflict and missing_code=='product_id':
                rows.append({'product_id':pid,'product_code':'','plan_name':f'商品{pid} {day}',
                             'status':'ready','reason':'按商品 ID 命名'})
                continue
            reason='此商品出现不同货号，请核对并补填。' if conflict else '本款缺少货号，已跳过。'
            rows.append({'product_id':pid,'product_code':'','plan_name':'','status':'missing_code','reason':reason})
            continue
        code=next(iter(codes))
        fields={'货号':code,'日期':day,'商品ID':pid}
        name=PLACEHOLDER.sub(lambda m: fields[m[1]],pattern)
        if pid in ordinal:
            name+=' '+str(ordinal[pid])+'号'
        if len(name.encode('utf-16-le',errors='surrogatepass'))//2>50:
            rows.append({'product_id':pid,'product_code':code,'plan_name':'','status':'invalid_name',
                         'reason':'生成的名称超过官方 50 个字符限制，请核对货号或缩短命名格式。'})
            continue
        rows.append({'product_id':pid,'product_code':code,'plan_name':name,'status':'ready','reason':''})
    return rows
