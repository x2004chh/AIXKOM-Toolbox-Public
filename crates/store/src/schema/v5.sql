CREATE TABLE IF NOT EXISTS qc_preferences (
    account TEXT, name TEXT, value TEXT NOT NULL, PRIMARY KEY(account,name));
ALTER TABLE qc_excluded_products RENAME TO qc_excluded_products_v4;
CREATE TABLE qc_excluded_products (
    id TEXT PRIMARY KEY, name TEXT NOT NULL, product_code TEXT NOT NULL);
INSERT INTO qc_excluded_products SELECT * FROM qc_excluded_products_v4;
DROP TABLE qc_excluded_products_v4;
ALTER TABLE qc_product_styles RENAME TO qc_product_styles_v4;
CREATE TABLE qc_product_styles (
    product TEXT PRIMARY KEY, code TEXT NOT NULL DEFAULT '', issue TEXT NOT NULL DEFAULT '',
    checked_at INTEGER NOT NULL DEFAULT 0, correction TEXT NOT NULL DEFAULT '');
INSERT INTO qc_product_styles SELECT * FROM qc_product_styles_v4;
DROP TABLE qc_product_styles_v4;
