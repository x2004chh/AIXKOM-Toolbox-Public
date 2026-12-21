//! Shared completion notice port. Tests never enter the window display path.
use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
};

pub(crate) trait NoticeSink: Send + Sync {
    fn notify(&self, title: &str, message: &str);
}

#[derive(Default)]
#[cfg(any(test, feature = "test-doubles"))]
pub(crate) struct RecordingNotice {
    records: Mutex<Vec<(String, String)>>,
    evidence: Option<PathBuf>,
}
#[cfg(any(test, feature = "test-doubles"))]
impl NoticeSink for RecordingNotice {
    fn notify(&self, title: &str, message: &str) {
        if let Ok(mut records) = self.records.lock() {
            records.push((title.into(), message.into()));
            if let Some(path) = &self.evidence {
                let result = (|| -> std::io::Result<()> {
                    use std::io::Write;
                    let mut file = std::fs::OpenOptions::new()
                        .create(true)
                        .append(true)
                        .open(path)?;
                    writeln!(
                        file,
                        "{}",
                        serde_json::json!({"title":title,"message":message})
                    )
                })();
                if result.is_err() {
                    eprintln!("notice evidence write failed");
                }
            }
        }
    }
}

pub(crate) fn sink(root: PathBuf) -> Arc<dyn NoticeSink> {
    #[cfg(any(test, feature = "test-doubles"))]
    {
        Arc::new(RecordingNotice {
            records: Mutex::default(),
            evidence: Some(root.join("r15a-notices.jsonl")),
        })
    }
    #[cfg(not(any(test, feature = "test-doubles")))]
    {
        Arc::new(TaskNotice { root })
    }
}

#[cfg(not(any(test, feature = "test-doubles")))]
struct TaskNotice {
    root: PathBuf,
}
#[cfg(not(any(test, feature = "test-doubles")))]
impl NoticeSink for TaskNotice {
    fn notify(&self, title: &str, message: &str) {
        let theme = crate::handlers::settings::read(
            &self.root.join("preferences.json"),
            serde_json::json!({"theme":"light"}),
        )["theme"]
            .as_str()
            .unwrap_or("light")
            .to_owned();
        let title = title.to_owned();
        let message = message.to_owned();
        if let Err(_error) = std::thread::Builder::new()
            .name("qianchuan-notification".into())
            .spawn(move || {
                static DISPLAY: Mutex<()> = Mutex::new(());
                let Ok(_display) = DISPLAY.lock() else { return };
                #[cfg(target_os = "windows")]
                if native::show(&title, &message, &theme).is_err() {
                    eprintln!("task notice display failed");
                }
                #[cfg(not(target_os = "windows"))]
                let _ = (title, message, theme);
            })
        {
            eprintln!("task notice worker could not start");
        }
    }
}

/// Wrapping is parameterized by font measurement so the Python lines() algorithm
/// can be checked independently of the rasterizer. Iterate Unicode scalar values.
#[cfg(any(test, not(feature = "test-doubles")))]
fn lines(text: &str, maximum: usize, mut measure: impl FnMut(&str) -> f64) -> Vec<String> {
    let normalized = text
        .split(|c: char| c.is_whitespace() || ('\u{001c}'..='\u{001f}').contains(&c))
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    let mut result = Vec::new();
    let mut line = String::new();
    for ch in normalized.chars() {
        let next = format!("{line}{ch}");
        if measure(&next) > 329.0 && !line.is_empty() {
            result.push(std::mem::take(&mut line));
        }
        line.push(ch);
    }
    if !line.is_empty() {
        result.push(line);
    }
    if result.len() > maximum {
        result.truncate(maximum);
        if let Some(tail) = result.last_mut() {
            while !tail.is_empty() && measure(&format!("{tail}…")) > 329.0 {
                tail.pop();
            }
            tail.push('…');
        }
    }
    result
}

