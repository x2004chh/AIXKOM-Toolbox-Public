#ifndef AIX_WHISPER_SHIM_H
#define AIX_WHISPER_SHIM_H

#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

struct aix_whisper;

uint32_t aix_abi_version(void);
const char *aix_system_info(void);
struct aix_whisper *aix_load(const char *model_path_utf8);
void aix_free(struct aix_whisper *context);
int32_t aix_run(struct aix_whisper *context, const float *samples, int32_t count,
                const char *language, int32_t threads);
int32_t aix_segment_count(struct aix_whisper *context);
int64_t aix_segment_t0(struct aix_whisper *context, int32_t index);
int64_t aix_segment_t1(struct aix_whisper *context, int32_t index);
const char *aix_segment_text(struct aix_whisper *context, int32_t index);

#ifdef __cplusplus
}
#endif

#endif
