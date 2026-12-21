#include "aix_whisper_shim.h"
#include "whisper.h"

#include <new>

struct aix_whisper {
    whisper_context *inner;
};

uint32_t aix_abi_version(void) {
    return 1;
}

const char *aix_system_info(void) {
    try {
        return whisper_print_system_info();
    } catch (...) {
        return nullptr;
    }
}

aix_whisper *aix_load(const char *model_path_utf8) {
    try {
        whisper_context_params params = whisper_context_default_params();
        params.use_gpu = false;
        // whisper.cpp converts this UTF-8 filename to a wide path on MSVC.
        whisper_context *inner = whisper_init_from_file_with_params(model_path_utf8, params);
        if (inner == nullptr) {
            return nullptr;
        }
        auto *context = new (std::nothrow) aix_whisper{inner};
        if (context == nullptr) {
            whisper_free(inner);
        }
        return context;
    } catch (...) {
        return nullptr;
    }
}

void aix_free(aix_whisper *context) {
    whisper_free(context->inner);
    delete context;
}

int32_t aix_run(aix_whisper *context, const float *samples, int32_t count,
                const char *language, int32_t threads) {
    try {
        whisper_full_params params = whisper_full_default_params(WHISPER_SAMPLING_GREEDY);
        params.language = language;
        params.n_threads = threads;
        params.no_context = true;
        params.print_special = false;
        params.print_progress = false;
        params.print_realtime = false;
        params.print_timestamps = false;
        return whisper_full(context->inner, params, samples, count);
    } catch (...) {
        return -1;
    }
}

int32_t aix_segment_count(aix_whisper *context) {
    return whisper_full_n_segments(context->inner);
}

int64_t aix_segment_t0(aix_whisper *context, int32_t index) {
    return whisper_full_get_segment_t0(context->inner, index);
}

int64_t aix_segment_t1(aix_whisper *context, int32_t index) {
    return whisper_full_get_segment_t1(context->inner, index);
}

const char *aix_segment_text(aix_whisper *context, int32_t index) {
    return whisper_full_get_segment_text(context->inner, index);
}
