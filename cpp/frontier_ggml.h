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

int frontier_transcribe_ex(
    frontier_ctx * ctx,
    const float  * pcm_16khz,
    int            n_samples,
    int            task_mode,
    float        * out_mean_lp,
    char         * out_utf8,
    size_t         out_cap,
    char         * err_buf,
    size_t         err_cap);

int frontier_translate(
    frontier_ctx * ctx,
    const char   * direction,
    const char   * text_utf8,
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

int frontier_lex_selftest(
    const char * ylx_path,
    char       * err_buf,
    size_t       err_cap);

int frontier_bpe_selftest(
    const char * const * tokens,
    int                  n_tokens,
    const char * const * merges,
    int                  n_merges,
    const char         * sample_utf8,
    char               * out_utf8,
    size_t               out_cap,
    char               * err_buf,
    size_t               err_cap);

#ifdef __cplusplus
}
#endif
