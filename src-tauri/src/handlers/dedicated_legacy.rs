//! Read-only saved selections. These proofs never establish roster completeness.
use aixkom_store::{ReadSnapshot, SqlCell, Store};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::Read,
};
pub(crate) const FILE: &str = "qianchuan-legacy-selections-v1.json";
pub(crate) const READY: &str = "已核实本款所选抖音号均无计划，等待确认发布。";
const TTL: f64 = 86400.0;
pub(crate) struct LegacyReader {
    pub root: std::path::PathBuf,
}
impl aixkom_qianchuan_http::jobs::LegacyRosterReader for LegacyReader {
    fn read(
        &self,
        owner: &str,
        products: &[String],
        handles: &[String],
        now: f64,
    ) -> Result<
        std::collections::HashMap<String, aixkom_qianchuan_http::jobs::LegacyRosterProof>,
        aixkom_qianchuan_http::jobs::WebReadError,
    > {
        let read = || -> aixkom_store::Result<Value> {
            let store = Store::open(&self.root)?;
            legacy_roster(
                &store,
                &json!(owner),
                &json!(products),
                &json!(handles),
                now,
            )
        };
        let proof = read().map_err(|e| aixkom_qianchuan_http::jobs::WebReadError {
            message: e.to_string(),
            ..Default::default()
        })?;
        Ok(proof
            .as_object()
            .expect("legacy_roster returns an object")
            .iter()
            .map(|(pid, row)| {
                (
                    pid.clone(),
                    aixkom_qianchuan_http::jobs::LegacyRosterProof(row.clone()),
                )
            })
            .collect())
    }
}
fn text(v: &Value) -> &str {
    v.as_str().unwrap_or_default()
}
fn cell(v: &SqlCell) -> &str {
    if let SqlCell::Text(s) = v { s } else { "" }
}
fn group(v: &Value) -> Option<Vec<String>> {
    let a = v.as_array().filter(|a| !a.is_empty() && a.len() <= 30)?;
    let mut folded = BTreeSet::new();
    let mut out = Vec::new();
    for h in a {
        let h = h.as_str()?;
        if h.is_empty()
            || h.chars().count() > 80
            || h.contains("...")
            || h.contains('…')
            || h.chars()
                .any(|c| c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c))
        {
            return None;
        }
        // Public handles are compared with Python casefold, including expansion characters.
        let key = casefold(h);
        if !folded.insert(key) {
            return None;
        }
        out.push(h.to_owned());
    }
    out.sort();
    Some(out)
}
fn decode(raw: &[u8]) -> Option<String> {
    // json.loads(bytes) also recognizes UTF-16/32 and BOMs.
    let (size, le, skip) = if raw.starts_with(&[0xff, 0xfe, 0, 0]) {
        (4, true, 4)
    } else if raw.starts_with(&[0, 0, 0xfe, 0xff]) {
        (4, false, 4)
    } else if raw.starts_with(&[0xff, 0xfe]) {
        (2, true, 2)
    } else if raw.starts_with(&[0xfe, 0xff]) {
        (2, false, 2)
    } else if raw.len() >= 4 && raw[0..3] == [0, 0, 0] {
        (4, false, 0)
    } else if raw.len() >= 4 && raw[1..4] == [0, 0, 0] {
        (4, true, 0)
    } else if raw.len() >= 2 && raw[0] == 0 {
        (2, false, 0)
    } else if raw.len() >= 2 && raw[1] == 0 {
        (2, true, 0)
    } else {
        (1, false, 0)
    };
    let raw = &raw[skip..];
    if size == 1 {
        return std::str::from_utf8(raw.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(raw))
            .ok()
            .map(str::to_owned);
    }
    if !raw.len().is_multiple_of(size) {
        return None;
    }
    if size == 2 {
        return String::from_utf16(
            &raw.as_chunks::<2>()
                .0
                .iter()
                .map(|b| {
                    if le {
                        u16::from_le_bytes([b[0], b[1]])
                    } else {
                        u16::from_be_bytes([b[0], b[1]])
                    }
                })
                .collect::<Vec<_>>(),
        )
        .ok();
    }
    raw.as_chunks::<4>()
        .0
        .iter()
        .map(|b| {
            char::from_u32(if le {
                u32::from_le_bytes(*b)
            } else {
                u32::from_be_bytes(*b)
            })
        })
        .collect()
}
fn receipts(store: &Store) -> Vec<Value> {
    let read = || -> Option<Value> {
        let root = aixkom_store::checked_root(store.root()).ok()?;
        let path = root.join(FILE);
        if !aixkom_store::check_plain_file(&path).ok()? {
            return None;
        }
        use std::os::windows::fs::OpenOptionsExt;
        let file = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(0x00200000)
            .open(&path)
            .ok()?;
        aixkom_store::check_single_link(&file).ok()?;
        // Recheck after open: no reparse traversal is allowed.
        if !aixkom_store::check_plain_file(&path).ok()? {
            return None;
        }
        let mut raw = Vec::new();
        file.take(4_000_001).read_to_end(&mut raw).ok()?;
        if raw.len() > 4_000_000 {
            return None;
        }
        serde_json::from_str(&decode(&raw)?).ok()
    };
    let Some(v) = read() else {
        return vec![];
    };
    let version = &v["version"];
    if version.as_f64() != Some(1.0) && version != true {
        return vec![];
    }
    v["receipts"].as_array().cloned().unwrap_or_default()
}
type Live = (
    BTreeMap<String, (String, Option<Vec<String>>)>,
    Option<Vec<String>>,
);
fn live(db: &ReadSnapshot<'_>, owner: &str, batch: &str) -> aixkom_store::Result<Live> {
    let empty = || (BTreeMap::new(), None);
    let Some(meta) = db.legacy_batch_meta(batch)? else {
        return Ok(empty());
    };
    if cell(&meta.account) != owner
        || !matches!(meta.started, SqlCell::Integer(1) | SqlCell::Real(1.0))
    {
        return Ok(empty());
    }
    let Ok(config) = serde_json::from_str::<Value>(cell(&meta.config)) else {
        return Ok(empty());
    };
    if !config["product_accounts"].is_object()
        || config.get("roster_storage").is_some()
        || qianchuan_domain::truthy(&config["independent_account_ids"])
        || config["expected_account_id"] != owner
        || config["verify_new_products"] != true
        || db.legacy_batch_has_groups(batch)?
        || db.legacy_batch_has_duplicate_products(batch)?
    {
        return Ok(empty());
    }
    let mut rows = BTreeMap::new();
    for row in db.legacy_live_rows(owner, batch, READY)? {
        rows.insert(
            cell(&row.product).into(),
            (
                cell(&row.name).into(),
                group(&config["product_accounts"][cell(&row.product)]),
            ),
        );
    }
    Ok((rows, group(&config["account_ids"])))
}
pub(crate) fn legacy_roster(
    store: &Store,
    owner: &Value,
    products: &Value,
    handles: &Value,
    at: f64,
) -> aixkom_store::Result<Value> {
    if !aixkom_dedicated_session::session::valid_id(text(owner))
        || !products.is_array()
        || !at.is_finite()
    {
        return Ok(json!({}));
    }
    let Some(wanted) = group(handles) else {
        return Ok(json!({}));
    };
    let requested: BTreeSet<_> = products
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .filter(|p| aixkom_dedicated_session::session::valid_id(p))
        .collect();
    if requested.is_empty() {
        return Ok(json!({}));
    }
    store.read_snapshot(|db| {
        // BEGIN precedes the file; the first SQL read establishes the SQLite snapshot.
        let receipts=receipts(store);
        let mut batches=BTreeMap::new();
        let mut dated=BTreeSet::new();
        let mut candidates:BTreeMap<String,Vec<(f64,Vec<String>,String)>>=BTreeMap::new();
        for r in receipts {
            if r["owner"]!=*owner || !["saved_selection","official_selection"].contains(&text(&r["origin"])) {continue;}
            let Some(stamp)=r["evidence_at"].as_f64().filter(|n| n.is_finite() && *n>0.0) else {continue;};
            let b=text(&r["batch_id"]);
            let Some(g)=group(&r["handles"]) else {continue;};
            if b.len()!=32 || !b.bytes().all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c)) || !r["products"].is_object() {continue;}
            if !batches.contains_key(b) {batches.insert(b.to_owned(),live(db,text(owner),b)?);}
            let (rows,original)=&batches[b];
            if original.as_ref()!=Some(&g) {continue;}
            for pid in &requested {
                let Some(tracking)=r["products"][*pid].as_str().filter(|s| !s.is_empty()) else {continue;};
                if rows.get(*pid)!=Some(&(tracking.to_owned(),Some(g.clone()))) {continue;}
                dated.insert((b.to_owned(),(*pid).to_owned()));
                if stamp<=at && at<stamp+TTL {candidates.entry((*pid).into()).or_default().push((stamp,g.clone(),text(&r["origin"]).into()));}
            }
        }
        for b in db.recent_legacy_batches(text(owner),at-TTL,at)? {
            let batch=cell(&b.batch);
            if !batches.contains_key(batch) {batches.insert(batch.to_owned(),live(db,text(owner),batch)?);}
            let (rows,original)=&batches[batch];
            let created=match b.created {SqlCell::Real(n)=>n,SqlCell::Integer(n)=>n as f64,_=>continue};
            for pid in &requested {
                if let Some(g)=original && rows.get(*pid).is_some_and(|r| r.1.as_ref()==Some(g)) && !dated.contains(&(batch.to_owned(),(*pid).to_owned())) {
                    candidates.entry((*pid).into()).or_default().push((created,g.clone(),"saved_selection".into()));
                }
            }
        }
        let mut found=json!({});
        for (pid,records) in candidates {
            let stamp=records.iter().map(|r|r.0).fold(f64::NEG_INFINITY,f64::max);
            let latest:Vec<_>=records.iter().filter(|r|r.0==stamp).collect();
            if latest.iter().any(|r|r.1!=wanted) {continue;}
            let official=latest.iter().any(|r|r.2=="official_selection");
            found[pid]=json!({"product_id":pid,"account_id":owner,"source":"legacy_batch","cache_source":"legacy","evidence_scope":"selection","evidence_handles":handles,"status":"complete","selection_ready":true,"selection_reason":"","accounts_complete":false,"roster_complete":false,"legacy_origin":if official {"official_selection"} else {"saved_selection"},"evidence_at":stamp,"expires_at":stamp+TTL,"message":if official {"已沿用原批次当时从千川读取的选号组合。"} else {"已沿用上次批次保存的选号组合。"},"accounts":handles.as_array().unwrap().iter().map(|h|json!({"id":h,"name":h,"eligible":if official {json!(true)} else {Value::Null},"mall":null})).collect::<Vec<_>>()});
        }
        Ok(found)
    })
}

