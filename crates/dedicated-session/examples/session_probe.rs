use aixkom_dedicated_session::{session::Session, test_doubles::fixture};
use serde_json::{Value, json};
use std::{io::Read, path::PathBuf};
fn main() {
    let root = PathBuf::from(std::env::args_os().nth(1).expect("temporary root"));
    std::fs::create_dir_all(&root).unwrap();
    let mut raw = String::new();
    std::io::stdin().read_to_string(&mut raw).unwrap();
    let input: Value = serde_json::from_str(&raw).unwrap();
    if let Some(initial) = input.get("initial") {
        std::fs::write(
            root.join("verified.json"),
            serde_json::to_vec(initial).unwrap(),
        )
        .unwrap();
    }
    let (factory, clock, host) = fixture(input.clone());
    let session = Session::new(root.clone(), factory, clock);
    let mut replies = Vec::new();
    for step in input["actions"].as_array().unwrap() {
        let action = step["action"].as_str().unwrap();
        let kind = step["kind"].as_str().unwrap_or("qianchuan");
        let result = match action {
            "status" => session.status(kind),
            "login" | "view" => session.view(kind),
            "finish" => session.finish(kind),
            "resume" => session.resume(step["hint"].as_str().unwrap_or_default()),
            "catalog" => session.catalog(),
            "drain" => {
                session.wait_checks();
                session.status(kind)
            }
            _ => Err(aixkom_dedicated_session::session::Error::new(
                "请选择打开登录页或完成登录。",
                "",
                "",
            )),
        };
        replies.push(match result {
            Ok(data) => json!({"ok":true,"data":data}),
            Err(error) => {
                json!({"ok":false,"error":error.message,"code":error.code,"kind":error.kind})
            }
        });
        if action == "resume" {
            host.release();
        }
    }
    let saved = std::fs::read(root.join("verified.json"))
        .ok()
        .and_then(|b| serde_json::from_slice::<Value>(&b).ok());
    println!(
        "{}",
        json!({"replies":replies,"saved":saved,"calls":*host.calls.lock().unwrap()})
    );
    session.close();
}
