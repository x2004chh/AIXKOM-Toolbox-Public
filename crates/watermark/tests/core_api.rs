use std::path::PathBuf;

use aixkom_watermark::{
    Asset, BatchMark, BatchSource, Entry, Error, Layout, Pair, Rect, Result, Selection, Settings,
    available_asset_name, destination_name, output_group, output_suffix, placements,
    resolve_selection, safe_folder_name, safe_import_folder_group, validate_name,
    watermark_dimensions, watermark_layout,
};
use image::ImageError;

#[test]
fn core_api_is_available_at_the_original_crate_root() {
    type Size = (u32, u32);

    let _: fn(&Settings) -> Result<()> = Settings::validate;
    let _: fn(Size, Size, &Settings) -> Result<Size> = watermark_dimensions;
    let _: fn(Size, Size, &Settings) -> Result<Layout> = watermark_layout;
    let _: fn(&str, &str) -> String = safe_folder_name;
    let _: fn(&str) -> String = safe_import_folder_group;
    let _: fn(&str, Option<&str>, &str) -> PathBuf = output_group;
    let _: fn(&str) -> Result<&str> = validate_name;
    let _: fn(&str, [&'static str; 1]) -> Result<String> = available_asset_name;
    let _: fn(Selection<'_>, &[Asset]) -> Result<Vec<BatchMark>> = resolve_selection;
    let _: fn(&str, &str) -> Result<&'static str> = output_suffix;
    let _: fn(&str, &str, u32) -> Result<String> = destination_name;
    let _: fn(ImageError) -> Error = Error::Image;
    let _: fn(ImageError) -> Error = Error::from;

    let settings = Settings::default();
    let layout = watermark_layout((100, 100), (10, 10), &settings).unwrap();
    let _: Vec<Rect> = placements((100, 100), layout, false).collect();

    let source = BatchSource {
        entry: Entry {
            path: PathBuf::from("sample.png"),
            relative_dir: PathBuf::new(),
        },
        import_folder_group: None,
        category: String::new(),
    };
    let _pair = Pair {
        source: source.entry.path,
        watermark_id: String::new(),
    };
}
