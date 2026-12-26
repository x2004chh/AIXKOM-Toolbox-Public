//! Ego Lite merchant reader. One serial round per profile. No video or product writes.
use super::stock::Report;
use super::*;
pub(super) const EXPIRED: &str = "抖店登录已过期，请在 Ego Lite 重新登录";
pub(super) type Outcome = Result<(String, String, Report), String>;
pub(super) fn valid_profile(id: &str) -> bool {
    id == "Default"
        || id
            .strip_prefix("Profile ")
            .and_then(|n| n.parse::<usize>().ok())
            .is_some_and(|n| (1..=9999).contains(&n) && format!("Profile {n}") == id)
}
impl Db {
    pub(super) fn shop_choices(&self, _i: usize) -> R<Vec<String>> {
        let names = if cfg!(feature = "test-doubles") {
            vec![
                "Default".into(),
                "Profile 1".into(),
                "Profile 2".into(),
                "Profile 7".into(),
            ]
        } else {
            services::profile_ids()?
        };
        Ok(names
            .into_iter()
            .filter(|p| {
                valid_profile(p)
                    && !self
                        .pending_login
                        .as_ref()
                        .is_some_and(|v| format!("Profile {}", v.profile) == *p)
            })
            .collect())
    }
    pub(super) fn new_profile(&self) -> R<String> {
        let root = if cfg!(feature = "test-doubles") {
            None
        } else {
            Some(onboarding::profile_root()?)
        };
        Ok(format!(
            "Profile {}",
            onboarding::allocate(self, &onboarding::existing()?, root.as_deref())?
        ))
    }
}
#[derive(Serialize, Clone)]
pub(super) struct Target {
    pub index: usize,
    pub id: String,
    pub name: String,
    pub ids: BTreeSet<String>,
}
pub(super) struct Round {
    pub results: Vec<(usize, Outcome)>,
    pub returned: Option<String>,
}
static IN_PROGRESS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
pub(crate) fn active() -> bool {
    IN_PROGRESS.load(std::sync::atomic::Ordering::Acquire)
}
pub(super) fn fetch(profile: String, targets: Vec<Target>, binding: bool) -> Round {
    IN_PROGRESS.store(true, std::sync::atomic::Ordering::Release);
    let response =
        std::panic::catch_unwind(|| visit(&profile, &targets, binding).map_err(|e| e.to_string()))
            .unwrap_or_else(|_| Err("同步中断，请检查原店".into()));
    IN_PROGRESS.store(false, std::sync::atomic::Ordering::Release);
    unpack(response, &targets, binding)
}
pub(super) fn unpack(response: Result<Value, String>, targets: &[Target], binding: bool) -> Round {
    let mut returned = None;
    let results = targets
        .iter()
        .map(|t| {
            let outcome = response.as_ref().map_err(Clone::clone).and_then(|v| {
                if binding || v.get("error").is_some() {
                    return decode(v, &t.id);
                }
                if v["restored"] != true || text(&v["original"], "id").is_empty() {
                    return Err("未确认切回原店，请打开抖店检查".into());
                }
                returned = Some(text(&v["original"], "name"));
                let entries = v["entries"].as_array().ok_or("未收到分店核对结果")?;
                let mut matches = entries
                    .iter()
                    .filter(|x| x["index"].as_u64() == Some(t.index as u64));
                let hit = matches.next().ok_or("本轮未核对该店，将重试")?;
                if matches.next().is_some() {
                    return Err("店铺结果重复，已跳过".into());
                }
                decode(&hit["result"], &t.id)
            });
            (t.index, outcome)
        })
        .collect();
    Round { results, returned }
}
pub(super) fn decode(v: &Value, expected: &str) -> Outcome {
    if let Some(code) = v["error"].as_str() {
        return Err(match code {
            "expired" => EXPIRED,
            "verify" => "请在 Ego Lite 完成验证或选择对应店铺",
            "chooser" => "未找到唯一的目标店铺，请检查店名及权限",
            "timeout" => "读取超时，已停止本轮切店",
            "restore" => "未确认切回原店，请检查 Ego Lite。下次同步会先恢复原店",
            "wrong" => "店铺 ID 或名称与绑定不一致，未更新",
            "identity" => "未识别到唯一的店铺名称和 ID，请确认配置已进入抖店商品管理",
            "partial" | "layout" => "商品列表未读全，请在抖店检查页面后重试",
            _ => "无法连接抖店，请检查 Ego Lite 或网络",
        }
        .into());
    }
    let id = text(&v["shop"], "id");
    let name = text(&v["shop"], "name");
    if id.starts_with('0')
        || !(4..=20).contains(&id.len())
        || !id.bytes().all(|b| b.is_ascii_digit())
        || name.is_empty()
        || name.chars().count() > 64
        || name.chars().any(char::is_control)
    {
        return Err("未识别到完整的店铺名称和 ID".into());
    }
    if !expected.is_empty() && expected != id {
        return Err("店铺 ID 不匹配，已保留原绑定".into());
    }
    let mut report = Report::new();
    stock::merge(&mut report, &v["on"], true).map_err(|e| e.to_string())?;
    if !v["off"].is_null() {
        stock::merge(&mut report, &v["off"], false).map_err(|e| e.to_string())?;
    }
    Ok((id, name, report))
}
#[cfg(feature = "test-doubles")]
fn visit(_: &str, targets: &[Target], binding: bool) -> R<Value> {
    let get = |i: usize| -> R<Value> {
        Ok(serde_json::from_slice(&fs::read(
            home().join(format!("merchant-{i}.json")),
        )?)?)
    };
    if binding {
        return get(targets[0].index);
    }
    let entries:Vec<_>=targets.iter().map(|t|json!({"index":t.index,"result":get(t.index).unwrap_or_else(|_|json!({"error":"unavailable"}))})).collect();
    Ok(json!({"entries":entries,"original":{"id":"600001","name":"起始店"},"restored":true}))
}
#[cfg(not(feature = "test-doubles"))]
fn visit(profile: &str, targets: &[Target], binding: bool) -> R<Value> {
    if !valid_profile(profile) || targets.is_empty() {
        return Err("无效的抖店同步配置".into());
    }
    let first = &targets[0];
    if !services::profile_ids()?.iter().any(|p| p == profile) {
        return Err("未找到绑定的 Ego Lite 配置，请检查浏览器后重新关联".into());
    }
    let exe = services::cli()?;
    let dir = tempfile::tempdir_in(home())?;
    let action=if binding {"绑定抖店"} else {"同步商品"};
    let name = format!("{action}·{}·{}店·{}-{}",services::space_label(&first.name),targets.len(),
        profile.replace("Profile ","P"),&uuid::Uuid::new_v4().simple().to_string()[..12]);
    let run = |file: &str, script: &str, limit| -> R<String> {
        let path = dir.path().join(file);
        fs::write(&path, script)?;
        let url = reqwest::Url::from_file_path(path)
            .map_err(|_| "临时目录无效")?
            .to_string()
            .replace('\'', "%27");
        services::exec(
            &exe,
            &["nodejs", "-e", &format!("await import('{url}')")],
            limit,
        )
    };
    let output_path = dir.path().join("goods.json");
    let header = format!(
        "const taskName='{name}',profile={},expected={},ids={},outputPath={},targets={},journal={};\n",
        json!(profile),
        json!(first.id),
        json!(first.ids),
        json!(output_path),
        if binding { json!([]) } else { json!(targets) },
        json!(home().join(format!("shop-restore-{profile}.json")))
    );
    let script = header
        + &include_str!("merchant.inc").replace(
            "/*CATALOG*/",
            include_str!("../../../crates/dedicated-session/src/catalog.js"),
        );
    let output = run("shop.mjs", &script, 1320)?;
    if output.contains("user_control") {
        return Err("请先在 Ego Lite 完成人工验证，再点立即同步".into());
    }
    let v: Value = output
        .lines()
        .find_map(|s| {
            s.strip_prefix("AIX_SHOP=")
                .and_then(|v| serde_json::from_str(v).ok())
        })
        .ok_or("未收到抖店读取结果，请稍后重试")?;
    if output.contains(" ready:") {
        let _ = run(
            "finish.mjs",
            &(format!("const taskName={}, keepDraft=false;\n",json!(name))+include_str!("finish.inc")),
            15,
        );
    }
    if v["saved"] == true {
        return Ok(serde_json::from_slice(&fs::read(output_path)?)?);
    }
    Ok(v)
}
