// Thin C ABI adapter for the bundled whisper.cpp CUDA 1.8.5 build.
// Do not load any optional backend from the user's PATH or current directory.
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <atomic>
#include <cstring>
#include "whisper.h"
#include "aix_whisper_shim.h"

namespace {
std::atomic_bool active{false};
void on_log(ggml_log_level, const char *message, void*) {
    if (message && std::strstr(message,"using CUDA")) active.store(true);
}
#define FN(name) decltype(&whisper_##name) fn_##name
FN(version); FN(log_set); FN(context_default_params); FN(init_from_file_with_params);
FN(full_default_params); FN(full); FN(full_n_segments); FN(full_get_segment_text);
FN(full_get_segment_t0); FN(full_get_segment_t1); FN(free);
bool load_cuda() {
    const DWORD search=LOAD_LIBRARY_SEARCH_APPLICATION_DIR|LOAD_LIBRARY_SEARCH_SYSTEM32;
    if(!SetDefaultDllDirectories(search))return false;
    const auto dll=LoadLibraryExW(L"whisper.dll",nullptr,search);
    if(!dll)return false;
#define BIND(name) if(!(fn_##name=reinterpret_cast<decltype(fn_##name)>(GetProcAddress(dll,"whisper_" #name))))return false
    BIND(version); BIND(log_set); BIND(context_default_params); BIND(init_from_file_with_params);
    BIND(full_default_params); BIND(full); BIND(full_n_segments); BIND(full_get_segment_text);
    BIND(full_get_segment_t0); BIND(full_get_segment_t1); BIND(free);
    return std::strcmp(fn_version(),"1.8.5")==0;
}
}
uint32_t aix_abi_version(){return 1;}
const char *aix_system_info(){return "whisper.cpp 1.8.5 CUDA";}
aix_whisper *aix_load(const char *path) {
    try {
        if(!load_cuda())return nullptr;
        fn_log_set(on_log,nullptr);
        auto p=fn_context_default_params();
        p.use_gpu=true;
        auto *ctx=fn_init_from_file_with_params(path,p);
        if(ctx && !active.load()){fn_free(ctx);return nullptr;}
        return reinterpret_cast<aix_whisper*>(ctx);
    }catch(...){return nullptr;}
}
#define CTX reinterpret_cast<whisper_context*>(ctx)
void aix_free(aix_whisper *ctx){fn_free(CTX);}
int32_t aix_run(aix_whisper *ctx,const float *samples,int32_t n,const char *lang,int32_t threads){
    try {
        auto p=fn_full_default_params(WHISPER_SAMPLING_GREEDY);
        p.language=lang; p.n_threads=threads; p.no_context=true;
        p.print_progress=p.print_timestamps=p.print_realtime=p.print_special=false;
        return fn_full(CTX,p,samples,n);
    }catch(...){return -1;}
}
int32_t aix_segment_count(aix_whisper *ctx){return fn_full_n_segments(CTX);}
int64_t aix_segment_t0(aix_whisper *ctx,int32_t i){return fn_full_get_segment_t0(CTX,i);}
int64_t aix_segment_t1(aix_whisper *ctx,int32_t i){return fn_full_get_segment_t1(CTX,i);}
const char *aix_segment_text(aix_whisper *ctx,int32_t i){return fn_full_get_segment_text(CTX,i);}
