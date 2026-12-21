use crate::session::Session;
use aixkom_grade_core::{current, normalize, number};
use serde_json::Value;
use std::{
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, AtomicU64, Ordering},
    time::Duration,
};
use tokio::{sync::Mutex, time::timeout};

struct Channel {
    dir: PathBuf,
    proxy: u32,
    session: Mutex<Option<Session>>,
}

impl Channel {
    fn new(dir: PathBuf, proxy: u32) -> Self {
        Self {
            dir,
            proxy,
            session: Mutex::default(),
        }
    }
    async fn clear(slot: &mut Option<Session>) -> Result<(), String> {
        if let Some(session) = slot.take() {
            session.close().await?;
        }
        Ok(())
    }
}

pub struct GradeService {
    exe: PathBuf,
    prefix: Vec<std::ffi::OsString>,
    draft: Channel,
    full: Channel,
    generation: AtomicU64,
    closed: AtomicBool,
}

enum Operation<'a> {
    Preview {
        edge: u32,
        hq: bool,
        generation: u64,
    },
    Export(&'a Path),
}

impl GradeService {
    pub fn new(exe: PathBuf, dir: PathBuf) -> Self {
        Self {
            exe,
            prefix: Vec::new(),
            draft: Channel::new(dir.join("preview"), 1152),
            full: Channel::new(dir.join("export"), 0),
            generation: AtomicU64::default(),
            closed: AtomicBool::default(),
        }
    }

    #[cfg(feature = "test-doubles")]
    pub fn with_script(mut self, script: PathBuf) -> Self {
        self.prefix = vec!["-B".into(), script.into_os_string()];
        self
    }

    pub async fn preview(
        &self,
        path: &Path,
        settings: &Value,
        edge: &Value,
        hq: bool,
        cancelled: impl Fn() -> bool,
    ) -> Result<Option<String>, String> {
        let generation = self.generation.fetch_add(1, Ordering::SeqCst) + 1;
        let edge = number("预览长边", edge, 32.0, 4096.0)?
            .as_f64()
            .ok_or("预览长边无效。")? as u32;
        let channel = if hq { &self.full } else { &self.draft };
        self.run(
            channel,
            path,
            settings,
            Operation::Preview {
                edge,
                hq,
                generation,
            },
            cancelled,
        )
        .await
    }

