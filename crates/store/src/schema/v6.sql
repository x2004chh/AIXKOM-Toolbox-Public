CREATE TABLE IF NOT EXISTS qc_creations (
                account TEXT, product TEXT, name TEXT NOT NULL, plan TEXT, stage TEXT NOT NULL,
                pause INTEGER NOT NULL, PRIMARY KEY(account,product));

CREATE TABLE IF NOT EXISTS qc_creation_history (
                account TEXT, product TEXT, name TEXT NOT NULL, plan TEXT NOT NULL, stage TEXT NOT NULL,
                pause INTEGER NOT NULL, PRIMARY KEY(account,product,plan));

CREATE TABLE IF NOT EXISTS qc_api_plan_groups (
                account TEXT NOT NULL, product TEXT NOT NULL, actors TEXT NOT NULL, name TEXT NOT NULL,
                plan TEXT, stage TEXT NOT NULL, pause INTEGER NOT NULL, PRIMARY KEY(account,product,actors));

CREATE TABLE IF NOT EXISTS qc_api_creation_scopes (
                account TEXT NOT NULL,product TEXT NOT NULL,actors TEXT NOT NULL,name TEXT NOT NULL,
                plan TEXT NOT NULL,handles TEXT NOT NULL,PRIMARY KEY(account,product,actors,name,plan));

CREATE TABLE IF NOT EXISTS qc_roi (
                account TEXT, plan TEXT, changed REAL NOT NULL, seen REAL, PRIMARY KEY(account,plan));

CREATE TABLE IF NOT EXISTS qc_workbench_roi (
                plan TEXT PRIMARY KEY, changed REAL NOT NULL);

CREATE TABLE IF NOT EXISTS qc_workbench_roi_tickets(
          ticket TEXT PRIMARY KEY, account TEXT NOT NULL, plan TEXT NOT NULL,
          before_value TEXT NOT NULL, target TEXT NOT NULL, state TEXT NOT NULL, message TEXT NOT NULL);

CREATE TABLE IF NOT EXISTS qc_existing_edits (
                ticket TEXT PRIMARY KEY,advertiser TEXT NOT NULL,product TEXT NOT NULL,target TEXT NOT NULL,
                request TEXT NOT NULL,proof TEXT NOT NULL,stage TEXT NOT NULL,message TEXT NOT NULL);

CREATE TABLE IF NOT EXISTS qc_existing_relation_checks(
            advertiser TEXT NOT NULL, product TEXT NOT NULL, target TEXT NOT NULL,
            captured REAL NOT NULL, options TEXT NOT NULL, reason TEXT NOT NULL,
            PRIMARY KEY(advertiser,product,target));

CREATE TABLE IF NOT EXISTS qc_workbench_receipts (
                account TEXT NOT NULL, product TEXT NOT NULL, name TEXT PRIMARY KEY,
                authors TEXT NOT NULL, created REAL NOT NULL, plan TEXT,
                stage TEXT NOT NULL, message TEXT NOT NULL, UNIQUE(account,plan));

CREATE TABLE IF NOT EXISTS qc_workbench_preflight(
                tracking TEXT PRIMARY KEY, proof TEXT NOT NULL);

CREATE UNIQUE INDEX IF NOT EXISTS qc_existing_inflight ON qc_existing_edits(advertiser,product,target)
                WHERE stage IN ('sending','unknown');
