use super::Size;
pub fn scaled((w, h): Size, scale: f64) -> Size {
    (
        (f64::from(w) * scale).round_ties_even().max(1.) as u32,
        (f64::from(h) * scale).round_ties_even().max(1.) as u32,
    )
}
pub fn fit((w, h): Size, (bw, bh): Size) -> f64 {
    (f64::from(bw) / f64::from(w)).min(f64::from(bh) / f64::from(h))
}
pub fn copy_size(
    src: Size,
    bounds: Size,
    min: Size,
    custom: Size,
    warnings: &mut Vec<String>,
) -> Result<Size, &'static str> {
    if src.0 == 0 || src.1 == 0 || bounds.0 == 0 || bounds.1 == 0 {
        return Err("尺寸必须大于零。");
    }
    let manual = custom != (0, 0);
    let size = if manual {
        let clamp = |v: u32, lo: u32, hi: u32| {
            if v == 0 {
                Ok(0)
            } else if lo > hi {
                Err("最小尺寸超过规则范围。")
            } else {
                Ok(v.clamp(lo.max(1), hi))
            }
        };
        let w = clamp(custom.0, min.0, bounds.0)?;
        let h = clamp(custom.1, min.1, bounds.1)?;
        if w != custom.0 {
            warnings.push("自定义宽度已按当前规则允许范围自动调整".into());
        }
        if h != custom.1 {
            warnings.push("自定义高度已按当前规则允许范围自动调整".into());
        }
        let ratio = f64::from(src.0) / f64::from(src.1);
        let mut target = match (w, h) {
            (0, h) => ((f64::from(h) * ratio).round_ties_even().max(1.) as u32, h),
            (w, 0) => (w, (f64::from(w) / ratio).round_ties_even().max(1.) as u32),
            both => scaled(src, fit(src, both)),
        };
        if target.0 > bounds.0 || target.1 > bounds.1 {
            target = scaled(target, fit(target, bounds));
            warnings.push("自定义像素超出当前规则上限，已等比限制到规则范围内".into());
        }
        if target.0 < min.0 {
            let h = scaled(target, f64::from(min.0) / f64::from(target.0)).1;
            if h <= bounds.1 {
                target = (min.0, h);
            } else {
                warnings.push("保持原比例时无法同时满足自定义宽高和最小宽度要求".into());
            }
        }
        if target.1 < min.1 {
            let w = scaled(target, f64::from(min.1) / f64::from(target.1)).0;
            if w <= bounds.0 {
                target = (w, min.1);
            } else {
                warnings.push("保持原比例时无法同时满足自定义宽高和最小高度要求".into());
            }
        }
        target
    } else {
        let lower = (f64::from(min.0) / f64::from(src.0)).max(f64::from(min.1) / f64::from(src.1));
        let upper = fit(src, bounds);
        if lower > upper {
            warnings
                .push("保持原比例时无法同时满足最小像素要求，已优先限制在该规则尺寸范围内".into());
        }
        scaled(src, 1.0_f64.max(lower).min(upper))
    };
    if size != src {
        let smaller = size.0 < src.0 || size.1 < src.1;
        warnings.push(
            match (manual, smaller) {
                (true, true) => "已按自定义像素与平台规则等比缩小",
                (true, false) => "已按自定义像素与平台规则等比放大",
                (false, true) => "已按该规则的像素范围等比缩小",
                _ => "已按该规则的最小像素要求等比放大",
            }
            .into(),
        );
    }
    Ok(size)
}
