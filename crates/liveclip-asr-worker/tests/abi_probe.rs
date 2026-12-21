//! L11c-1 test-only ABI handshake probe.
//!
//! The worker only reports `abi_version` after a successful inference, so a handshake without a
//! model cannot go through `src/`. This integration test links the same static shim and
//! Whisper/GGML libraries that build.rs emits for the package and calls the C ABI directly. It
//! also proves that a second link of the native libraries (with the package's CRT link arguments)
//! runs C++ static initialisation correctly.

use std::ffi::{CStr, c_char};

// SAFETY: These declarations match native/aix_whisper_shim.h:12-13 on Windows x64 MSVC.
unsafe extern "C" {
    fn aix_abi_version() -> u32;
    fn aix_system_info() -> *const c_char;
}

#[test]
fn shim_reports_abi_version_1() {
    // SAFETY: Parameterless shim function returning a fixed-width scalar; it reads no Rust state.
    let version = unsafe { aix_abi_version() };
    eprintln!("aix_abi_version={version}");
    assert_eq!(version, 1);
}

#[test]
fn shim_reports_the_configured_cpu_backend() {
    if !(is_x86_feature_detected!("avx2")
        && is_x86_feature_detected!("fma")
        && is_x86_feature_detected!("f16c"))
    {
        eprintln!("system info probe skipped: CPU lacks AVX2, FMA or F16C (worker exits 10)");
        return;
    }
    // SAFETY: The CPU features were checked above, as the worker does before entering the native
    // library. The returned static NUL-terminated string is copied before any other shim call.
    let info = unsafe {
        let text = aix_system_info();
        assert!(!text.is_null(), "aix_system_info returned NULL");
        CStr::from_ptr(text).to_string_lossy().into_owned()
    };
    eprintln!("aix_system_info={info}");
    for feature in ["AVX2 = 1", "FMA = 1", "F16C = 1"] {
        assert!(info.contains(feature), "{feature} missing from {info}");
    }
}
