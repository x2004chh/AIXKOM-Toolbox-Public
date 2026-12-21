use super::*;
use crate::test_doubles::fixture;
fn execute(c: &Value) -> Value {
    let temp = tempfile::tempdir().unwrap();
    std::fs::write(
        temp.path().join("verified.json"),
        br#"{"account_id":"100001","verified_at":{"qianchuan":2000000000}}"#,
    )
    .unwrap();
    let (factory, clock, fake) = fixture(c["fixture"].clone());
    let session = Session::new(temp.path().into(), factory, clock);
    let result = session.with_receipts(|v| {
        if c["op"] == "pause" {
            v.pause(&c["rec"], "200001", true).map(|_| Value::Null)
        } else {
            v.locate(&c["rec"])
        }
    });
    session.close();
    let reply = match result {
        Ok(v) => json!({"ok":true,"data":v}),
        Err(e) => json!({"ok":false,"error":e.message,"code":e.code,"kind":e.kind}),
    };
    json!({"reply":reply,"calls":fake.calls.lock().unwrap().clone()})
}
#[test]
#[ignore = "offline HostFactory differential probe, explicitly invoked by page_compare.py"]
fn r17a_page_probe() {
    let path = std::path::PathBuf::from(std::env::var_os("R17A_PAGES").unwrap());
    let cases: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    let values: Vec<_> = cases
        .as_array()
        .unwrap()
        .iter()
        .map(|c| execute(&c["case"]))
        .collect();
    std::fs::write(
        path.with_extension("rust.json"),
        serde_json::to_vec_pretty(&values).unwrap(),
    )
    .unwrap();
}

#[test]
fn original_receipt_page_operations_and_guard_traces() {
    fn canonical(v: &mut Value, tokens: &mut Vec<String>) {
        match v {
            Value::Array(a) => {
                for v in a {
                    canonical(v, tokens)
                }
            }
            Value::Object(o) => {
                for (k, v) in o {
                    if k == "token" && v.is_string() {
                        let token = v.as_str().unwrap().to_owned();
                        let i = if let Some(i) = tokens.iter().position(|s| s == &token) {
                            i
                        } else {
                            tokens.push(token);
                            tokens.len() - 1
                        };
                        *v = json!(format!("TOKEN{i}"));
                    } else {
                        canonical(v, tokens)
                    }
                }
            }
            _ => {}
        }
    }
    let rows: Value =
        serde_json::from_str(include_str!("../../../migration/r17/a/page-cases.json")).unwrap();
    for r in rows.as_array().unwrap() {
        let mut actual = execute(&r["case"]);
        let mut expected = r["expected"].clone();
        canonical(&mut actual, &mut vec![]);
        canonical(&mut expected, &mut vec![]);
        assert_eq!(actual, expected, "{}", r["case"]["name"]);
    }
}
#[test]
#[ignore = "native private-profile audit, run only with the R15a offline harness"]
fn r17a_native_receipt_probe() {
    let root = std::path::PathBuf::from(std::env::var_os("R17A_NATIVE_ROOT").unwrap());
    let proxy = std::env::var("R15A_AUDIT_PROXY_PORT")
        .unwrap()
        .parse()
        .unwrap();
    let port = std::env::var("R15A_FIXTURE_PORT").unwrap().parse().unwrap();
    let result=crate::offline::probe_with(&root,proxy,port,|session|{
        session.finish("qianchuan")?;
        let record=json!({"account":"100001","product":"100002","name":"named","authors":["sample_a"],"plan":"200001","named":true});
        let result=session.with_receipts(|view|{
            let before=view.locate(&record)?;
            view.pause(&record,"200001",true)?;
            let after=view.locate(&record)?;
            if after["state"]!="paused" {return Err(err("native pause result missing"));}
            Ok(json!({"before":before,"after":after}))
        })?;
        Ok(result)
    }).unwrap();
    println!("{result}");
}
