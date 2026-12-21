use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::path::PathBuf;

fn main() {
    assert_eq!(
        std::env::var("TARGET").as_deref(),
        Ok("x86_64-pc-windows-msvc"),
        "liveclip-asr-worker requires Windows x64 MSVC"
    );

    println!("cargo:rerun-if-changed=native");
    let source = "native/whisper.cpp";
    let out = PathBuf::from(std::env::var_os("OUT_DIR").expect("Cargo OUT_DIR"));
    // Keep CMake's nested MSVC manifest probe within the resource compiler's path limit.
    let mut hasher = DefaultHasher::new();
    out.hash(&mut hasher);
    let staging = std::env::temp_dir().join(format!("lc-{:016x}", hasher.finish()));
    // Static VC runtime (/MT, DESIGN L11 §9 item 4, plan A). cmake-rs forwards its own cc flags
    // through CMAKE_<LANG>_FLAGS, so static_crt must be set here as well as the runtime define,
    // otherwise -MD and -MT both reach cl.exe.
    let native = cmake::Config::new("native")
        .out_dir(&staging)
        .profile("Release")
        .static_crt(true)
        .define("BUILD_SHARED_LIBS", "OFF")
        .define("CMAKE_MSVC_RUNTIME_LIBRARY", "MultiThreaded")
        .define("CMAKE_INTERPROCEDURAL_OPTIMIZATION", "OFF")
        .define("WHISPER_BUILD_TESTS", "OFF")
        .define("WHISPER_BUILD_EXAMPLES", "OFF")
        .define("WHISPER_BUILD_SERVER", "OFF")
        .define("WHISPER_USE_SYSTEM_GGML", "OFF")
        .define("WHISPER_COREML", "OFF")
        .define("WHISPER_OPENVINO", "OFF")
        .define("GGML_NATIVE", "OFF")
        .define("GGML_AVX", "ON")
        .define("GGML_AVX2", "ON")
        .define("GGML_FMA", "ON")
        .define("GGML_F16C", "ON")
        .define("GGML_BMI2", "OFF")
        .define("GGML_SSE42", "OFF")
        .define("GGML_AVX512", "OFF")
        .define("GGML_OPENMP", "OFF")
        .define("GGML_BLAS", "OFF")
        .define("GGML_CUDA", "OFF")
        .define("GGML_METAL", "OFF")
        .define("GGML_BACKEND_DL", "OFF")
        .define("GGML_CPU_ALL_VARIANTS", "OFF")
        .define("GGML_CCACHE", "OFF")
        .build();

    cc::Build::new()
        .cpp(true)
        .flag("/EHsc")
        .static_crt(true)
        .include(format!("{source}/include"))
        .include(format!("{source}/ggml/include"))
        .file("native/aix_whisper_shim.cpp")
        .compile("aix_whisper_shim");

    println!("cargo:rustc-link-search=native={}", out.display());
    for library in ["whisper", "ggml", "ggml-cpu", "ggml-base"] {
        let filename = format!("{library}.lib");
        std::fs::copy(native.join("lib").join(&filename), out.join(&filename))
            .unwrap_or_else(|error| panic!("failed to copy {filename} to Cargo OUT_DIR: {error}"));
        println!("cargo:rustc-link-lib=static={library}");
    }
    println!("cargo:rustc-link-lib=advapi32");

    // Rust std on this target asks for the DLL runtime (msvcrt/vcruntime). Swap it, for this
    // package's links only, to the static VC runtime and C++ library that the /MT objects use,
    // keeping the Windows-provided UCRT (api-ms-win-crt-*) dynamic. Without this the mix gives
    // LNK4098/LNK2005. Applies to the bin and to this package's integration tests.
    for library in [
        "msvcrt",
        "msvcrtd",
        "vcruntime",
        "vcruntimed",
        "libvcruntimed",
        "msvcprt",
        "msvcprtd",
        "libcmtd",
        "libcpmtd",
        "libucrt",
        "libucrtd",
    ] {
        println!("cargo:rustc-link-arg=/NODEFAULTLIB:{library}.lib");
    }
    for library in ["libcmt", "libvcruntime", "libcpmt", "ucrt"] {
        println!("cargo:rustc-link-arg=/DEFAULTLIB:{library}.lib");
    }
}