    pub async fn export(
        &self,
        path: &Path,
        settings: &Value,
        dest: &Path,
        cancelled: impl Fn() -> bool,
    ) -> Result<(), String> {
        let parent = dest.parent().ok_or("需要单独的 PNG 输出路径。")?;
        if !dest
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("png"))
            || path == dest
            || dest
                .canonicalize()
                .ok()
                .is_some_and(|d| path.canonicalize().ok() == Some(d))
        {
            return Err("需要单独的 PNG 输出路径。".into());
        }
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        let tmp = tempfile::tempdir_in(parent).map_err(|e| e.to_string())?;
        let staged = tmp.path().join("master.png");
        self.run(
            &self.full,
            path,
            settings,
            Operation::Export(&staged),
            &cancelled,
        )
        .await?;
        if !crate::master::valid_png(&staged, crate::pixels::display_size(path)?) {
            return Err("调色母版未保留原图尺寸。".into());
        }
        if cancelled() || self.closed.load(Ordering::Acquire) {
            return Err("调色服务已关闭。".into());
        }
        std::fs::rename(staged, dest).map_err(|e| e.to_string())
    }

    async fn run(
        &self,
        channel: &Channel,
        path: &Path,
        settings: &Value,
        op: Operation<'_>,
        cancelled: impl Fn() -> bool,
    ) -> Result<Option<String>, String> {
        let settings = normalize(settings)?;
        let mut slot = channel.session.lock().await;
        let stopped = || self.closed.load(Ordering::Acquire) || cancelled();
        if stopped() {
            return Err("调色服务已关闭。".into());
        }
        let latest = || match op {
            Operation::Preview { generation, .. } => {
                current(generation, self.generation.load(Ordering::SeqCst))
            }
            _ => true,
        };
        if !latest() {
            return Ok(None);
        }
        let result = {
            let work = async {
                let meta = std::fs::metadata(path).map_err(|_| "原图已移除或移动，请重新导入。")?;
                let stamp = (meta.modified().map_err(|e| e.to_string())?, meta.len());
                if slot.as_ref().is_some_and(|s| s.invalidate(path, stamp)) {
                    Channel::clear(&mut slot).await?;
                }
                if slot.is_none() {
                    if !self.exe.is_file() {
                        return Err("缺少 LightCraft 调色引擎，请重新解压完整工具箱。".into());
                    }
                    *slot = Some(Session::open(&self.exe, &self.prefix, &channel.dir).await?);
                }
                let session = slot.as_mut().ok_or("调色服务已关闭。")?;
                session.select(path, stamp, channel.proxy).await?;
                session.apply(&settings).await?;
                match op {
                    Operation::Preview { edge, hq, .. } => {
                        session.preview(edge, hq).await.map(Some)
                    }
                    Operation::Export(dest) => session.export(dest).await.map(|()| None),
                }
            };
            tokio::pin!(work);
            loop {
                if let Ok(result) = timeout(Duration::from_millis(50), &mut work).await {
                    break result;
                }
                if stopped() {
                    break Err("调色服务已关闭。".into());
                }
            }
        };
        if result.is_err() {
            Channel::clear(&mut slot).await?;
        }
        if !latest() {
            return Ok(None);
        }
        result
    }

    pub async fn close(&self) -> Result<(), String> {
        self.closed.store(true, Ordering::Release);
        let draft = Channel::clear(&mut *self.draft.session.lock().await).await;
        let full = Channel::clear(&mut *self.full.session.lock().await).await;
        draft.and(full)
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use crate::tests::{Fake, runtime};
    use base64::{Engine, engine::general_purpose::STANDARD};
    use serde_json::json;
    use std::fs;

    #[test]
    fn preview_session_restarts_after_source_changes_and_engine_exits() {
        runtime().block_on(async {
            let fake = Fake::new();
            let dir = fake.root.path().join("preview");
            fs::create_dir(&dir).unwrap();
            let path = fake.root.path().join("source.png");
            image::RgbImage::new(32, 32).save(&path).unwrap();
            let encoded = STANDARD.encode(fs::read(&path).unwrap());
            fs::write(dir.join("preview.base64"), &encoded).unwrap();
            let mut service = GradeService::new(fake.exe, fake.root.path().to_owned());
            service.prefix = fake.args;
            let preview = || async {
                service
                    .preview(&path, &json!({}), &json!(64), false, || false)
                    .await
            };
            let count_starts = || {
                fs::read_to_string(dir.join("fake-pids.txt"))
                    .unwrap()
                    .lines()
                    .count()
            };
            let scratch_count = || {
                fs::read_dir(&dir)
                    .unwrap()
                    .filter(|entry| entry.as_ref().unwrap().file_type().unwrap().is_dir())
                    .count()
            };
            let first = preview().await;
            let cached = preview().await;
            let reused = count_starts();
            // Change length explicitly so the cache invalidates even on coarse timestamp filesystems.
            let mut bytes = fs::read(&path).unwrap();
            bytes.extend_from_slice(b"stamp");
            fs::write(&path, bytes).unwrap();
            let changed = preview().await;
            let restarted = count_starts();
            fs::write(dir.join("exit-on-preview"), []).unwrap();
            let failed = preview().await;
            let cleaned = service.draft.session.lock().await.is_none() && scratch_count() == 0;
            let recovered = preview().await;
            let recovered_starts = count_starts();
            service.close().await.unwrap();
            assert_eq!(scratch_count(), 0);
            let expected = Some(format!("data:image/png;base64,{encoded}"));
            for result in [first, cached, changed, recovered] {
                assert_eq!(result.unwrap(), expected);
            }
            assert!(failed.unwrap_err().contains("引擎已退出"));
            assert!(cleaned);
            assert_eq!((reused, restarted, recovered_starts), (1, 2, 3));
        });
    }
}
