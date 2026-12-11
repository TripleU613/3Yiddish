#pragma once

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef struct frontier_ctx frontier_ctx;

frontier_ctx * frontier_load(
    const char * gguf_path,
    int          use_gpu,
    int          gpu_device,
    int          n_threads,
    char       * err_buf,
    size_t       err_cap);

void frontier_free(frontier_ctx * ctx);

int frontier_is_gpu(const frontier_ctx * ctx);

int frontier_transcribe(
    frontier_ctx * ctx,
    const float  * pcm_16khz,
    int            n_samples,
    char         * out_utf8,
    size_t         out_cap,
    char         * err_buf,
    size_t         err_cap);

int frontier_inspect_gguf(
    const char * gguf_path,
    char       * out_json,
    size_t       out_cap,
    char       * err_buf,
    size_t       err_cap);

int frontier_quantize_gguf(
    const char * in_gguf_path,
    const char * out_gguf_path,
    const char * preset,
    const char * imatrix_path,
    int          n_threads,
    char       * err_buf,
    size_t       err_cap);

#ifdef __cplusplus
}
#endif
