use serde::Serialize;
use std::ffi::{CStr, CString, c_char, c_void};
use std::path::Path;
use std::ptr::NonNull;

// SAFETY: These declarations match the linked shim header on Windows x64 MSVC.
unsafe extern "C" {
    fn aix_abi_version() -> u32;
    fn aix_system_info() -> *const c_char;
    fn aix_load(model_path_utf8: *const c_char) -> *mut c_void;
    fn aix_free(context: *mut c_void);
    fn aix_run(
        context: *mut c_void,
        samples: *const f32,
        count: i32,
        language: *const c_char,
        threads: i32,
    ) -> i32;
    fn aix_segment_count(context: *mut c_void) -> i32;
    fn aix_segment_t0(context: *mut c_void, index: i32) -> i64;
    fn aix_segment_t1(context: *mut c_void, index: i32) -> i64;
    fn aix_segment_text(context: *mut c_void, index: i32) -> *const c_char;
}

pub struct Context(NonNull<c_void>);

#[derive(Serialize)]
pub struct Segment {
    start_tick: i64,
    end_tick: i64,
    text: String,
}

pub fn abi_version() -> u32 {
    // SAFETY: The linked shim exposes a parameterless function returning a fixed-width scalar.
    unsafe { aix_abi_version() }
}

pub fn system_info() -> Option<String> {
    // SAFETY: In this single-threaded worker the returned static string is not concurrently changed.
    // Copy it before another call into the shim. The caller has checked the CPU features.
    unsafe {
        let text = aix_system_info();
        (!text.is_null()).then(|| CStr::from_ptr(text).to_string_lossy().into_owned())
    }
}

impl Context {
    pub fn load(path: &Path) -> Result<Self, &'static str> {
        let path = path.to_str().ok_or("model path is not valid Unicode")?;
        let path = CString::new(path).map_err(|_| "model path contains NUL")?;
        // SAFETY: This is a valid NUL-terminated UTF-8 pathname for the call duration.
        // The shim synchronously loads the model and returns an owned opaque handle or NULL.
        let context = unsafe { aix_load(path.as_ptr()) };
        NonNull::new(context)
            .map(Self)
            .ok_or("Whisper model initialization failed")
    }

    pub fn infer(
        &mut self,
        samples: &[f32],
        language: &CStr,
        threads: i32,
    ) -> Result<(), &'static str> {
        let count = i32::try_from(samples.len()).map_err(|_| "too many PCM samples")?;
        // SAFETY: Exclusive access to the live context. The PCM slice and NUL-terminated
        // language are valid until this synchronous call returns. The shim retains neither.
        let result = unsafe {
            aix_run(
                self.0.as_ptr(),
                samples.as_ptr(),
                count,
                language.as_ptr(),
                threads,
            )
        };
        if result != 0 {
            return Err("Whisper inference failed");
        }
        Ok(())
    }

    pub fn segments(&self) -> Result<Vec<Segment>, &'static str> {
        let context = self.0.as_ptr();
        // SAFETY: The handle stays alive while the result is read. The worker is single-threaded.
        let count = unsafe { aix_segment_count(context) };
        if !(0..=65_536).contains(&count) {
            return Err("Whisper segment count out of range");
        }
        (0..count)
            .map(|index| {
                // SAFETY: The index is in the range returned for this live context.
                // The borrowed text is NUL-terminated and copied before the next inference.
                unsafe {
                    let start_tick = aix_segment_t0(context, index);
                    let end_tick = aix_segment_t1(context, index);
                    let text = aix_segment_text(context, index);
                    if text.is_null() || start_tick < 0 || end_tick < start_tick {
                        return Err("invalid Whisper segment");
                    }
                    let text = CStr::from_ptr(text)
                        .to_str()
                        .map_err(|_| "Whisper segment is not UTF-8")?
                        .to_owned();
                    Ok(Segment {
                        start_tick,
                        end_tick,
                        text,
                    })
                }
            })
            .collect()
    }
}

impl Drop for Context {
    fn drop(&mut self) {
        // SAFETY: This context uniquely owns the handle returned by the shim and frees it once.
        unsafe { aix_free(self.0.as_ptr()) }
    }
}
