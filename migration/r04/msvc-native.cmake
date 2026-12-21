# Match the Rust MSVC target's dynamic C runtime and build without NASM.
set(WITH_CRT_DLL ON CACHE BOOL "Use the MSVC runtime DLL")
set(WITH_SIMD OFF CACHE BOOL "Build without x86 SIMD assembly")
set(CMAKE_MSVC_RUNTIME_LIBRARY MultiThreadedDLL CACHE STRING "Use /MD in all Cargo profiles")
