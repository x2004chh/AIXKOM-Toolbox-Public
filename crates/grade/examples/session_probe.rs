//! Verify the user-facing service on a clean ICC-tagged source and a rotated transparent source.
use aixkom_grade::GradeService;
use serde_json::json;
use std::path::PathBuf;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = std::env::args_os().skip(1).map(PathBuf::from).collect();
    let [exe, root] = args.as_slice() else {
        return Err("usage: session_probe CLI TEMP".into());
    };
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(async {
            let service = GradeService::new(exe.clone(), root.join("config"));
            let source = root.join("source.png");
            let result = async {
                let frame = service
                    .preview(&source, &json!({}), &json!(96), true, || false)
                    .await?
                    .ok_or("missing HQ preview")?;
                std::fs::write(root.join("settled.txt"), frame)?;
                service
                    .export(
                        &source,
                        &json!({"light.exposure":0.5,"mixer.red.sat":15}),
                        &root.join("master.png"),
                        || false,
                    )
                    .await?;
                service
                    .export(
                        &root.join("transparent.png"),
                        &json!({}),
                        &root.join("alpha-master.png"),
                        || false,
                    )
                    .await?;
                Ok::<(), Box<dyn std::error::Error>>(())
            }
            .await;
            service.close().await?;
            result
        })
}
