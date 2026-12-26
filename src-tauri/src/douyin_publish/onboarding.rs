//! User-initiated, isolated login. Never write browser files or accept a URL from the UI.
use super::*;
use std::os::windows::process::CommandExt;
use std::process::{Command, Stdio};
const HOME: &str = "https://creator.douyin.com/creator-micro/home";

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(super) struct Pending {
    pub(super) profile: usize,
    pub(super) shop: usize,
}

pub(super) fn existing() -> R<BTreeSet<usize>> {
    if cfg!(feature = "test-doubles") {
        return Ok([1, 2, 7].into_iter().collect());
    }
    let names = services::profile_ids()?;
    Ok(names
        .iter()
        .filter_map(|s| {
            s.strip_prefix("Profile ")?
                .parse::<usize>()
                .ok()
                .filter(|i| *i > 0)
        })
        .collect())
}
pub(super) fn profile_root() -> R<PathBuf> {
    let path = PathBuf::from(std::env::var_os("LOCALAPPDATA").ok_or("未找到浏览器配置目录")?)
        .join("Citro Labs/ego lite/User Data");
    if !path.is_dir() {
        return Err("请先在本机启动一次 Ego Lite".into());
    }
    Ok(path)
}
pub(super) fn allocate(d: &Db, live: &BTreeSet<usize>, root: Option<&Path>) -> R<usize> {
    for i in 1..=9999 {
        if d.shop_profile_used(&format!("Profile {i}"), None)
            || live.contains(&i)
            || d.accounts.iter().any(|a| a.profile == i)
            || d.pending_login.as_ref().is_some_and(|p| p.profile == i)
        {
            continue;
        }
        if let Some(root) = root {
            match fs::symlink_metadata(root.join(format!("Profile {i}"))) {
                Ok(_) => continue,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(_) => return Err("无法核对已有配置，未打开登录窗口".into()),
            }
        }
        return Ok(i);
    }
    Err("没有可用的独立配置编号".into())
}
fn launch(profile: usize) -> R<()> {
    launch_window(&format!("Profile {profile}"), false)
}
pub(super) fn launch_window(profile: &str, merchant: bool) -> R<()> {
    if !super::merchant::valid_profile(profile) {
        return Err("无效的浏览器配置".into());
    }
    if cfg!(feature = "test-doubles") {
        return Ok(());
    }
    let path = services::cli()?.canonicalize()?;
    let browser = path
        .ancestors()
        .nth(2)
        .ok_or("未找到 Ego Lite 安装位置")?
        .join("ego.exe");
    if !browser.is_file() {
        return Err("未找到 Ego Lite 主程序，请检查安装".into());
    }
    Command::new(browser)
        .arg(format!("--profile-directory={profile}"))
        .arg("--new-window")
        .arg(if merchant {
            "https://fxg.jinritemai.com/ffa/g/list"
        } else {
            HOME
        })
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(0x08000000)
        .spawn()
        .map_err(|_| "无法打开登录窗口，请检查 Ego Lite 安装后重试")?;
    Ok(())
}
fn bind(db: &mut Db, profile: usize, handle: String, nickname: String) -> R<()> {
    let pending = db
        .pending_login
        .as_ref()
        .filter(|p| p.profile == profile)
        .ok_or("本次登录已失效，请重新添加")?;
    if !valid_handle(&handle) || nickname.trim().is_empty() || nickname.chars().count() > 60 {
        return Err("还没读到完整的账号信息，请登录后重试".into());
    }
    if db
        .accounts
        .iter()
        .any(|a| a.handle.eq_ignore_ascii_case(&handle) || a.profile == profile)
    {
        return Err(
            "这个账号或浏览器配置已绑定，原绑定保持不变。请在新窗口登录其他账号或取消添加。".into(),
        );
    }
    db.accounts.push(Account {
        quota: Default::default(),
        profile,
        shop: pending.shop,
        handle,
        nickname,
        ..account_defaults(0)
    });
    db.targets.push(db.targets.is_empty());
    db.pending_login = None;
    Ok(())
}
impl App {
    pub(super) fn account_action(&mut self, op: &str, v: &Value, p: Proxy) -> R<()> {
        if self.page != 3 || !self.modal.is_empty() {
            return Err("请在账号管理页操作".into());
        }
        if op == "cancellogin" {
            let mut d = self.d.clone();
            d.pending_login = None;
            d.save()?;
            self.d = d;
            self.available_profiles = None;
            self.msg = "已取消添加。浏览器配置和登录状态已保留，可从已有配置继续。".into();
            return Ok(());
        }
        if let Some(pending) = self.d.pending_login.clone() {
            let profile = pending.profile;
            match op {
                "reopenlogin" => {
                    launch(profile)?;
                    self.msg = "请在新窗口登录抖音创作者中心。".into();
                }
                "checklogin" => {
                    self.busy = true;
                    self.msg = "正在核对新窗口的账号信息…".into();
                    std::thread::spawn(move || {
                        let result = if cfg!(feature = "test-doubles") {
                            Ok((format!("test_{profile}"), "隔离账号".into()))
                        } else {
                            services::identify(profile).map_err(|e| {
                                format!("未完成绑定，请确认已登录创作者中心并完成验证后重试。{e}")
                            })
                        };
                        let _ = p.send_event(Msg::Identified(profile, result));
                    });
                }
                _ => return Err("已有待登录的窗口，请完成或取消后再添加".into()),
            }
            return Ok(());
        }
        if !matches!(op, "addaccount" | "profiles" | "bindprofile") {
            return Err("请先点击添加账号".into());
        }
        if text(v, "platform") != "douyin" {
            return Err("请选择已支持的发布平台".into());
        }
        let shop = number(v, "shop").map_err(|_| "请选择默认店铺")?;
        if shop >= self.d.shops.len() {
            return Err("请选择有效店铺".into());
        }
        let live = existing()?;
        let available: Vec<_> = live
            .iter()
            .copied()
            .filter(|i| {
                !self.d.shop_profile_used(&format!("Profile {i}"), None)
                    && !self.d.accounts.iter().any(|a| a.profile == *i)
            })
            .collect();
        let profile = match op {
            "profiles" => {
                self.available_profiles = Some(available);
                return Ok(());
            }
            "bindprofile" => {
                let i = number(v, "existing").map_err(|_| "请选择已有配置")?;
                if !available.contains(&i)
                    || !self
                        .available_profiles
                        .as_ref()
                        .is_some_and(|a| a.contains(&i))
                {
                    return Err("配置已变更，请刷新后选择".into());
                }
                i
            }
            _ => {
                let root = if cfg!(feature = "test-doubles") {
                    None
                } else {
                    Some(profile_root()?)
                };
                allocate(&self.d, &live, root.as_deref())?
            }
        };
        let mut d = self.d.clone();
        d.pending_login = Some(Pending { profile, shop });
        d.save()?;
        self.d = d;
        self.available_profiles = None;
        self.msg = match launch(profile) {
            Ok(()) => "请在 Ego Lite 完成扫码或验证，再回来识别账号。".into(),
            Err(e) => e.to_string(),
        };
        Ok(())
    }
    pub(super) fn finish_login(
        &mut self,
        profile: usize,
        handle: String,
        nickname: String,
    ) -> R<String> {
        let mut d = self.d.clone();
        bind(&mut d, profile, handle, nickname.clone())?;
        d.save()?;
        self.d = d;
        self.status.resize(self.d.accounts.len() - 1, String::new());
        self.refresh_portraits();
        self.status.push(nickname.clone());
        self.health_times.insert(cart_scan::key(self.d.accounts.last().unwrap()),overnight::clock());
        Ok(format!(
            "已添加「{nickname}」。需要发布到这个账号时，在工作台勾选即可。"
        ))
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn never_reuse_profiles() {
        let temp = tempfile::tempdir().unwrap();
        fs::create_dir(temp.path().join("Profile 4")).unwrap();
        let d = Db::default();
        assert_eq!(
            allocate(&d, &[3, 6].into_iter().collect(), Some(temp.path())).unwrap(),
            5
        );
    }
    #[test]
    fn first_verified_account_becomes_target(){
        let mut d=Db::default();d.accounts.clear();d.targets.clear();
        d.pending_login=Some(Pending{profile:5,shop:0});
        bind(&mut d,5,"first".into(),"第一号".into()).unwrap();
        assert_eq!(d.targets,[true]);
        assert_eq!(d.accounts[0].profile,5);
    }
    #[test]
    fn only_bind_matching_verified_new_identity() {
        let mut d = Db::default();
        d.pending_login = Some(Pending {
            profile: 4,
            shop: 1,
        });
        for (id, name) in [(3, "new"), (4, IDS[1]), (4, ""), (4, "two words")] {
            assert!(bind(&mut d, id, name.into(), "同名".into()).is_err());
            assert_eq!(d.accounts.len(), 2);
        }
        bind(&mut d, 4, "new".into(), "昵称".into()).unwrap();
        assert_eq!(d.accounts[2].shop, 1);
        assert_eq!(d.targets, [true, false, false]);
        assert!(d.pending_login.is_none());
    }
}
