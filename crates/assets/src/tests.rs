use super::*;
use image::{Rgb, RgbImage};
use std::fs;

#[test]
fn persists_notes_and_same_name_origins_and_upgrades_a_loose_file() {
    let tmp = tempfile::tempdir().unwrap();
    let root = canonical_path(tmp.path()).unwrap();
    let left = root.join("甲").join("商品");
    let right = root.join("乙").join("商品");
    let one = left.join("细节").join("主图.png");
    let two = right.join("主图.png");
    let excluded = left.join("AIXKOM输出").join("不要导入.png");
    for file in [&one, &two, &excluded] {
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        RgbImage::from_pixel(90, 40, Rgb([1, 2, 3]))
            .save(file)
            .unwrap();
    }
    let repo = JsonAssetRepository::new(root.join("index"));
    let mut index = repo.load().unwrap();
    index
        .import([one.clone()], true, canonical_path, || false)
        .unwrap();
    let id = index.items[0].id.clone();
    index.set_notes(&HashSet::from([id.as_str()]), "已选");
    index
        .import([left.clone(), right.clone()], true, canonical_path, || {
            false
        })
        .unwrap();
    assert_eq!(index.items.len(), 2);
    assert_eq!(index.items[0].id, id);
    assert_eq!(index.items[0].category, "已选");
    assert_eq!(index.items[0].relative_dir, Path::new("细节"));
    assert_eq!(index.items[0].width, 90);
    assert_eq!(index.items[0].origin.import_folder_group, "商品");
    assert!(
        index.items[1]
            .origin
            .import_folder_group
            .starts_with("商品_")
    );
    assert!(
        thumbnail(&one, 64)
            .unwrap()
            .starts_with("data:image/png;base64,")
    );
    assert!(preview_png(&two).unwrap().starts_with(b"\x89PNG"));
    let group = index.items[1].origin.import_folder_group.clone();
    repo.save(&index).unwrap();
    let mut loaded = repo.load().unwrap();
    assert_eq!(loaded.items[0].category, "已选");
    loaded.items.clear();
    loaded
        .import([right, left], false, canonical_path, || false)
        .unwrap();
    assert_eq!(loaded.items.len(), 1);
    assert_eq!(loaded.items[0].origin.import_folder_group, group);
    repo.save(&loaded).unwrap();
    assert_eq!(repo.load().unwrap().items.len(), 1);
}
