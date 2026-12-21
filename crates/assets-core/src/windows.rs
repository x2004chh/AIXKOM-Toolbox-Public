pub(super) fn windows_lowercase(text: &str) -> String {
    use std::ptr;
    use windows_sys::Win32::Globalization::{LCMAP_LOWERCASE, LCMapStringEx};
    let source: Vec<u16> = text.encode_utf16().collect();
    let Ok(length) = i32::try_from(source.len()) else {
        return text.to_lowercase();
    };
    let mut lower = vec![0; source.len().saturating_mul(2)];
    let Ok(capacity) = i32::try_from(lower.len()) else {
        return text.to_lowercase();
    };
    // SAFETY: the input and output UTF-16 buffers are disjoint and valid for
    // the provided lengths. The empty, terminated locale is Windows invariant.
    #[allow(unsafe_code)]
    let written = unsafe {
        LCMapStringEx(
            [0_u16].as_ptr(),
            LCMAP_LOWERCASE,
            source.as_ptr(),
            length,
            lower.as_mut_ptr(),
            capacity,
            ptr::null(),
            ptr::null(),
            0,
        )
    };
    if written > 0 {
        String::from_utf16_lossy(&lower[..written as usize])
    } else {
        text.to_lowercase()
    }
}
