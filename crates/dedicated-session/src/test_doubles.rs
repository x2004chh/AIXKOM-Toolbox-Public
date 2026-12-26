//! Shared fixture protocol. No native windows, browser storage, or network.
use crate::session::*;
use serde_json::{Value, json};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicU64, Ordering},
};
pub struct VirtualClock(AtomicU64);
impl Clock for VirtualClock {
    fn wall(&self) -> f64 {
        2_000_000_000.0
    }
    fn mono(&self) -> f64 {
        self.0.load(Ordering::SeqCst) as f64 / 1_000_000.0
    }
    fn sleep(&self, seconds: f64) {
        self.0
            .fetch_add((seconds * 1_000_000.0).round() as u64, Ordering::SeqCst);
        std::thread::yield_now();
    }
}
pub struct Fake {
    fixture: Value,
    urls: Mutex<std::collections::HashMap<String, String>>,
    pub calls: Mutex<Vec<Value>>,
    page: Mutex<usize>,
    scroll: Mutex<usize>,
    operations: Mutex<std::collections::HashMap<String, usize>>,
    plan_pid: Mutex<String>,
    draft_fields: Mutex<Value>,
    gate: (Mutex<bool>, std::sync::Condvar),
}
impl Fake {
    pub fn release(&self) {
        *self.gate.0.lock().unwrap() = true;
        self.gate.1.notify_all();
    }
}
impl Host for Fake {
    fn call(&self, method: &str, slot: &str, args: &Value) -> Result<Value> {
        self.calls.lock().unwrap().push(json!([
            method,
            slot,
            if method == "evaluate" {
                args["args"].clone()
            } else {
                args.clone()
            }
        ]));
        if self.fixture["failure"]["method"] == method {
            return Err(Error::new(
                self.fixture["failure"]["message"]
                    .as_str()
                    .unwrap_or("合成错误"),
                self.fixture["failure"]["code"].as_str().unwrap_or_default(),
                self.fixture["failure"]["kind"].as_str().unwrap_or_default(),
            ));
        }
        match method {
            "editor_handle" if slot == "business-editor" => Ok(json!(17003)),
            "navigate" => {
                if slot == "worker" {
                    self.plan_pid.lock().unwrap().clear();
                }
                let url = args.as_str().unwrap_or_default().to_owned();
                self.urls.lock().unwrap().insert(
                    slot.into(),
                    if url == "about:blank" {
                        url
                    } else {
                        self.fixture["redirect"].as_str().unwrap_or(&url).into()
                    },
                );
                Ok(Value::Null)
            }
            "url" => Ok(json!(
                self.urls
                    .lock()
                    .unwrap()
                    .get(slot)
                    .cloned()
                    .unwrap_or_default()
            )),
            "evaluate" => {
                let action = &args["args"];
                if args["function"].as_str() == Some(include_str!("evidence.js")) {
                    return Ok(
                        self.fixture["evidence"][action.as_str().unwrap_or_default()].clone(),
                    );
                }
                if action.is_object() {
                    let function = args["function"].as_str().unwrap_or_default();
                    let family = if function == include_str!("plans.js") {
                        "plans"
                    } else if function == include_str!("accounts.js") {
                        "accounts"
                    } else if function == include_str!("roi.js") {
                        "roi"
                    } else if function == include_str!("draft.js") {
                        "draft"
                    } else if function == include_str!("materials.js") {
                        "materials"
                    } else if function == include_str!("existing_editor.js") {
                        "editor"
                    } else {
                        "unknown"
                    };
                    let key = format!("{family}:{}", action["op"].as_str().unwrap_or_default());
                    if family == "plans" && self.fixture["plan_driver"].is_object() {
                        let driver = &self.fixture["plan_driver"];
                        let op = action["op"].as_str().unwrap_or_default();
                        let mut pid = self.plan_pid.lock().unwrap();
                        let controlled = match op {
                            "filter" => Some(
                                json!({"usable":true,"switchable":true,"mode":"商品","value":*pid,"busy":false,"applied":true,"fresh":true,"exact":true,"expanded":false}),
                            ),
                            "set_filter" => {
                                let value = action["pid"].as_str().unwrap_or_default();
                                if value.is_empty()
                                    && driver["restore_failure"] == true
                                    && !pid.is_empty()
                                {
                                    Some(json!({"error":"synthetic restore failure"}))
                                } else {
                                    *pid = value.into();
                                    Some(json!({"done":true}))
                                }
                            }
                            "result_scope" => Some(
                                json!({"bound":true,"busy":false,"scope":driver["index"]["scope"]}),
                            ),
                            "page" => {
                                Some(if pid.is_empty() || driver["unchanged_result"] == true {
                                    driver["index"].clone()
                                } else {
                                    driver["filtered"].clone()
                                })
                            }
                            _ => None,
                        };
                        if let Some(v) = controlled {
                            return Ok(v);
                        }
                    }
                    let values = &self.fixture["ops"][&key];
                    if let Some(values) = values.as_array().filter(|v| !v.is_empty()) {
                        let mut counts = self.operations.lock().unwrap();
                        let index = counts.entry(key).or_default();
                        let value = values[(*index).min(values.len() - 1)].clone();
                        *index += 1;
                        if family == "draft" && self.fixture["draft_driver"] == true {
                            if action["op"] == "field" && value["ok"] == true {
                                self.draft_fields.lock().unwrap()
                                    [action["key"].as_str().unwrap()] = action["val"].clone();
                            } else if action["op"] == "settings" || action["op"] == "ready" {
                                let mut value = value;
                                if let Some(fields) = self.draft_fields.lock().unwrap().as_object()
                                {
                                    for (key, field) in fields {
                                        value[key] = field.clone();
                                    }
                                }
                                return Ok(value);
                            }
                        }
                        if let Some(address) = value["navigate"].as_str() {
                            self.urls
                                .lock()
                                .unwrap()
                                .insert(slot.into(), address.into());
                        }
                        if let Some(e) = value.get("throw") {
                            let mut error = Error::new(
                                e["message"].as_str().unwrap_or_default(),
                                e["code"].as_str().unwrap_or_default(),
                                e["kind"].as_str().unwrap_or_default(),
                            );
                            error.executed = e["executed"].as_bool();
                            error.evidence =
                                Box::new(e.get("evidence").cloned().unwrap_or(Value::Null));
                            return Err(error);
                        }
                        return Ok(value.get("reply").cloned().unwrap_or(value));
                    }
                    return Err(Error::new(
                        format!("Missing fixture operation {key}"),
                        "",
                        "",
                    ));
                }
                let op = action.as_str().unwrap_or_default();
                let off = op.starts_with("stock:off:");
                let action = op.rsplit(':').next().unwrap_or_default();
                match action {
                    "select" | "reset" | "query" => {
                        if action == "reset" {
                            *self.page.lock().unwrap() = 0;
                        }
                        Ok(json!({"ok":true}))
                    }
                    "top" => {
                        *self.scroll.lock().unwrap() = 0;
                        Ok(json!({"ok":true}))
                    }
                    "next" => {
                        *self.page.lock().unwrap() += 1;
                        *self.scroll.lock().unwrap() = 0;
                        Ok(json!({"ok":true}))
                    }
                    "scroll" => {
                        *self.scroll.lock().unwrap() += 1;
                        Ok(json!({"ok":true}))
                    }
                    _ => {
                        let page = *self.page.lock().unwrap();
                        let scroll = *self.scroll.lock().unwrap();
                        let pages = if off { "offline_pages" } else { "pages" };
                        let mut snapshot = self.fixture[pages][page][scroll].clone();
                        if snapshot.is_null() {
                            snapshot = self.fixture[pages][page].clone();
                        }
                        Ok(snapshot)
                    }
                }
            }
            "show" | "hide" => Ok(Value::Null),
            _ => Err(Error::new("未知合成宿主操作。", "", "")),
        }
    }
    fn close(&self) {
        self.calls.lock().unwrap().push(json!(["close"]));
    }
}
pub fn fixture(config: Value) -> (Factory, Arc<dyn Clock>, Arc<Fake>) {
    let gated = config["resume_gate"] == true;
    let host = Arc::new(Fake {
        draft_fields: Mutex::new(json!({})),
        fixture: config,
        urls: Mutex::default(),
        calls: Mutex::default(),
        page: Mutex::new(0),
        scroll: Mutex::new(0),
        operations: Mutex::default(),
        plan_pid: Mutex::default(),
        gate: (Mutex::new(!gated), std::sync::Condvar::new()),
    });
    let factory_host = host.clone();
    let factory: Factory = Arc::new(move |root, _callback| {
        let mut gate = factory_host.gate.0.lock().unwrap();
        while !*gate {
            gate = factory_host.gate.1.wait(gate).unwrap();
        }
        drop(gate);
        std::fs::create_dir_all(root.join("webview"))
            .map_err(|_| Error::new("合成 profile 创建失败。", "", ""))?;
        Ok(factory_host.clone())
    });
    (factory, Arc::new(VirtualClock(AtomicU64::new(0))), host)
}
