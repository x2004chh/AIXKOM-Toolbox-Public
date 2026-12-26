fn main() {
    tauri_build::try_build(tauri_build::Attributes::new().app_manifest(
        tauri_build::AppManifest::new().commands(&[
            "ping",
            "app_info",
            "bridge_call",
            "bridge_snapshot",
            "shutdown_confirm",
            "liveclip_authorization",
            "liveclip_douyin",
            "liveclip_drop_media",
            "liveclip_quick_cut",
            "liveclip_task_history",
            "liveclip_ai",
            "douyin_publish",
            "record_center",
            "liveclip_force_exit",
        ]),
    ))
    .expect("Tauri build configuration");
}
