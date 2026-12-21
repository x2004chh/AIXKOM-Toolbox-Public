CREATE TABLE qc_workbench_batches (
    batch TEXT NOT NULL,
    account TEXT NOT NULL,
    config TEXT NOT NULL CHECK(json_valid(config)),
    created REAL NOT NULL,
    started INTEGER NOT NULL,
    PRIMARY KEY(batch)
);
CREATE TABLE qc_workbench_batch_items (
    batch TEXT NOT NULL,
    position INTEGER NOT NULL,
    account TEXT NOT NULL,
    product TEXT NOT NULL,
    name TEXT NOT NULL,
    stage TEXT NOT NULL,
    plan TEXT NOT NULL,
    message TEXT NOT NULL,
    PRIMARY KEY(name)
);
CREATE TABLE qc_workbench_plan_names (
    tracking TEXT NOT NULL,
    display TEXT NOT NULL,
    submitted REAL,
    official_id TEXT,
    PRIMARY KEY(tracking)
);
CREATE TABLE qc_workbench_item_groups (
    tracking TEXT NOT NULL,
    targets TEXT NOT NULL CHECK(json_valid(targets)),
    handles TEXT NOT NULL CHECK(json_valid(handles)),
    kind TEXT NOT NULL,
    separate_group INTEGER NOT NULL,
    ordinal INTEGER NOT NULL,
    base_name TEXT,
    PRIMARY KEY(tracking)
);
CREATE TABLE qc_workbench_item_progress (
    tracking TEXT NOT NULL,
    batch TEXT NOT NULL,
    retried INTEGER NOT NULL,
    halted INTEGER NOT NULL,
    PRIMARY KEY(tracking)
);
CREATE TABLE qc_batch_archive (
    account TEXT NOT NULL,
    batch TEXT NOT NULL,
    value TEXT NOT NULL CHECK(json_valid(value)),
    PRIMARY KEY(account,batch)
);
CREATE TABLE qc_roster_observations (
    owner TEXT NOT NULL,
    product TEXT NOT NULL,
    observed REAL NOT NULL,
    scope TEXT NOT NULL CHECK(json_valid(scope)),
    data TEXT NOT NULL CHECK(json_valid(data)),
    PRIMARY KEY(owner,product)
);
CREATE TABLE qc_roster_attempts (
    owner TEXT NOT NULL,
    product TEXT NOT NULL,
    scope TEXT NOT NULL CHECK(json_valid(scope)),
    observed REAL NOT NULL,
    retry_at REAL NOT NULL,
    data TEXT NOT NULL CHECK(json_valid(data)),
    PRIMARY KEY(owner,product,scope)
);
CREATE TABLE qc_roster_api_hold (
    owner TEXT NOT NULL,
    kind TEXT NOT NULL,
    reason TEXT NOT NULL,
    retry_at REAL NOT NULL,
    PRIMARY KEY(owner)
);
CREATE TABLE qc_excluded_products (
    id TEXT NOT NULL,
    name TEXT NOT NULL,
    product_code TEXT NOT NULL,
    PRIMARY KEY(id)
);
CREATE TABLE qc_product_styles (
    product TEXT NOT NULL,
    code TEXT NOT NULL,
    issue TEXT NOT NULL,
    checked_at INTEGER NOT NULL,
    correction TEXT NOT NULL,
    PRIMARY KEY(product)
);
CREATE INDEX qc_workbench_batch_order ON qc_workbench_batch_items(batch,position);
