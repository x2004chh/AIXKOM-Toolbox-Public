//! Optional Rust CUDA worker. Pin the worker and its complete native runtime as one unit.
use std::{
    path::{Path, PathBuf},
    sync::OnceLock,
};
pub(super) const TREE: &str = "bd9459952bf2814b0c73ce1fa555e62e1ad635597be553266681845fbee394b3";
pub(super) fn verified(worker: &Path) -> Option<PathBuf> {
    static VERIFIED: OnceLock<Option<PathBuf>> = OnceLock::new();
    let dir = worker.parent()?.parent()?.join("gpu");
    let exe = dir.join("liveclip-cuda-worker.exe");
    if !exe.is_file() {
        return None;
    }
    VERIFIED
        .get_or_init(|| {
            (crate::douyin::bundled_tree_digest(&dir).ok()?.as_str() == TREE).then(|| exe.clone())
        })
        .as_ref()
        .filter(|p| **p == exe)
        .cloned()
}
