use aixkom_contracts::BridgeReply;
use aixkom_qianchuan_http::{LatestRead, http::Endpoint};
use serde_json::{Value, json};
use std::{fs, path::Path};
fn sources(path: &Path, out: &mut String) {
    for f in fs::read_dir(path).unwrap() {
        let p = f.unwrap().path();
        if p.is_dir() {
            sources(&p, out)
        } else if p.extension().is_some_and(|s| s == "rs") {
            // OAuth exchanges are not business reads. Their sole POST factory is checked below.
            if p.file_name().is_some_and(|s| s == "transport.rs")
                && p.parent()
                    .and_then(Path::file_name)
                    .is_some_and(|s| s == "oauth")
            {
                continue;
            }
            let mut text = fs::read_to_string(&p).unwrap();
            if p.file_name().is_some_and(|s| s == "http.rs") {
                let start = text.find("    pub(crate) fn write_once(").unwrap();
                let end = text.find("    pub(crate) fn has_current_token(").unwrap();
                text.replace_range(start..end, "");
            }
            out.push_str(text.split("#[cfg(test)]").next().unwrap())
        }
    }
}
#[test]
fn oauth_has_only_the_private_token_post_factory_and_closed_account_get_factory() {
    let source = include_str!("../src/oauth/transport.rs");
    let compact = source
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect::<String>();
    assert_eq!(compact.matches(".post(").count(), 1);
    assert_eq!(compact.matches(".get(url)").count(), 1);
    assert_eq!(compact.matches(".send()").count(), 2);
    assert!(compact.contains(".post(self.endpoint(\"api.oceanengine.com\",path))"));
    assert!(compact.contains("fn token_request".replace(' ', "").as_str()));
    assert!(!compact.contains("pubfntoken_request"));
    assert!(!compact.contains("pubfnendpoint"));
    for verb in [
        ".put(",
        ".delete(",
        ".patch(",
        ".head(",
        "Method::from_bytes",
        "Request::new(",
        "RequestBuilder::from_parts(",
    ] {
        assert!(!compact.contains(verb), "unexpected OAuth sending site");
    }
    for path in [
        "/open_api/oauth2/access_token/",
        "/open_api/oauth2/refresh_token/",
    ] {
        assert!(source.contains(path));
    }
}
#[test]
fn all_other_sending_sites_and_read_endpoint_segments_remain_read_only() {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    for (domain, send, execute, request) in [
        ("qianchuan-http", 0, 2, 0), // Includes one bound GrantStore SQL execute.
        ("uid", 1, 0, 0),
        ("doudian", 0, 1, 1),
    ] {
        let mut source = String::new();
        sources(&crates.join(domain).join("src"), &mut source);
        let compact: String = source.chars().filter(|c| !c.is_whitespace()).collect();
        for verb in [
            ".post(",
            ".put(",
            ".delete(",
            ".patch(",
            ".head(",
            "Method::PUT",
            "Method::DELETE",
            "Method::PATCH",
            "Method::HEAD",
            "Method::from_bytes",
            "Request::new(",
            "RequestBuilder::from_parts(",
        ] {
            assert!(!compact.contains(verb), "{domain}: {verb}")
        }
        assert_eq!(
            compact.matches("Method::POST").count(),
            usize::from(domain == "doudian")
        );
        assert_eq!(compact.matches(".send()").count(), send);
        assert_eq!(compact.matches(".execute(").count(), execute);
        // Doudian has one internal call to its signed request factory and one reqwest builder.
        assert_eq!(compact.matches("self.client.request(").count(), request);
    }
    use Endpoint::*;
    for e in [
        Validate, Authors, Products, Accounts, Videos, Plans, Detail, Logs,
    ] {
        for s in e.path().split('/') {
            assert!(
                ![
                    "create", "update", "pause", "status", "budget", "roi", "delete", "publish",
                    "modify"
                ]
                .iter()
                .any(|p| s.starts_with(p)),
                "{}",
                e.path()
            )
        }
    }
}
#[test]
fn business_writes_have_one_private_post_factory_and_three_closed_paths() {
    let text = include_str!("../src/http.rs");
    let start = text.find("    pub(crate) fn write_once(").unwrap();
    let end = text.find("    pub(crate) fn has_current_token(").unwrap();
    let body: String = text[start..end]
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    assert_eq!(body.matches(".post(").count(), 1);
    assert_eq!(body.matches(".send()").count(), 1);
    assert!(!body.contains(".read("));
    assert!(!body.contains(".execute("));
    assert!(body.contains("ep:crate::writer::WriteEndpoint"));
    assert!(body.contains("self.provider.current(&self.advertiser)"));
    let writer = include_str!("../src/writer.rs");
    assert!(writer.contains("pub(crate) enum WriteEndpoint"));
    for path in [
        "overall_video/create",
        "uni_promotion/ad/status/update",
        "uni_promotion/ad/roi2_goal/update",
    ] {
        assert!(writer.contains(path));
    }
    assert!(!writer.contains("pub fn post("));
    assert!(!writer.contains("pub fn request("));
}
#[test]
fn stale_completion_cannot_apply_its_effect() {
    let seq = LatestRead::default();
    let a = seq.begin("lookup");
    seq.begin("scan");
    let b = seq.begin("lookup");
    let old = seq.finish("lookup", a, || panic!("stale effect executed"));
    assert_eq!(
        serde_json::to_value(old).unwrap(),
        json!({"ok":true,"data":null,"stale":true,"query_seq":1})
    );
    let new = seq.finish("lookup", b, || BridgeReply::success(Value::Bool(true)));
    assert_eq!(serde_json::to_value(new).unwrap()["data"], true);
}
