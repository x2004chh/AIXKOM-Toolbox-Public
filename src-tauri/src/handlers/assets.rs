use super::{Context, Handler, internal, invalid, lock_error, reply, tasks::Task, truthy};
use aixkom_contracts::BridgeReply;
use serde_json::{Map, Value, json};
use std::{collections::HashSet, path::PathBuf};

pub(crate) const METHODS: &[(&str, Handler)] = &[
    ("add_files", add_files),
    ("add_folder", add_folder),
    ("import_paths", import_paths),
    ("update_item_notes", update_item_notes),
    ("thumbnails", thumbnails),
    ("clear_files", clear_files),
];

fn listing(context: &Context<'_>) -> Result<Value, BridgeReply> {
    let index = context.state.assets.index.lock().map_err(lock_error)?;
    Ok(json!(index.list()))
}

fn add_files(context: &Context<'_>, _: &[Value]) -> BridgeReply {
    reply((|| {
        let window = context
            .window
            .ok_or_else(|| internal("无法取得桌面窗口。"))?;
        let task = Task::begin(context, "add_files")?;
        let result = match tauri_plugin_aixkom_assets::pick_images(window) {
            Some(paths) => import(context, paths, true, &task),
            None => task.check().and_then(|()| listing(context)),
        };
        task.finish(result)
    })())
}

fn add_folder(context: &Context<'_>, args: &[Value]) -> BridgeReply {
    reply((|| {
        let window = context
            .window
            .ok_or_else(|| internal("无法取得桌面窗口。"))?;
        let task = Task::begin(context, "add_folder")?;
        let result = match tauri_plugin_aixkom_assets::pick_folder(window) {
            Some(path) => import(context, [path], args.first().is_none_or(truthy), &task),
            None => task.check().and_then(|()| listing(context)),
        };
        task.finish(result)
    })())
}

fn import_paths(context: &Context<'_>, args: &[Value]) -> BridgeReply {
    reply((|| {
        let paths = args[0]
            .as_array()
            .filter(|paths| paths.len() <= 10_000)
            .ok_or_else(|| invalid("拖入的路径列表无效。"))?;
        let paths = paths
            .iter()
            .filter_map(Value::as_str)
            .filter(|path| !path.is_empty())
            .map(|path| {
                if let Some(tail) = path.strip_prefix("~/").or_else(|| path.strip_prefix("~\\"))
                    && let Some(home) = std::env::var_os("USERPROFILE")
                {
                    PathBuf::from(home).join(tail)
                } else {
                    PathBuf::from(path)
                }
            });
        let task = Task::begin(context, "import_paths")?;
        let result = context
            .state
            .assets
            .bridge_inputs(&context.state.info.data_root, paths)
            .and_then(|paths| import(context, paths, args.get(1).is_none_or(truthy), &task));
        task.finish(result)
    })())
}

fn import(
    context: &Context<'_>,
    paths: impl IntoIterator<Item = PathBuf>,
    recursive: bool,
    task: &Task<'_>,
) -> Result<Value, BridgeReply> {
    let assets = &context.state.assets;
    assets.change(|index| {
        index.import(
            paths,
            recursive,
            |path| assets.authorize(path),
            || task.cancelled(),
        )
    })
}

fn update_item_notes(context: &Context<'_>, args: &[Value]) -> BridgeReply {
    reply((|| {
        let ids = args[0]
            .as_array()
            .ok_or_else(|| invalid("素材编号列表无效。"))?;
        let category = match &args[1] {
            value if !truthy(value) => String::new(),
            Value::String(value) => value.trim().to_owned(),
            Value::Bool(true) => "True".into(),
            value => value.to_string(),
        };
        if category.chars().count() > 120 {
            return Err(invalid("分类备注最多 120 个字符。"));
        }
        let ids: HashSet<_> = ids.iter().filter_map(Value::as_str).collect();
        context.state.assets.change(|index| {
            index.set_notes(&ids, &category);
            Ok(())
        })
    })())
}

fn thumbnails(context: &Context<'_>, args: &[Value]) -> BridgeReply {
    reply((|| {
        let ids = args[0]
            .as_array()
            .ok_or_else(|| invalid("素材编号列表无效。"))?;
        let size = match args.get(1) {
            None => 192,
            Some(Value::Bool(value)) => u32::from(*value),
            Some(Value::Number(number)) => number.as_f64().unwrap_or_default() as u32,
            Some(Value::String(value)) => value
                .trim()
                .parse::<i64>()
                .map_err(|_| invalid("缩略图尺寸无效。"))?
                .clamp(64, 512) as u32,
            _ => return Err(invalid("缩略图尺寸无效。")),
        };
        let task = Task::begin(context, "thumbnails")?;
        let result = (|| {
            let assets = &context.state.assets;
            let index = assets.index.lock().map_err(lock_error)?;
            let selected: Vec<_> = ids
                .iter()
                .take(64)
                .filter_map(Value::as_str)
                .filter_map(|id| index.find(id))
                .map(|asset| (asset.id.clone(), asset.path.clone()))
                .collect();
            drop(index);
            let mut thumbnails = Map::new();
            let mut errors = Map::new();
            for (id, path) in selected {
                task.check()?;
                match assets
                    .current_file(&path)
                    .and_then(|path| aixkom_assets::thumbnail(&path, size))
                {
                    Ok(url) => {
                        thumbnails.insert(id, json!(url));
                    }
                    Err(error) => {
                        errors.insert(
                            id,
                            json!(aixkom_contracts::public_reason(&error.to_string())),
                        );
                    }
                }
            }
            task.check()?;
            Ok(json!({"thumbnails": thumbnails, "errors": errors}))
        })();
        task.finish(result)
    })())
}

fn clear_files(context: &Context<'_>, _: &[Value]) -> BridgeReply {
    reply(
        context
            .state
            .assets
            .change(|index| {
                index.items.clear();
                Ok(())
            })
            .inspect(|_| super::export::clear_preview_cache(&context.state.info.data_root)),
    )
}
