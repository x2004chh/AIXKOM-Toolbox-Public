"""Remember merchant style numbers by exact Douyin product link, independently of plan coverage."""
import json
import time

from qianchuan_plan_names import PRODUCT_ID, product_code


def observe(db, products, checked_at=0):
    entries = []
    for row in products:
        pid = row['id']
        if not isinstance(pid, str) or not PRODUCT_ID.fullmatch(pid):
            raise ValueError('商品清单含无效商品 ID，货号未更新。')
        issue = row.get('product_code_issue') or ''
        code = '' if issue else product_code(row.get('product_code'))
        if checked_at or code or issue:
            entries.append((pid, code, issue, checked_at))
    db.executemany('''INSERT INTO qc_product_styles(product,code,issue,checked_at) VALUES(?,?,?,?)
        ON CONFLICT(product) DO UPDATE SET code=excluded.code, issue=excluded.issue, checked_at=excluded.checked_at
        WHERE excluded.checked_at>=qc_product_styles.checked_at''', entries)


def record_shop_read(database, result, checked_at=None):
    items = result.get('items')
    if result.get('complete') is not True or not isinstance(items, list) or len(items) != result.get('total') or len({r['id'] for r in items}) != len(items):
        raise ValueError('在售清单未读全，已保留上次的货号。')
    with database() as db:
        observe(db, items, int(checked_at or time.time()))


def read_codes(db, ids):
    return {row['product']:dict(code=row['code'], issue=row['issue'], checked_at=row['checked_at'], correction=row['correction'])
            for row in db.execute('SELECT * FROM qc_product_styles WHERE product IN (SELECT value FROM json_each(?))',
                                  (json.dumps(ids),))}


def enrich_catalog(db, catalog):
    if not catalog:
        return catalog
    styles = read_codes(db, [row['id'] for row in catalog['items']])
    items = []
    for row in catalog['items']:
        style = styles.get(row['id'])
        if style and (style['correction'] or style['checked_at'] or style['code'] or style['issue']):
            row = {key:value for key,value in row.items() if key not in ('product_code', 'product_code_issue')}
            code = style['correction'] or style['code']
            if code:
                row['product_code'] = code
            elif style['issue']:
                row['product_code_issue'] = style['issue']
        items.append(row)
    return {**catalog, 'items':items}


def correct_codes(db, changes):
    if not isinstance(changes, dict) or not changes:
        raise ValueError('请指定要校正的商品货号。')
    entries = []
    for pid, raw in changes.items():
        if not PRODUCT_ID.fullmatch(pid) or not isinstance(raw, str) or (raw.strip() and not product_code(raw)):
            raise ValueError('请核对商品 ID 和完整货号。')
        entries.append((pid, product_code(raw)))
    db.executemany('''INSERT INTO qc_product_styles(product,correction) VALUES(?,?)
        ON CONFLICT(product) DO UPDATE SET correction=excluded.correction''', entries)
    return read_codes(db, list(changes))
