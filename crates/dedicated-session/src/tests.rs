use crate::{session::*, test_doubles::fixture};
use serde_json::json;
#[test]
fn status_is_lazy_and_catalog_requires_ready() {
    let root = tempfile::tempdir().unwrap();
    let (factory, clock, host) = fixture(json!({}));
    let session = Session::new(root.path().to_owned(), factory, clock);
    assert_eq!(
        session.status("shop").unwrap()["reason"],
        "请先在工具箱完成抖店专用登录。"
    );
    assert!(host.calls.lock().unwrap().is_empty());
    assert!(!root.path().join("webview").exists());
    assert_eq!(session.catalog().unwrap_err().code, "login_required");
}
#[test]
fn failed_validation_keeps_interactive_surface_open() {
    let root = tempfile::tempdir().unwrap();
    let (factory, clock, _) = fixture(json!({"evidence":{"catalog":{"login":true}}}));
    let session = Session::new(root.path().to_owned(), factory, clock);
    session.view("shop").unwrap();
    assert_eq!(
        session.finish("catalog").unwrap_err().code,
        "login_required"
    );
    assert_eq!(session.status("catalog").unwrap()["login_open"], true);
    session.close();
}
#[test]
fn catalog_virtual_rows_merge_conflicts_and_cleanup() {
    let root = tempfile::tempdir().unwrap();
    let (factory, clock, host) = fixture(
        json!({"evidence":{"catalog":{"business":true}},"pages":[[{"rows":["裤子 ID:100001 货号:8205"],"codes":[["8206"]],"total":1,"next":false,"prev":false,"bottom":true,"scroll":0}]]}),
    );
    let session = Session::new(root.path().to_owned(), factory, clock);
    session.finish("catalog").unwrap();
    let result = session.catalog().unwrap();
    assert_eq!(result["source"], "工具箱专用抖店 · 售卖中");
    assert_eq!(
        result["items"][0]["product_code_issue"],
        "同一商品显示了不同货号，请核对。"
    );
    assert_eq!(
        host.calls.lock().unwrap().last().unwrap(),
        &json!(["navigate", "worker-catalog", "about:blank"])
    );
    session.close();
}
#[test]
fn account_and_origin_are_exact() {
    assert!(trusted("https://fxg.jinritemai.com/ffa/g/list", "catalog"));
    assert!(!trusted(
        "https://fxg.jinritemai.com:443/ffa/g/list",
        "catalog"
    ));
    assert!(!trusted(
        "https://fxg.jinritemai.com.evil/ffa/g/list",
        "catalog"
    ));
    assert!(valid_id("100001"));
    assert!(!valid_id("10000"));
    assert!(!valid_id("012345"));
}
