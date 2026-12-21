export function parseProductIds(text) {
  const ids=[...new Set(text.trim().split(/[\s、,，;；]+/).filter(Boolean))];
  if(ids.some(id=>!/^[1-9]\d{5,19}$/.test(id)))throw Error('请粘贴完整的数字商品 ID，多个 ID 用换行、空格或逗号分隔。');
  return ids;
}

export function includedProducts(rows,excluded) {
  return excluded.size?rows.filter(row=>!excluded.has(row.id)):rows;
}