use super::dedicated_reads::casefold;
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn snapshot_keeps_all_legacy_projections_consistent_across_a_writer() {
        let root = tempfile::tempdir().unwrap();
        let store = Store::open(root.path()).unwrap();
        let meta = json!({"batch":"b","account":"100001","config":{"account_ids":["x"],"product_accounts":{"100002":["x"]},"expected_account_id":"100001","verify_new_products":true},"created":10000.0,"started":1});
        let row = json!({"batch":"b","account":"100001","product":"100002","name":"track","position":0,"stage":"ready","plan":"","message":READY});
        store
            .update_batch(&[
                aixkom_store::BatchChange::Upsert(
                    aixkom_store::BatchTable::Batch,
                    meta.as_object().unwrap(),
                ),
                aixkom_store::BatchChange::Upsert(
                    aixkom_store::BatchTable::Item,
                    row.as_object().unwrap(),
                ),
            ])
            .unwrap();
        store
            .read_snapshot(|db| {
                assert_eq!(live(db, "100001", "b")?.0.len(), 1);
                std::thread::scope(|s| {
                    s.spawn(|| {
                        let mut row = row.clone();
                        row["stage"] = json!("unknown");
                        store
                            .update_batch(&[aixkom_store::BatchChange::Upsert(
                                aixkom_store::BatchTable::Item,
                                row.as_object().unwrap(),
                            )])
                            .unwrap();
                    })
                    .join()
                    .unwrap()
                });
                assert_eq!(live(db, "100001", "b")?.0.len(), 1);
                Ok(())
            })
            .unwrap();
        assert!(
            store
                .read_snapshot(|db| live(db, "100001", "b"))
                .unwrap()
                .0
                .is_empty()
        );
    }
    #[test]
    fn hardlinked_sidecar_is_not_read_and_does_not_renew_evidence() {
        let root = tempfile::tempdir().unwrap();
        let store = Store::open(root.path()).unwrap();
        let original = root.path().join("fixture.json");
        std::fs::write(
            &original,
            br#"{"version":1,"receipts":[{"owner":"100001"}]}"#,
        )
        .unwrap();
        std::fs::hard_link(&original, root.path().join(FILE)).unwrap();
        assert!(receipts(&store).is_empty());
        assert_eq!(
            std::fs::read(&original).unwrap(),
            br#"{"version":1,"receipts":[{"owner":"100001"}]}"#
        );
    }
}