#[cfg(all(target_os = "windows", any(test, not(feature = "test-doubles"))))]
mod native {
    use super::lines;
    use std::{io, ptr};
    #[cfg(not(any(test, feature = "test-doubles")))]
    use windows_sys::Win32::{
        Foundation::{HWND, POINT},
        UI::{HiDpi::GetDpiForWindow, WindowsAndMessaging::*},
    };
    use windows_sys::Win32::{
        Foundation::{RECT, SIZE},
        Graphics::Gdi::*,
    };

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(Some(0)).collect()
    }
    fn color(rgb: u32) -> u32 {
        (rgb & 255) << 16 | (rgb & 0xff00) | rgb >> 16
    }
    fn checked(ok: bool) -> io::Result<()> {
        if ok {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    }
    pub(super) struct Dib {
        pub width: i32,
        pub height: i32,
        dc: HDC,
        bitmap: HBITMAP,
        old: HGDIOBJ,
        bits: *mut u8,
    }
    impl Drop for Dib {
        fn drop(&mut self) {
            unsafe {
                SelectObject(self.dc, self.old);
                DeleteObject(self.bitmap);
                DeleteDC(self.dc);
            }
        }
    }
    impl Dib {
        #[cfg(test)]
        pub(super) fn pixel(&self, x: i32, y: i32) -> [u8; 4] {
            assert!((0..self.width).contains(&x) && (0..self.height).contains(&y));
            unsafe {
                *self
                    .bits
                    .add(((y * self.width + x) * 4) as usize)
                    .cast::<[u8; 4]>()
            }
        }
        fn new(width: i32, height: i32) -> io::Result<Self> {
            unsafe {
                let dc = CreateCompatibleDC(ptr::null_mut());
                checked(!dc.is_null())?;
                let info = BITMAPINFO {
                    bmiHeader: BITMAPINFOHEADER {
                        biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                        biWidth: width,
                        biHeight: -height,
                        biPlanes: 1,
                        biBitCount: 32,
                        ..Default::default()
                    },
                    ..Default::default()
                };
                let mut bits = ptr::null_mut();
                let bitmap =
                    CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut bits, ptr::null_mut(), 0);
                if bitmap.is_null() || bits.is_null() {
                    DeleteDC(dc);
                    return Err(io::Error::last_os_error());
                }
                let old = SelectObject(dc, bitmap);
                if old.is_null() || old as isize == -1 {
                    DeleteObject(bitmap);
                    DeleteDC(dc);
                    return Err(io::Error::last_os_error());
                }
                let result = Self {
                    width,
                    height,
                    dc,
                    bitmap,
                    old,
                    bits: bits.cast(),
                };
                ptr::write_bytes(result.bits, 0, (width * height * 4) as usize);
                SetBkMode(dc, TRANSPARENT as i32);
                Ok(result)
            }
        }
        fn rounded(
            &self,
            rect: [f64; 4],
            radius: f64,
            fill: u32,
            border: u32,
            scale: f64,
        ) -> io::Result<()> {
            unsafe {
                let brush = CreateSolidBrush(color(fill));
                let pen = CreatePen(PS_SOLID, scale.round().max(1.0) as i32, color(border));
                if brush.is_null() || pen.is_null() {
                    if !brush.is_null() {
                        DeleteObject(brush);
                    }
                    if !pen.is_null() {
                        DeleteObject(pen);
                    }
                    return Err(io::Error::last_os_error());
                }
                let oldbrush = SelectObject(self.dc, brush);
                let oldpen = SelectObject(self.dc, pen);
                let p = rect.map(|v| (v * scale).round_ties_even() as i32);
                let ok = RoundRect(
                    self.dc,
                    p[0],
                    p[1],
                    p[2],
                    p[3],
                    (radius * 2.0 * scale).round_ties_even() as i32,
                    (radius * 2.0 * scale).round_ties_even() as i32,
                ) != 0;
                SelectObject(self.dc, oldbrush);
                SelectObject(self.dc, oldpen);
                DeleteObject(brush);
                DeleteObject(pen);
                checked(ok)
            }
        }
        fn text(
            &self,
            text: &str,
            font: (f64, bool, &str),
            position: (f64, f64),
            ink: u32,
            maximum: usize,
            scale: f64,
        ) -> io::Result<Vec<String>> {
            let (height, bold, face) = font;
            let (x, y) = position;
            unsafe {
                let name = wide(face);
                let font = CreateFontW(
                    -(height * scale).round_ties_even() as i32,
                    0,
                    0,
                    0,
                    if bold { 700 } else { 400 },
                    0,
                    0,
                    0,
                    DEFAULT_CHARSET as u32,
                    OUT_DEFAULT_PRECIS as u32,
                    CLIP_DEFAULT_PRECIS as u32,
                    ANTIALIASED_QUALITY as u32,
                    0,
                    name.as_ptr(),
                );
                checked(!font.is_null())?;
                let old = SelectObject(self.dc, font);
                let output = lines(text, maximum, |value| {
                    let bytes = wide(value);
                    let mut size = SIZE::default();
                    if GetTextExtentPoint32W(
                        self.dc,
                        bytes.as_ptr(),
                        bytes.len() as i32 - 1,
                        &mut size,
                    ) == 0
                    {
                        f64::INFINITY
                    } else {
                        f64::from(size.cx) / scale
                    }
                });
                SetTextColor(self.dc, color(ink));
                for (index, line) in output.iter().enumerate() {
                    let bytes = wide(line);
                    let mut rect = RECT {
                        left: (x * scale).round_ties_even() as i32,
                        top: ((y + index as f64 * 18.0) * scale).round_ties_even() as i32,
                        right: self.width,
                        bottom: self.height,
                    };
                    DrawTextW(
                        self.dc,
                        bytes.as_ptr(),
                        bytes.len() as i32 - 1,
                        &mut rect,
                        DT_LEFT | DT_TOP | DT_SINGLELINE | DT_NOPREFIX,
                    );
                }
                SelectObject(self.dc, old);
                DeleteObject(font);
                Ok(output)
            }
        }
    }
    pub(super) fn render(title: &str, message: &str, theme: &str, scale: f64) -> io::Result<Dib> {
        let dib = Dib::new(
            (380.0 * scale).round_ties_even() as i32,
            (132.0 * scale).round_ties_even() as i32,
        )?;
        let dark = theme == "dark";
        let (surface, border, ink, muted) = if dark {
            (0x191b1f, 0x3a3c43, 0xf4f4f5, 0xb4b6be)
        } else {
            (0xffffff, 0xe2e3e8, 0x25272b, 0x555961)
        };
        dib.rounded([9.0, 10.0, 371.0, 124.0], 14.0, 0x202020, 0x202020, scale)?;
        dib.rounded([8.0, 6.0, 372.0, 120.0], 14.0, surface, border, scale)?;
        dib.rounded([24.0, 22.0, 48.0, 46.0], 6.0, 0x25272b, 0x43454b, scale)?;
        dib.text(
            "A",
            (16.0, true, "Segoe UI"),
            (30.0, 24.0),
            0xffffff,
            1,
            scale,
        )?;
        dib.rounded([42.0, 25.0, 45.5, 28.5], 1.75, 0xea527d, 0xea527d, scale)?;
        dib.text(
            "AIXKOM 电商工具箱",
            (12.0, true, "Microsoft YaHei"),
            (57.0, 26.0),
            muted,
            1,
            scale,
        )?;
        dib.text(
            title,
            (17.0, true, "Microsoft YaHei"),
            (24.0, 56.0),
            ink,
            1,
            scale,
        )?;
        dib.text(
            message,
            (13.0, false, "Microsoft YaHei"),
            (24.0, 82.0),
            muted,
            2,
            scale,
        )?;
        // GDI draws RGB without setting DIB alpha. Keep pixels inside the card
        // opaque and use a translucent, premultiplied shadow outside the card.
        unsafe {
            let pixels =
                std::slice::from_raw_parts_mut(dib.bits, (dib.width * dib.height * 4) as usize);
            for (index, pixel) in pixels.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                if pixel[..3] != [0, 0, 0] {
                    let x = (index as i32 % dib.width) as f64 / scale;
                    let y = (index as i32 / dib.width) as f64 / scale;
                    let alpha = if (8.0..372.0).contains(&x) && (6.0..120.0).contains(&y) {
                        255
                    } else {
                        63
                    };
                    for component in &mut pixel[..3] {
                        *component = (u16::from(*component) * alpha / 255) as u8;
                    }
                    pixel[3] = alpha as u8;
                }
            }
        }
        Ok(dib)
    }
    #[cfg(not(any(test, feature = "test-doubles")))]
    pub(super) fn show(title: &str, message: &str, theme: &str) -> io::Result<()> {
        unsafe {
            let foreground = GetForegroundWindow();
            let monitor = MonitorFromWindow(foreground, MONITOR_DEFAULTTOPRIMARY);
            let mut info = MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            checked(GetMonitorInfoW(monitor, &mut info) != 0)?;
            let dpi = GetDpiForWindow(foreground);
            let dpi = if dpi == 0 { 96 } else { dpi };
            let scale = (f64::from(dpi) / 96.0)
                .min(f64::from(info.rcWork.right - info.rcWork.left) / 380.0);
            let dib = render(title, message, theme, scale)?;
            let x = info.rcWork.right
                - dib.width
                - (6.0 * f64::from(dpi) / 96.0).round_ties_even() as i32;
            let y = info.rcWork.bottom
                - dib.height
                - (5.0 * f64::from(dpi) / 96.0).round_ties_even() as i32;
            let name = wide("STATIC");
            let heading = wide(title);
            let hwnd = CreateWindowExW(
                0x08000000 | 0x80 | 0x8 | 0x80000 | 0x20,
                name.as_ptr(),
                heading.as_ptr(),
                WS_POPUP,
                x,
                y,
                dib.width,
                dib.height,
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null(),
            );
            checked(!hwnd.is_null())?;
            struct Window(HWND);
            impl Drop for Window {
                fn drop(&mut self) {
                    unsafe {
                        DestroyWindow(self.0);
                    }
                }
            }
            let _window = Window(hwnd);
            let point = POINT { x, y };
            let size = SIZE {
                cx: dib.width,
                cy: dib.height,
            };
            let source = POINT::default();
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: 255,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };
            checked(
                UpdateLayeredWindow(
                    hwnd,
                    ptr::null_mut(),
                    &point,
                    &size,
                    dib.dc,
                    &source,
                    0,
                    &blend,
                    ULW_ALPHA,
                ) != 0,
            )?;
            checked(
                SetWindowPos(
                    hwnd,
                    HWND_TOPMOST,
                    x,
                    y,
                    dib.width,
                    dib.height,
                    SWP_NOACTIVATE | SWP_SHOWWINDOW,
                ) != 0,
            )?;
            checked(SetTimer(hwnd, 1, 3000, None) != 0)?;
            let mut msg = MSG::default();
            loop {
                let result = GetMessageW(&mut msg, ptr::null_mut(), 0, 0);
                if result < 0 {
                    return Err(io::Error::last_os_error());
                }
                if result == 0 || (msg.hwnd == hwnd && msg.message == WM_TIMER && msg.wParam == 1) {
                    break;
                }
                DispatchMessageW(&msg);
            }
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn original_nested_lines_differential() {
        let cases: Vec<serde_json::Value> =
            serde_json::from_str(include_str!("../../migration/r15a/notice-lines.json")).unwrap();
        for case in cases {
            let actual = lines(
                case["text"].as_str().unwrap(),
                case["maximum"].as_u64().unwrap() as usize,
                |s| {
                    s.chars()
                        .map(|c| if c.is_ascii() { 7.0 } else { 13.0 })
                        .sum()
                },
            );
            assert_eq!(serde_json::json!(actual), case["expected"], "{case}");
        }
    }
    #[test]
    fn recording_keeps_order_and_unicode() {
        let sink = RecordingNotice::default();
        sink.notify("标题", "正文");
        sink.notify("two", "three");
        assert_eq!(
            *sink.records.lock().unwrap(),
            vec![
                ("标题".into(), "正文".into()),
                ("two".into(), "three".into())
            ]
        );
    }
    #[test]
    fn wrapping_collapses_whitespace_and_truncates_unicode_scalars() {
        let measure = |s: &str| s.chars().count() as f64 * 100.0;
        assert_eq!(lines("  a\t b\n c  ", 1, measure), vec!["a …"]);
        assert_eq!(lines("中文🙂文字🙂", 2, measure), vec!["中文🙂", "文字🙂"]);
    }
    #[test]
    fn empty_text_is_empty() {
        assert!(lines(" \n\t", 2, |_| 0.0).is_empty());
    }
    #[test]
    fn offscreen_geometry_themes_and_dpi() {
        for scale in [1.0, 1.25, 2.0] {
            for theme in ["light", "dark"] {
                let dib =
                    native::render("在售商品已读取", "已读取 100 款商品。", theme, scale).unwrap();
                assert_eq!(dib.width, (380.0 * scale).round_ties_even() as i32);
                assert_eq!(dib.height, (132.0 * scale).round_ties_even() as i32);
                assert_eq!(
                    dib.pixel((200.0 * scale) as i32, (50.0 * scale) as i32),
                    if theme == "dark" {
                        [0x1f, 0x1b, 0x19, 255]
                    } else {
                        [255, 255, 255, 255]
                    }
                );
            }
        }
    }
}
