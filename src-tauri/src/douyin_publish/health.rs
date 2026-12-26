//! Snapshot of a read-only creator identity check, never a publish authorization.
use super::*;
use chrono::NaiveDateTime;
const FRESH: i64 = 15;

pub(super) fn failure(error: &str) -> String {
    let state = match error {
        "需要登录" => "需要登录",
        "需要验证" => "需要验证",
        "账号不符" | "登录账号不符" => "账号不符",
        s if s.contains("交给你操作") => "浏览器等待处理",
        "暂未识别" | "尚未识别抖音号" | "当前账号未核实" => "未读到抖音号",
        _ => "未能连接创作者中心",
    };
    format!("未连接 · {state}")
}
impl App {
    pub(super) fn record_health(&mut self, k: &str, status: String, now: NaiveDateTime) {
        if let Some(i) = self.d.accounts.iter().position(|a| cart_scan::key(a) == k) {
            self.status.resize(self.d.accounts.len(), String::new());
            self.status[i] = status;
            self.health_times.insert(k.to_owned(), now);
        }
    }
    pub(super) fn next_health_change(&self, now: NaiveDateTime) -> Option<NaiveDateTime> {
        self.health_times
            .values()
            .map(|t| *t + Duration::minutes(FRESH))
            .filter(|t| *t > now)
            .min()
    }
    pub(super) fn health(&self, i: usize, now: NaiveDateTime) -> (bool, &str, String) {
        let k = cart_scan::key(&self.d.accounts[i]);
        let status = self.status.get(i).map(String::as_str).unwrap_or_default();
        let at = self.health_times.get(&k);
        let date = at
            .map(|t| t.format("%m-%d %H:%M").to_string())
            .unwrap_or_default();
        let label = if !at.is_some_and(|t| now >= *t && now - *t < Duration::minutes(FRESH)) {
            if at.is_some() {
                "状态待更新"
            } else {
                "待检查"
            }
        } else if status.is_empty() {
            "暂未核实"
        } else if let Some(reason) = status.strip_prefix("未连接 · ") {
            reason
        } else if status.starts_with("未连接") {
            "暂未核实"
        } else {
            return (true, "在线", date);
        };
        (false, label, date)
    }
    pub(super) fn account_health_action(&mut self, op: &str, arg: &str, p: Proxy) -> R<()> {
        let i = arg.parse::<usize>().map_err(|_| "请指定账号")?;
        let a = self.d.accounts.get(i).ok_or("账号不存在")?;
        if self.page != 3 || !self.modal.is_empty() {
            return Err("请回到账号管理".into());
        }
        if self.syncing.is_some()
            || self.dispatching.is_some()
            || self.waiting_scan(i)
            || self
                .armed
                .values()
                .any(|t| t.at <= overnight::clock() + Duration::minutes(3))
        {
            return Err("账号正在使用或即将提交，请稍后再检查".into());
        }
        if op == "creatorlogin" {
            if !onboarding::existing()?.contains(&a.profile) {
                return Err("未找到原独立配置，已保留绑定".into());
            }
            onboarding::launch_window(&format!("Profile {}", a.profile), false)?;
            self.msg = format!(
                "已打开原配置。请确认抖音号为 {}，完成后点「检查登录」。",
                a.handle
            );
        } else {
            self.scan_cart(p, vec![i]);
        }
        Ok(())
    }
}

#[test]
fn cannot_reuse_a_stale_or_wrong_profile_check() {
    let mut a = App::default();
    let k = cart_scan::key(&a.d.accounts[0]);
    let t = overnight::clock();
    assert!(!a.health(0, t).0);
    a.record_health(&k, "昵称".into(), t);
    assert!(a.health(0, t).0);
    assert!(!a.health(1, t).0);
    assert!(!a.health(0, t + Duration::minutes(15)).0);
    for state in ["需要登录", "账号不符", "需要验证", "暂未识别", "timeout"] {
        a.record_health(&k, failure(state), t);
        let (ok, label, _) = a.health(0, t);
        assert!(!ok);
        assert_eq!(state == "需要登录", label == "需要登录");
    }
    a.d.accounts[0].profile += 100;
    a.record_health(&k, "旧账号".into(), t);
    assert!(!a.health(0, t).0);
}
