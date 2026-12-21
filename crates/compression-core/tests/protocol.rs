use aixkom_compression_core::{
    classify, compliant, copy_size, safe_crop, target_bytes, unified_crop,
};

#[test]
fn filename_classification_takes_precedence_over_aspect_ratio() {
    for (name, size, expected) in [
        ("商品/白底上身.png", (360, 480), "白底图"),
        (r"白底目录\IMG_DETAIL.JPG", (480, 480), "材质细节图"),
        ("photo.jpg", (360, 480), "3比4主图"),
        ("photo.jpg", (320, 480), "宝贝长图"),
        ("photo.jpg", (480, 480), "1比1主图"),
    ] {
        assert_eq!(classify(name, size.0, size.1), expected, "{name}");
    }
}

#[test]
fn crop_respects_anchor_and_subject_geometry() {
    assert_eq!(
        unified_crop((360, 480), 1.0, "bottom_center"),
        (0, 120, 360, 360)
    );
    assert_eq!(
        unified_crop((480, 360), 1.0, "top_right"),
        (120, 0, 360, 360)
    );
    assert_eq!(
        unified_crop((360, 480), 0.75, "bottom_center"),
        (0, 0, 360, 480)
    );
    assert_eq!(
        safe_crop((360, 480), (1080, 1080), (103, 49, 139, 384), 0, true, true),
        (0, 0, 360, 480)
    );
}

#[test]
fn percent_limit_floors_to_a_byte_and_caps_only_platform_output() {
    assert_eq!(
        target_bytes("percent", 91_713, 64.2, 0, Some(1800), false),
        Some(58_879)
    );
    assert_eq!(
        target_bytes("percent", 91_713, 64.2, 0, Some(50), false),
        Some(51_200)
    );
    assert_eq!(
        target_bytes("percent", 91_713, 64.2, 0, Some(50), true),
        Some(58_879)
    );
    assert_eq!(target_bytes("percent", 3, 1.0, 0, None, true), Some(1));
}

#[test]
fn assessment_checks_limit_dimensions_and_platform_minimum() {
    let size = (1080, 1080);
    assert!(compliant(17_238, Some(58_879), size, size, (0, 0), false));
    assert!(compliant(58_879, Some(58_879), size, size, size, false));
    assert!(!compliant(58_880, Some(58_879), size, size, size, false));
    assert!(!compliant(1, None, (1079, 1080), size, (0, 0), false));
    assert!(!compliant(1, None, size, size, (1081, 1080), false));
    assert!(compliant(1, None, size, size, (1081, 1080), true));
}

#[test]
fn compression_copy_preserves_aspect_and_explains_rule_clamps() {
    let mut warnings = Vec::new();
    assert_eq!(
        copy_size((360, 480), (1080, 1080), (0, 0), (0, 0), &mut warnings),
        Ok((360, 480))
    );
    assert!(warnings.is_empty());
    assert_eq!(
        copy_size((360, 480), (600, 600), (0, 0), (640, 0), &mut warnings),
        Ok((450, 600))
    );
    assert!(warnings.iter().any(|s| s.contains("自定义宽度")));
    assert!(warnings.iter().any(|s| s.contains("规则上限")));
    assert!(copy_size((0, 480), (600, 600), (0, 0), (0, 0), &mut warnings).is_err());
}
