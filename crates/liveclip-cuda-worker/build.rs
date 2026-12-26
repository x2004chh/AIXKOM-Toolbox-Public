fn main() {
    let root = "../liveclip-asr-worker/native/whisper.cpp";
    println!("cargo:rerun-if-changed=src/cuda.cpp");
    println!("cargo:rerun-if-changed={root}/include/whisper.h");
    cc::Build::new()
        .cpp(true)
        .flag("/EHsc")
        .flag("/std:c++17")
        .include(format!("{root}/include"))
        .include(format!("{root}/ggml/include"))
        .include("../liveclip-asr-worker/native")
        .file("src/cuda.cpp")
        .compile("aix_gpu");
}
