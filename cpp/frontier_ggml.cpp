#include "frontier_ggml.h"

#include "ggml-alloc.h"
#include "ggml-backend.h"
#include "ggml.h"
#include "gguf.h"

#include <algorithm>
#include <array>
#include <cmath>
#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <limits>
#include <memory>
#include <mutex>
#include <string>
#include <thread>
#include <unordered_map>
#include <vector>

#ifndef _WIN32
#include <fcntl.h>
#include <sys/mman.h>
#include <sys/stat.h>
#include <unistd.h>
#endif

namespace {

constexpr int kFeLayers = 7;
constexpr int kFeKernels[kFeLayers] = {10, 3, 3, 3, 3, 2, 2};
constexpr int kFeStrides[kFeLayers] = {5, 2, 2, 2, 2, 2, 2};
constexpr int kEncLayers = 128;
constexpr int kDecLayers = 12;

void set_err(char * buf, size_t cap, const std::string & msg) {
    if (!buf || cap == 0) {
        return;
    }
    const size_t n = std::min(msg.size(), cap - 1);
    std::memcpy(buf, msg.data(), n);
    buf[n] = '\0';
}

bool seek_file(FILE * fp, uint64_t offset) {
#ifdef _WIN32
    return _fseeki64(fp, static_cast<__int64>(offset), SEEK_SET) == 0;
#else
    return fseeko(fp, static_cast<off_t>(offset), SEEK_SET) == 0;
#endif
}

struct FeLayerWeights {
    ggml_tensor * conv_w = nullptr;
    ggml_tensor * conv_b = nullptr;
    ggml_tensor * ln_w = nullptr;
    ggml_tensor * ln_b = nullptr;
};

struct EncLayerWeights {
    ggml_tensor * attn_ln_w = nullptr;
    ggml_tensor * attn_ln_b = nullptr;
    ggml_tensor * wq_w = nullptr;
    ggml_tensor * wq_b = nullptr;
    ggml_tensor * wk_w = nullptr;
    ggml_tensor * wk_b = nullptr;
    ggml_tensor * wv_w = nullptr;
    ggml_tensor * wv_b = nullptr;
    ggml_tensor * wo_w = nullptr;
    ggml_tensor * wo_b = nullptr;
    ggml_tensor * ffn_ln_w = nullptr;
    ggml_tensor * ffn_ln_b = nullptr;
    ggml_tensor * ffn_up_w = nullptr;
    ggml_tensor * ffn_up_b = nullptr;
    ggml_tensor * ffn_down_w = nullptr;
    ggml_tensor * ffn_down_b = nullptr;
};

struct DecLayerWeights {
    ggml_tensor * attn_norm_w = nullptr;
    ggml_tensor * wq_w = nullptr;
    ggml_tensor * wk_w = nullptr;
    ggml_tensor * wv_w = nullptr;
    ggml_tensor * wo_w = nullptr;
    ggml_tensor * ffn_norm_w = nullptr;
    ggml_tensor * w_gate_w = nullptr;
    ggml_tensor * w_up_w = nullptr;
    ggml_tensor * w_down_w = nullptr;
};

struct FrontierWeights {
    FeLayerWeights fe[kFeLayers];
    ggml_tensor * fe_post_ln_w = nullptr;
    ggml_tensor * fe_post_ln_b = nullptr;
    ggml_tensor * fe_proj_w = nullptr;
    ggml_tensor * fe_proj_b = nullptr;
    ggml_tensor * fe_pos_conv_w = nullptr;
    ggml_tensor * fe_pos_conv_b = nullptr;

    EncLayerWeights enc[kEncLayers];
    ggml_tensor * enc_ln_w = nullptr;
    ggml_tensor * enc_ln_b = nullptr;
    ggml_tensor * enc_proj_w = nullptr;
    ggml_tensor * enc_proj_b = nullptr;

    ggml_tensor * text_emb_w = nullptr;
    ggml_tensor * lang_emb_ydd = nullptr;

    DecLayerWeights dec[kDecLayers];
    ggml_tensor * dec_norm_w = nullptr;
    ggml_tensor * final_proj_w = nullptr;
};

struct FrontierHParams {
    int32_t enc_layers = 128;
    int32_t enc_dim = 2048;
    int32_t enc_heads = 16;
    int32_t enc_ffn_dim = 8192;
    int32_t pos_conv_kernel = 128;
    int32_t pos_conv_groups = 16;
    int32_t dec_layers = 12;
    int32_t dec_dim = 4096;
    int32_t dec_heads = 8;
    int32_t dec_ffn_dim = 2816;
    int32_t dec_max_seq_len = 8192;
    float rope_theta = 10000.0f;
    float norm_eps = 1e-5f;
    int32_t vocab_size = 10288;
    int32_t bos_id = 0;
    int32_t pad_id = 1;
    int32_t eos_id = 2;
    int32_t unk_id = 3;
    int32_t lid_marker_id = 10288;
};

struct TensorSlot {
    const char * name;
    ggml_tensor ** dst;
};

bool get_u32_kv(const gguf_context * ctx, const char * key, int32_t * out) {
    const int64_t idx = gguf_find_key(ctx, key);
    if (idx < 0) {
        return false;
    }
    const enum gguf_type t = gguf_get_kv_type(ctx, idx);
    if (t == GGUF_TYPE_UINT32) {
        *out = static_cast<int32_t>(gguf_get_val_u32(ctx, idx));
        return true;
    }
    if (t == GGUF_TYPE_INT32) {
        *out = gguf_get_val_i32(ctx, idx);
        return true;
    }
    return false;
}

bool get_f32_kv(const gguf_context * ctx, const char * key, float * out) {
    const int64_t idx = gguf_find_key(ctx, key);
    if (idx < 0) {
        return false;
    }
    if (gguf_get_kv_type(ctx, idx) == GGUF_TYPE_FLOAT32) {
        *out = gguf_get_val_f32(ctx, idx);
        return true;
    }
    return false;
}

std::vector<ggml_backend_dev_t> collect_gpu_devices() {
    std::vector<ggml_backend_dev_t> out;
    const size_t n = ggml_backend_dev_count();
    for (size_t i = 0; i < n; ++i) {
        ggml_backend_dev_t dev = ggml_backend_dev_get(i);
        const enum ggml_backend_dev_type t = ggml_backend_dev_type(dev);
        if (t == GGML_BACKEND_DEVICE_TYPE_GPU || t == GGML_BACKEND_DEVICE_TYPE_IGPU) {
            out.push_back(dev);
        }
    }
    return out;
}

void dump_f32_file(const char * dir, const char * name, const float * data, size_t n) {
    if (!dir || !dir[0]) {
        return;
    }
    std::string path = std::string(dir) + "/" + name;
    FILE * f = std::fopen(path.c_str(), "wb");
    if (!f) {
        return;
    }
    std::fwrite(data, sizeof(float), n, f);
    std::fclose(f);
}

void dump_text_file(const char * dir, const char * name, const std::string & text) {
    if (!dir || !dir[0]) {
        return;
    }
    std::string path = std::string(dir) + "/" + name;
    FILE * f = std::fopen(path.c_str(), "wb");
    if (!f) {
        return;
    }
    std::fwrite(text.data(), 1, text.size(), f);
    std::fclose(f);
}

int compute_fe_frames(int n_samples) {
    int t = n_samples;
    for (int i = 0; i < kFeLayers; ++i) {
        if (t < kFeKernels[i]) {
            return 0;
        }
        t = (t - kFeKernels[i]) / kFeStrides[i] + 1;
    }
    return t;
}

ggml_tensor * layer_norm_affine(
    ggml_context * ctx,
    ggml_tensor * x,
    ggml_tensor * w,
    ggml_tensor * b,
    float eps) {
    ggml_tensor * h = ggml_norm(ctx, x, eps);
    h = ggml_mul(ctx, h, w);
    return ggml_add(ctx, h, b);
}

ggml_tensor * rms_norm_scale(
    ggml_context * ctx,
    ggml_tensor * x,
    ggml_tensor * w,
    float eps) {
    return ggml_mul(ctx, ggml_rms_norm(ctx, x, eps), w);
}

ggml_tensor * linear_bias(
    ggml_context * ctx,
    ggml_tensor * w,
    ggml_tensor * b,
    ggml_tensor * x) {
    return ggml_add(ctx, ggml_mul_mat(ctx, w, x), b);
}

} // namespace

int parse_enc_layer_idx(const char * name) {
    if (!name || std::strncmp(name, "enc.", 4) != 0) {
        return -1;
    }
    const char * p = name + 4;
    if (*p < '0' || *p > '9') {
        return -1;
    }
    int idx = 0;
    while (*p >= '0' && *p <= '9') {
        idx = idx * 10 + (*p - '0');
        if (idx >= kEncLayers) {
            return -1;
        }
        ++p;
    }
    return (*p == '.') ? idx : -1;
}

struct frontier_ctx {
    FrontierHParams hp;
    FrontierWeights w;
    std::vector<std::string> vocab;

    ggml_context * weights_ctx = nullptr;
    ggml_backend_buffer_t weights_buf = nullptr;
    ggml_context * cpu_weights_ctx = nullptr;
    ggml_backend_buffer_t cpu_weights_buf = nullptr;

    ggml_backend_t cpu_backend = nullptr;
    ggml_backend_t gpu_backend = nullptr;
    ggml_backend_t compute_backend = nullptr;
    ggml_backend_sched_t sched = nullptr;
    bool is_gpu = false;
    int gpu_enc_layers = 0;

    ggml_context * kv_ctx = nullptr;
    ggml_backend_buffer_t kv_buf = nullptr;
    ggml_tensor * kv_k = nullptr;
    ggml_tensor * kv_v = nullptr;
    enum ggml_type kv_type = GGML_TYPE_F16;
    int max_kv_ctx = 0;

    std::vector<uint8_t> gbuf;
    std::mutex mu;

    ~frontier_ctx() {
        if (sched) {
            ggml_backend_sched_free(sched);
        }
        if (kv_buf) {
            ggml_backend_buffer_free(kv_buf);
        }
        if (kv_ctx) {
            ggml_free(kv_ctx);
        }
        if (cpu_weights_buf) {
            ggml_backend_buffer_free(cpu_weights_buf);
        }
        if (cpu_weights_ctx) {
            ggml_free(cpu_weights_ctx);
        }
        if (weights_buf) {
            ggml_backend_buffer_free(weights_buf);
        }
        if (weights_ctx) {
            ggml_free(weights_ctx);
        }
        if (gpu_backend) {
            ggml_backend_free(gpu_backend);
        }
        if (cpu_backend) {
            ggml_backend_free(cpu_backend);
        }
    }
};

namespace {

bool ensure_kv_cache(frontier_ctx * ctx, int needed_ctx, std::string & err) {
    const int target_ctx = std::max(2048, ((needed_ctx + 255) / 256) * 256);
    if (ctx->kv_buf && ctx->max_kv_ctx >= target_ctx) {
        return true;
    }
    if (ctx->kv_buf) {
        ggml_backend_buffer_free(ctx->kv_buf);
        ctx->kv_buf = nullptr;
        ctx->kv_k = nullptr;
        ctx->kv_v = nullptr;
    }
    if (ctx->kv_ctx) {
        ggml_free(ctx->kv_ctx);
        ctx->kv_ctx = nullptr;
    }

    const int64_t total_floats =
        static_cast<int64_t>(ctx->hp.dec_layers) * target_ctx * ctx->hp.dec_dim;
    struct ggml_init_params p = {
        /*.mem_size   =*/ ggml_tensor_overhead() * 4,
        /*.mem_buffer =*/ nullptr,
        /*.no_alloc   =*/ true,
    };
    ctx->kv_ctx = ggml_init(p);
    if (!ctx->kv_ctx) {
        err = "Failed to initialize KV cache ggml context";
        return false;
    }
    ctx->kv_k = ggml_new_tensor_1d(ctx->kv_ctx, ctx->kv_type, total_floats);
    ctx->kv_v = ggml_new_tensor_1d(ctx->kv_ctx, ctx->kv_type, total_floats);
    ggml_set_name(ctx->kv_k, "kv_k");
    ggml_set_name(ctx->kv_v, "kv_v");

    ctx->kv_buf = ggml_backend_alloc_ctx_tensors(ctx->kv_ctx, ctx->compute_backend);
    if (!ctx->kv_buf) {
        err = "Failed to allocate KV cache on compute backend";
        return false;
    }
    ctx->max_kv_ctx = target_ctx;
    return true;
}

bool bind_all_weights(
    frontier_ctx * ctx,
    ggml_context * gpu_ctx,
    ggml_context * cpu_ctx,
    std::string & err) {
    auto req = [&](const char * name) -> ggml_tensor * {
        ggml_tensor * t = gpu_ctx ? ggml_get_tensor(gpu_ctx, name) : nullptr;
        if (!t && cpu_ctx) {
            t = ggml_get_tensor(cpu_ctx, name);
        }
        if (!t) {
            err = std::string("Missing required GGUF tensor: ") + name;
        }
        return t;
    };

    for (int i = 0; i < kFeLayers; ++i) {
        const std::string p = "fe." + std::to_string(i);
        ctx->w.fe[i].conv_w = req((p + ".conv.weight").c_str());
        ctx->w.fe[i].conv_b = req((p + ".conv.bias").c_str());
        ctx->w.fe[i].ln_w = req((p + ".ln.weight").c_str());
        ctx->w.fe[i].ln_b = req((p + ".ln.bias").c_str());
        if (!err.empty()) return false;
    }

    ctx->w.fe_post_ln_w = req("fe.post_ln.weight");
    ctx->w.fe_post_ln_b = req("fe.post_ln.bias");
    ctx->w.fe_proj_w = req("fe.proj.weight");
    ctx->w.fe_proj_b = req("fe.proj.bias");
    ctx->w.fe_pos_conv_w = req("fe.pos_conv.weight");
    ctx->w.fe_pos_conv_b = req("fe.pos_conv.bias");
    if (!err.empty()) return false;

    for (int i = 0; i < ctx->hp.enc_layers; ++i) {
        const std::string p = "enc." + std::to_string(i);
        auto & e = ctx->w.enc[i];
        e.attn_ln_w = req((p + ".attn_ln.weight").c_str());
        e.attn_ln_b = req((p + ".attn_ln.bias").c_str());
        e.wq_w = req((p + ".wq.weight").c_str());
        e.wq_b = req((p + ".wq.bias").c_str());
        e.wk_w = req((p + ".wk.weight").c_str());
        e.wk_b = req((p + ".wk.bias").c_str());
        e.wv_w = req((p + ".wv.weight").c_str());
        e.wv_b = req((p + ".wv.bias").c_str());
        e.wo_w = req((p + ".wo.weight").c_str());
        e.wo_b = req((p + ".wo.bias").c_str());
        e.ffn_ln_w = req((p + ".ffn_ln.weight").c_str());
        e.ffn_ln_b = req((p + ".ffn_ln.bias").c_str());
        e.ffn_up_w = req((p + ".ffn_up.weight").c_str());
        e.ffn_up_b = req((p + ".ffn_up.bias").c_str());
        e.ffn_down_w = req((p + ".ffn_down.weight").c_str());
        e.ffn_down_b = req((p + ".ffn_down.bias").c_str());
        if (!err.empty()) return false;
    }

    ctx->w.enc_ln_w = req("enc.ln.weight");
    ctx->w.enc_ln_b = req("enc.ln.bias");
    ctx->w.enc_proj_w = req("enc_proj.weight");
    ctx->w.enc_proj_b = req("enc_proj.bias");
    ctx->w.text_emb_w = req("text_emb.weight");
    ctx->w.lang_emb_ydd = req("lang_emb_ydd");
    if (!err.empty()) return false;

    for (int i = 0; i < ctx->hp.dec_layers; ++i) {
        const std::string p = "dec." + std::to_string(i);
        auto & d = ctx->w.dec[i];
        d.attn_norm_w = req((p + ".attn_norm.weight").c_str());
        d.wq_w = req((p + ".wq.weight").c_str());
        d.wk_w = req((p + ".wk.weight").c_str());
        d.wv_w = req((p + ".wv.weight").c_str());
        d.wo_w = req((p + ".wo.weight").c_str());
        d.ffn_norm_w = req((p + ".ffn_norm.weight").c_str());
        d.w_gate_w = req((p + ".w_gate.weight").c_str());
        d.w_up_w = req((p + ".w_up.weight").c_str());
        d.w_down_w = req((p + ".w_down.weight").c_str());
        if (!err.empty()) return false;
    }

    ctx->w.dec_norm_w = req("dec.norm.weight");
    ctx->w.final_proj_w = req("final_proj.weight");
    return err.empty();
}

struct EncodeGraphOutputs {
    ggml_tensor * wav_in = nullptr;
    ggml_tensor * fe_out = nullptr;
    ggml_tensor * enc_in = nullptr;
    ggml_tensor * enc_l0 = nullptr;
    ggml_tensor * enc_proj_out = nullptr;
};

EncodeGraphOutputs build_encode_graph(
    frontier_ctx * fctx,
    ggml_context * gctx,
    ggml_cgraph * gf,
    int n_samples,
    int n_frames,
    bool dump_debug) {
    EncodeGraphOutputs out;
    const float eps = fctx->hp.norm_eps;
    const int enc_dim = fctx->hp.enc_dim;
    const int enc_heads = fctx->hp.enc_heads;
    const int enc_head_dim = enc_dim / enc_heads;
    const float attn_scale = 1.0f / std::sqrt(static_cast<float>(enc_head_dim));

    out.wav_in = ggml_new_tensor_2d(gctx, GGML_TYPE_F32, n_samples, 1);
    ggml_set_name(out.wav_in, "wav_in");
    ggml_set_input(out.wav_in);

    ggml_tensor * cur = out.wav_in;
    ggml_tensor * fe_y = nullptr;

    for (int l = 0; l < kFeLayers; ++l) {
        ggml_tensor * w = fctx->w.fe[l].conv_w;
        ggml_tensor * im2 = ggml_im2col(
            gctx, w, cur, kFeStrides[l], 0, 0, 0, 1, 0, false, GGML_TYPE_F32);
        ggml_tensor * w2d = ggml_reshape_2d(gctx, w, w->ne[0] * w->ne[1], w->ne[2]);
        ggml_tensor * y = ggml_mul_mat(gctx, w2d, im2);
        y = ggml_add(gctx, y, fctx->w.fe[l].conv_b);
        y = layer_norm_affine(gctx, y, fctx->w.fe[l].ln_w, fctx->w.fe[l].ln_b, eps);
        y = ggml_gelu_erf(gctx, y);
        fe_y = y;
        if (l + 1 < kFeLayers) {
            cur = ggml_cont(gctx, ggml_transpose(gctx, y));
        }
    }

    out.fe_out = fe_y;
    if (dump_debug) ggml_set_output(out.fe_out);

    // Post-extract LayerNorm -> model_dim_proj
    ggml_tensor * norm_fe = layer_norm_affine(
        gctx, fe_y, fctx->w.fe_post_ln_w, fctx->w.fe_post_ln_b, eps);
    ggml_tensor * x = linear_bias(gctx, fctx->w.fe_proj_w, fctx->w.fe_proj_b, norm_fe);

    // 16-group positional conv1d (kernel=128, padding=64, groups=16, drop final frame)
    const int groups = fctx->hp.pos_conv_groups;
    const int grp_ch = enc_dim / groups;
    const int pos_k = fctx->hp.pos_conv_kernel;
    const int pos_pad = pos_k / 2;
    ggml_tensor * x_cT = ggml_cont(gctx, ggml_transpose(gctx, x)); // [T, 2048]
    ggml_tensor * pos_w = fctx->w.fe_pos_conv_w;                    // [128, 128, 2048]

    ggml_tensor * pos_acc = nullptr;
    for (int g = 0; g < groups; ++g) {
        ggml_tensor * x_g = ggml_view_2d(
            gctx, x_cT, n_frames, grp_ch, x_cT->nb[1],
            static_cast<size_t>(g) * grp_ch * x_cT->nb[1]);
        ggml_tensor * w_g = ggml_view_3d(
            gctx, pos_w, pos_k, grp_ch, grp_ch, pos_w->nb[1], pos_w->nb[2],
            static_cast<size_t>(g) * grp_ch * pos_w->nb[2]);
        ggml_tensor * im_g = ggml_im2col(
            gctx, w_g, x_g, 1, 0, pos_pad, 0, 1, 0, false, GGML_TYPE_F32);
        ggml_tensor * w_g_2d = ggml_reshape_2d(gctx, w_g, pos_k * grp_ch, grp_ch);
        ggml_tensor * out_g = ggml_mul_mat(gctx, w_g_2d, im_g); // [128, T + 1]
        out_g = ggml_cont_2d(
            gctx, ggml_view_2d(gctx, out_g, grp_ch, n_frames, out_g->nb[1], 0),
            grp_ch, n_frames);
        pos_acc = pos_acc ? ggml_concat(gctx, pos_acc, out_g, 0) : out_g;
    }

    ggml_tensor * pos = ggml_add(gctx, pos_acc, fctx->w.fe_pos_conv_b);
    pos = ggml_gelu_erf(gctx, pos);
    x = ggml_add(gctx, x, pos);
    out.enc_in = x;
    if (dump_debug) ggml_set_output(out.enc_in);

    // 128-layer Pre-LN Wav2Vec2 Transformer encoder
    for (int il = 0; il < fctx->hp.enc_layers; ++il) {
        const auto & ew = fctx->w.enc[il];
        ggml_tensor * h = layer_norm_affine(gctx, x, ew.attn_ln_w, ew.attn_ln_b, eps);

        ggml_tensor * q = ggml_permute(
            gctx,
            ggml_reshape_3d(gctx, linear_bias(gctx, ew.wq_w, ew.wq_b, h), enc_head_dim, enc_heads, n_frames),
            0, 2, 1, 3);
        ggml_tensor * k = ggml_permute(
            gctx,
            ggml_reshape_3d(gctx, linear_bias(gctx, ew.wk_w, ew.wk_b, h), enc_head_dim, enc_heads, n_frames),
            0, 2, 1, 3);
        ggml_tensor * v = ggml_cont(
            gctx,
            ggml_permute(
                gctx,
                ggml_reshape_3d(gctx, linear_bias(gctx, ew.wv_w, ew.wv_b, h), enc_head_dim, enc_heads, n_frames),
                1, 2, 0, 3));

        ggml_tensor * kq = ggml_mul_mat(gctx, k, q);
        ggml_tensor * kq_sm = ggml_soft_max_ext(gctx, kq, nullptr, attn_scale, 0.0f);
        ggml_tensor * kqv = ggml_mul_mat(gctx, v, kq_sm);
        ggml_tensor * attns = ggml_cont_2d(gctx, ggml_permute(gctx, kqv, 0, 2, 1, 3), enc_dim, n_frames);
        x = ggml_add(gctx, x, linear_bias(gctx, ew.wo_w, ew.wo_b, attns));

        ggml_tensor * fh = layer_norm_affine(gctx, x, ew.ffn_ln_w, ew.ffn_ln_b, eps);
        fh = linear_bias(gctx, ew.ffn_up_w, ew.ffn_up_b, fh);
        fh = ggml_gelu_erf(gctx, fh);
        fh = linear_bias(gctx, ew.ffn_down_w, ew.ffn_down_b, fh);
        x = ggml_add(gctx, x, fh);

        if (il == 0) {
            out.enc_l0 = x;
            if (dump_debug) ggml_set_output(out.enc_l0);
        }
    }

    x = layer_norm_affine(gctx, x, fctx->w.enc_ln_w, fctx->w.enc_ln_b, eps);
    out.enc_proj_out = linear_bias(gctx, fctx->w.enc_proj_w, fctx->w.enc_proj_b, x);
    ggml_set_output(out.enc_proj_out);
    ggml_build_forward_expand(gf, out.enc_proj_out);
    return out;
}

struct DecoderGraphIO {
    ggml_tensor * enc_proj_in = nullptr; // prefill only
    ggml_tensor * special_ids = nullptr; // prefill [lid_marker_id, bos_id]
    ggml_tensor * tok_id = nullptr;      // decode step [1]
    ggml_tensor * pos = nullptr;         // [n_tokens]
    ggml_tensor * mask = nullptr;        // [n_kv, n_tokens] or nullptr
    ggml_tensor * logits = nullptr;      // [vocab_size, 1]
};

DecoderGraphIO build_decoder_graph(
    frontier_ctx * fctx,
    ggml_context * gctx,
    ggml_cgraph * gf,
    bool is_prefill,
    int n_tokens,
    int kv_write_pos,
    int n_kv) {
    DecoderGraphIO io;
    const int dec_dim = fctx->hp.dec_dim;
    const int dec_heads = fctx->hp.dec_heads;
    const int dec_head_dim = dec_dim / dec_heads;
    const float eps = fctx->hp.norm_eps;
    const float attn_scale = 1.0f / std::sqrt(static_cast<float>(dec_head_dim));
    const int max_ctx = fctx->max_kv_ctx;

    io.pos = ggml_new_tensor_1d(gctx, GGML_TYPE_I32, n_tokens);
    ggml_set_name(io.pos, "dec_pos");
    ggml_set_input(io.pos);

    ggml_tensor * x = nullptr;
    if (is_prefill) {
        const int n_frames = n_tokens - 3;
        io.enc_proj_in = ggml_new_tensor_2d(gctx, GGML_TYPE_F32, dec_dim, n_frames);
        ggml_set_name(io.enc_proj_in, "enc_proj_in");
        ggml_set_input(io.enc_proj_in);

        io.special_ids = ggml_new_tensor_1d(gctx, GGML_TYPE_I32, 2);
        ggml_set_name(io.special_ids, "special_ids");
        ggml_set_input(io.special_ids);

        ggml_tensor * sp = ggml_get_rows(gctx, fctx->w.text_emb_w, io.special_ids); // [4096, 2] F32
        ggml_tensor * lid_vec = ggml_view_2d(gctx, sp, dec_dim, 1, sp->nb[1], 0);
        ggml_tensor * bos_vec = ggml_view_2d(gctx, sp, dec_dim, 1, sp->nb[1], sp->nb[1]);
        ggml_tensor * lang_vec = ggml_reshape_2d(gctx, fctx->w.lang_emb_ydd, dec_dim, 1);

        x = ggml_concat(gctx, io.enc_proj_in, lid_vec, 1);
        x = ggml_concat(gctx, x, lang_vec, 1);
        x = ggml_concat(gctx, x, bos_vec, 1); // [4096, T + 3]

        io.mask = ggml_new_tensor_2d(gctx, GGML_TYPE_F32, n_kv, n_tokens);
        ggml_set_name(io.mask, "dec_mask");
        ggml_set_input(io.mask);
    } else {
        io.tok_id = ggml_new_tensor_1d(gctx, GGML_TYPE_I32, 1);
        ggml_set_name(io.tok_id, "tok_id");
        ggml_set_input(io.tok_id);
        x = ggml_get_rows(gctx, fctx->w.text_emb_w, io.tok_id); // [4096, 1] F32
    }

    for (int il = 0; il < fctx->hp.dec_layers; ++il) {
        const auto & dw = fctx->w.dec[il];
        ggml_tensor * h = rms_norm_scale(gctx, x, dw.attn_norm_w, eps);

        ggml_tensor * q_raw = ggml_reshape_3d(
            gctx, ggml_mul_mat(gctx, dw.wq_w, h), dec_head_dim, dec_heads, n_tokens);
        ggml_tensor * k_raw = ggml_reshape_3d(
            gctx, ggml_mul_mat(gctx, dw.wk_w, h), dec_head_dim, dec_heads, n_tokens);
        ggml_tensor * v_raw = ggml_mul_mat(gctx, dw.wv_w, h); // [4096, n_tokens]

        ggml_tensor * q_rope = ggml_rope_ext(
            gctx, q_raw, io.pos, nullptr, dec_head_dim, 0, fctx->hp.dec_max_seq_len,
            fctx->hp.rope_theta, 1.0f, 0.0f, 1.0f, 0.0f, 0.0f);
        ggml_tensor * k_rope = ggml_rope_ext(
            gctx, k_raw, io.pos, nullptr, dec_head_dim, 0, fctx->hp.dec_max_seq_len,
            fctx->hp.rope_theta, 1.0f, 0.0f, 1.0f, 0.0f, 0.0f);

        // Write K_rope [512, 8, n_tokens] -> kv_k at layer il, slot kv_write_pos
        const size_t kv_el = ggml_type_size(fctx->kv_type);
        const size_t k_off =
            (static_cast<size_t>(il) * max_ctx + kv_write_pos) * dec_dim * kv_el;
        ggml_tensor * k_dst = ggml_view_3d(
            gctx, fctx->kv_k, dec_head_dim, dec_heads, n_tokens,
            dec_head_dim * kv_el, dec_dim * kv_el, k_off);
        ggml_build_forward_expand(gf, ggml_cpy(gctx, k_rope, k_dst));

        // Write V_raw transposed [n_tokens, 4096] -> kv_v at layer il, slot kv_write_pos
        ggml_tensor * v_t = ggml_transpose(gctx, ggml_reshape_2d(gctx, v_raw, dec_dim, n_tokens));
        const size_t v_off =
            (static_cast<size_t>(il) * max_ctx * dec_dim + kv_write_pos) * kv_el;
        ggml_tensor * v_dst = ggml_view_2d(
            gctx, fctx->kv_v, n_tokens, dec_dim, max_ctx * kv_el, v_off);
        ggml_build_forward_expand(gf, ggml_cpy(gctx, v_t, v_dst));

        // Read KV over [0..n_kv-1]
        ggml_tensor * q = ggml_permute(gctx, q_rope, 0, 2, 1, 3); // [512, n_tokens, 8]
        const size_t k_layer_off =
            static_cast<size_t>(il) * max_ctx * dec_dim * kv_el;
        ggml_tensor * k = ggml_view_3d(
            gctx, fctx->kv_k, dec_head_dim, n_kv, dec_heads,
            dec_dim * kv_el, dec_head_dim * kv_el, k_layer_off);

        ggml_tensor * kq = ggml_mul_mat(gctx, k, q); // [n_kv, n_tokens, 8]
        ggml_tensor * kq_sm = ggml_soft_max_ext(gctx, kq, io.mask, attn_scale, 0.0f);

        ggml_tensor * v = ggml_view_3d(
            gctx, fctx->kv_v, n_kv, dec_head_dim, dec_heads,
            static_cast<size_t>(max_ctx) * kv_el,
            static_cast<size_t>(dec_head_dim) * max_ctx * kv_el,
            k_layer_off);

        ggml_tensor * kqv = ggml_mul_mat(gctx, v, kq_sm); // [512, n_tokens, 8]
        ggml_tensor * attns = ggml_cont_2d(
            gctx, ggml_permute(gctx, kqv, 0, 2, 1, 3), dec_dim, n_tokens);
        x = ggml_add(gctx, x, ggml_mul_mat(gctx, dw.wo_w, attns));

        // SwiGLU FFN
        ggml_tensor * fh = rms_norm_scale(gctx, x, dw.ffn_norm_w, eps);
        ggml_tensor * gate = ggml_silu(gctx, ggml_mul_mat(gctx, dw.w_gate_w, fh));
        ggml_tensor * up = ggml_mul_mat(gctx, dw.w_up_w, fh);
        ggml_tensor * ffn = ggml_mul_mat(gctx, dw.w_down_w, ggml_mul(gctx, gate, up));
        x = ggml_add(gctx, x, ffn);
    }

    ggml_tensor * last = x;
    if (n_tokens > 1) {
        last = ggml_view_2d(
            gctx, x, dec_dim, 1, x->nb[1], static_cast<size_t>(n_tokens - 1) * x->nb[1]);
    }
    ggml_tensor * last_norm = rms_norm_scale(gctx, last, fctx->w.dec_norm_w, eps);
    io.logits = ggml_mul_mat(gctx, fctx->w.final_proj_w, last_norm);
    ggml_set_output(io.logits);
    ggml_build_forward_expand(gf, io.logits);
    return io;
}

void token_logprob(const std::vector<float> & v, int * best_id, float * out_logprob) {
    int best = 0;
    float best_val = -std::numeric_limits<float>::infinity();
    for (int i = 0; i < static_cast<int>(v.size()); ++i) {
        if (v[i] > best_val) {
            best_val = v[i];
            best = i;
        }
    }
    double sum_exp = 0.0;
    for (float x : v) {
        sum_exp += std::exp(static_cast<double>(x) - static_cast<double>(best_val));
    }
    *best_id = best;
    *out_logprob = (sum_exp > 0.0) ? static_cast<float>(-std::log(sum_exp)) : -30.0f;
}

bool trim_repeat_loop(std::vector<int> & toks) {
    const size_t n = toks.size();
    // Single-token stutter (>= 16 identical tokens in a row): keep 1 and stop.
    if (n >= 16) {
        bool same = true;
        for (size_t i = n - 16; i < n; ++i) {
            if (toks[i] != toks.back()) {
                same = false;
                break;
            }
        }
        if (same) {
            toks.resize(n - 15);
            return true;
        }
    }
    // Repeating phrase pattern of period p in 4..120 repeated 3 times consecutively: strip extras and stop.
    for (size_t p = 4; p <= 120; ++p) {
        if (n < p * 3) {
            continue;
        }
        bool match = true;
        for (size_t off = 0; off < p * 2; ++off) {
            if (toks[n - 1 - off] != toks[n - 1 - off - p]) {
                match = false;
                break;
            }
        }
        if (match) {
            toks.resize(n - p * 2);
            return true;
        }
    }
    return false;
}

} // namespace

extern "C" frontier_ctx * frontier_load(
    const char * gguf_path,
    int use_gpu,
    int gpu_device,
    int n_threads,
    char * err_buf,
    size_t err_cap) {
    if (!gguf_path || !gguf_path[0]) {
        set_err(err_buf, err_cap, "Empty GGUF model path");
        return nullptr;
    }

    struct ggml_context * meta_ctx = nullptr;
    struct gguf_init_params gparams = {
        /*.no_alloc =*/ true,
        /*.ctx      =*/ &meta_ctx,
    };
    struct gguf_context * gctx = gguf_init_from_file(gguf_path, gparams);
    if (!gctx || !meta_ctx) {
        if (meta_ctx) ggml_free(meta_ctx);
        if (gctx) gguf_free(gctx);
        set_err(err_buf, err_cap, std::string("Cannot open GGUF file: ") + gguf_path);
        return nullptr;
    }

    auto cleanup_gguf = [&]() {
        if (meta_ctx) {
            ggml_free(meta_ctx);
            meta_ctx = nullptr;
        }
        if (gctx) {
            gguf_free(gctx);
            gctx = nullptr;
        }
    };

    auto fctx = std::make_unique<frontier_ctx>();

    const int64_t arch_k = gguf_find_key(gctx, "general.architecture");
    if (arch_k < 0 || std::strcmp(gguf_get_val_str(gctx, arch_k), "omnilingual_wav2vec2_llama") != 0) {
        cleanup_gguf();
        set_err(err_buf, err_cap, "Unsupported GGUF architecture (expected omnilingual_wav2vec2_llama)");
        return nullptr;
    }

    get_u32_kv(gctx, "frontier.enc_layers", &fctx->hp.enc_layers);
    get_u32_kv(gctx, "frontier.enc_dim", &fctx->hp.enc_dim);
    get_u32_kv(gctx, "frontier.enc_heads", &fctx->hp.enc_heads);
    get_u32_kv(gctx, "frontier.enc_ffn_dim", &fctx->hp.enc_ffn_dim);
    get_u32_kv(gctx, "frontier.pos_conv_kernel", &fctx->hp.pos_conv_kernel);
    get_u32_kv(gctx, "frontier.pos_conv_groups", &fctx->hp.pos_conv_groups);
    get_u32_kv(gctx, "frontier.dec_layers", &fctx->hp.dec_layers);
    get_u32_kv(gctx, "frontier.dec_dim", &fctx->hp.dec_dim);
    get_u32_kv(gctx, "frontier.dec_heads", &fctx->hp.dec_heads);
    get_u32_kv(gctx, "frontier.dec_ffn_dim", &fctx->hp.dec_ffn_dim);
    get_u32_kv(gctx, "frontier.dec_max_seq_len", &fctx->hp.dec_max_seq_len);
    get_f32_kv(gctx, "frontier.rope_theta", &fctx->hp.rope_theta);
    get_f32_kv(gctx, "frontier.norm_eps", &fctx->hp.norm_eps);
    get_u32_kv(gctx, "frontier.vocab_size", &fctx->hp.vocab_size);
    get_u32_kv(gctx, "frontier.bos_id", &fctx->hp.bos_id);
    get_u32_kv(gctx, "frontier.pad_id", &fctx->hp.pad_id);
    get_u32_kv(gctx, "frontier.eos_id", &fctx->hp.eos_id);
    get_u32_kv(gctx, "frontier.unk_id", &fctx->hp.unk_id);
    get_u32_kv(gctx, "frontier.lid_marker_id", &fctx->hp.lid_marker_id);

    if (fctx->hp.enc_layers != kEncLayers || fctx->hp.dec_layers != kDecLayers) {
        cleanup_gguf();
        set_err(err_buf, err_cap, "Unexpected layer count in GGUF metadata");
        return nullptr;
    }

    const int64_t tok_k = gguf_find_key(gctx, "tokenizer.ggml.tokens");
    if (tok_k < 0) {
        cleanup_gguf();
        set_err(err_buf, err_cap, "Missing tokenizer.ggml.tokens in GGUF");
        return nullptr;
    }
    const size_t n_toks = gguf_get_arr_n(gctx, tok_k);
    fctx->vocab.reserve(n_toks);
    for (size_t i = 0; i < n_toks; ++i) {
        fctx->vocab.emplace_back(gguf_get_arr_str(gctx, tok_k, i));
    }

    // Initialize backends
    ggml_backend_dev_t cpu_dev = ggml_backend_dev_by_type(GGML_BACKEND_DEVICE_TYPE_CPU);
    if (!cpu_dev) {
        cleanup_gguf();
        set_err(err_buf, err_cap, "No CPU backend available in ggml");
        return nullptr;
    }
    fctx->cpu_backend = ggml_backend_dev_init(cpu_dev, nullptr);
    if (!fctx->cpu_backend) {
        cleanup_gguf();
        set_err(err_buf, err_cap, "Failed to initialize ggml CPU backend");
        return nullptr;
    }
    if (n_threads > 0) {
        ggml_backend_reg_t reg = ggml_backend_dev_backend_reg(cpu_dev);
        auto set_thr = reinterpret_cast<ggml_backend_set_n_threads_t>(
            ggml_backend_reg_get_proc_address(reg, "ggml_backend_set_n_threads"));
        if (set_thr) {
            set_thr(fctx->cpu_backend, n_threads);
        }
    }

    const char * force_cpu = std::getenv("FRONTIER_FORCE_CPU");
    ggml_backend_dev_t chosen_gpu_dev = nullptr;
    if (use_gpu && !(force_cpu && std::strcmp(force_cpu, "1") == 0)) {
        auto gpu_devs = collect_gpu_devices();
        if (!gpu_devs.empty()) {
            const int idx = (gpu_device >= 0 && gpu_device < static_cast<int>(gpu_devs.size()))
                                ? gpu_device
                                : 0;
            chosen_gpu_dev = gpu_devs[idx];
            fctx->gpu_backend = ggml_backend_dev_init(chosen_gpu_dev, nullptr);
            if (fctx->gpu_backend) {
                fctx->is_gpu = true;
            } else {
                chosen_gpu_dev = nullptr;
            }
        }
    }
    fctx->compute_backend = fctx->gpu_backend ? fctx->gpu_backend : fctx->cpu_backend;

    const char * kv_f32_env = std::getenv("FRONTIER_KV_F32");
    fctx->kv_type = (kv_f32_env && std::strcmp(kv_f32_env, "1") == 0) ? GGML_TYPE_F32 : GGML_TYPE_F16;

    std::vector<ggml_backend_t> backends;
    if (fctx->gpu_backend) {
        backends.push_back(fctx->gpu_backend);
    }
    backends.push_back(fctx->cpu_backend);
    fctx->sched = ggml_backend_sched_new(backends.data(), nullptr, static_cast<int>(backends.size()), 16384, false, true);
    if (!fctx->sched) {
        cleanup_gguf();
        set_err(err_buf, err_cap, "Failed to create ggml backend scheduler");
        return nullptr;
    }

    const int64_t n_tensors = gguf_get_n_tensors(gctx);
    size_t base_gpu_bytes = 0;
    std::array<size_t, kEncLayers> enc_layer_bytes{};
    for (int64_t i = 0; i < n_tensors; ++i) {
        const char * name = gguf_get_tensor_name(gctx, i);
        ggml_tensor * src = ggml_get_tensor(meta_ctx, name);
        if (!src) {
            cleanup_gguf();
            set_err(err_buf, err_cap, std::string("Failed to lookup tensor in meta_ctx: ") + name);
            return nullptr;
        }
        const int layer = parse_enc_layer_idx(name);
        const size_t nb = ggml_nbytes(src);
        if (layer < 0) {
            base_gpu_bytes += nb;
        } else {
            enc_layer_bytes[static_cast<size_t>(layer)] += nb;
        }
    }

    auto reset_weight_allocs = [&]() {
        if (fctx->kv_buf) {
            ggml_backend_buffer_free(fctx->kv_buf);
            fctx->kv_buf = nullptr;
            fctx->kv_k = nullptr;
            fctx->kv_v = nullptr;
        }
        if (fctx->kv_ctx) {
            ggml_free(fctx->kv_ctx);
            fctx->kv_ctx = nullptr;
        }
        fctx->max_kv_ctx = 0;
        if (fctx->cpu_weights_buf) {
            ggml_backend_buffer_free(fctx->cpu_weights_buf);
            fctx->cpu_weights_buf = nullptr;
        }
        if (fctx->cpu_weights_ctx) {
            ggml_free(fctx->cpu_weights_ctx);
            fctx->cpu_weights_ctx = nullptr;
        }
        if (fctx->weights_buf) {
            ggml_backend_buffer_free(fctx->weights_buf);
            fctx->weights_buf = nullptr;
        }
        if (fctx->weights_ctx) {
            ggml_free(fctx->weights_ctx);
            fctx->weights_ctx = nullptr;
        }
    };

    auto try_alloc_weights = [&](
        int gpu_layers,
        bool on_gpu,
        std::vector<std::pair<ggml_tensor *, int64_t>> & to_load_out,
        std::string & fail_err) -> bool {
        reset_weight_allocs();
        to_load_out.clear();
        to_load_out.reserve(static_cast<size_t>(n_tensors));

        size_t gpu_count = 0;
        size_t cpu_count = 0;
        for (int64_t i = 0; i < n_tensors; ++i) {
            const char * name = gguf_get_tensor_name(gctx, i);
            const int layer = parse_enc_layer_idx(name);
            if (!on_gpu || (layer >= 0 && layer >= gpu_layers)) {
                ++cpu_count;
            } else {
                ++gpu_count;
            }
        }

        const size_t primary_count = on_gpu ? gpu_count : static_cast<size_t>(n_tensors);
        struct ggml_init_params wparams = {
            /*.mem_size   =*/ ggml_tensor_overhead() * (primary_count + 64),
            /*.mem_buffer =*/ nullptr,
            /*.no_alloc   =*/ true,
        };
        fctx->weights_ctx = ggml_init(wparams);
        if (!fctx->weights_ctx) {
            fail_err = "Failed to allocate weight metadata context";
            return false;
        }

        if (on_gpu && cpu_count > 0) {
            struct ggml_init_params cparams = {
                /*.mem_size   =*/ ggml_tensor_overhead() * (cpu_count + 64),
                /*.mem_buffer =*/ nullptr,
                /*.no_alloc   =*/ true,
            };
            fctx->cpu_weights_ctx = ggml_init(cparams);
            if (!fctx->cpu_weights_ctx) {
                fail_err = "Failed to allocate CPU overflow weight metadata context";
                reset_weight_allocs();
                return false;
            }
        }

        for (int64_t i = 0; i < n_tensors; ++i) {
            const char * name = gguf_get_tensor_name(gctx, i);
            ggml_tensor * src = ggml_get_tensor(meta_ctx, name);
            const int layer = parse_enc_layer_idx(name);
            const bool place_on_cpu = on_gpu && layer >= 0 && layer >= gpu_layers;
            ggml_context * target_ctx = place_on_cpu ? fctx->cpu_weights_ctx : fctx->weights_ctx;
            ggml_tensor * dst = ggml_dup_tensor(target_ctx, src);
            ggml_set_name(dst, name);
            to_load_out.emplace_back(dst, i);
        }

        std::string bind_err;
        if (!bind_all_weights(fctx.get(), fctx->weights_ctx, fctx->cpu_weights_ctx, bind_err)) {
            fail_err = bind_err;
            reset_weight_allocs();
            return false;
        }

        ggml_backend_t primary_backend = on_gpu ? fctx->gpu_backend : fctx->cpu_backend;
        fctx->weights_buf = ggml_backend_alloc_ctx_tensors(fctx->weights_ctx, primary_backend);
        if (!fctx->weights_buf) {
            fail_err = "Failed to allocate backend buffer for GGUF weights";
            reset_weight_allocs();
            return false;
        }
        ggml_backend_buffer_set_usage(fctx->weights_buf, GGML_BACKEND_BUFFER_USAGE_WEIGHTS);

        if (!ensure_kv_cache(fctx.get(), 2048, fail_err)) {
            reset_weight_allocs();
            return false;
        }

        if (fctx->cpu_weights_ctx) {
            fctx->cpu_weights_buf = ggml_backend_alloc_ctx_tensors(fctx->cpu_weights_ctx, fctx->cpu_backend);
            if (!fctx->cpu_weights_buf) {
                fail_err = "Failed to allocate CPU overflow buffer for GGUF weights";
                reset_weight_allocs();
                return false;
            }
            ggml_backend_buffer_set_usage(fctx->cpu_weights_buf, GGML_BACKEND_BUFFER_USAGE_WEIGHTS);
        }

        return true;
    };

    std::vector<std::pair<ggml_tensor *, int64_t>> to_load;
    std::string alloc_err;
    if (fctx->gpu_backend && chosen_gpu_dev) {
        size_t free_vram = 0;
        size_t total_vram = 0;
        ggml_backend_dev_memory(chosen_gpu_dev, &free_vram, &total_vram);

        int try_layers = kEncLayers;
        if (const char * gl_env = std::getenv("FRONTIER_GPU_LAYERS"); gl_env && gl_env[0]) {
            char * endp = nullptr;
            const long v = std::strtol(gl_env, &endp, 10);
            if (endp != gl_env && *endp == '\0' && v >= 0 && v <= kEncLayers) {
                try_layers = static_cast<int>(v);
            }
        } else if (free_vram > 0) {
            constexpr size_t kHeadroom = 1152ULL * 1024ULL * 1024ULL;
            if (free_vram <= kHeadroom + base_gpu_bytes) {
                try_layers = -1;
            } else {
                const size_t budget = free_vram - kHeadroom;
                size_t used = base_gpu_bytes;
                try_layers = 0;
                for (int i = 0; i < kEncLayers; ++i) {
                    if (used + enc_layer_bytes[static_cast<size_t>(i)] > budget) {
                        break;
                    }
                    used += enc_layer_bytes[static_cast<size_t>(i)];
                    try_layers = i + 1;
                }
            }
        }

        bool allocated_gpu = false;
        while (try_layers >= 0) {
            if (try_alloc_weights(try_layers, true, to_load, alloc_err)) {
                fctx->gpu_enc_layers = try_layers;
                allocated_gpu = true;
                if (try_layers < kEncLayers) {
                    std::fprintf(
                        stderr,
                        "frontier: GPU hybrid offload (%d/%d encoder layers + decoder on GPU)\n",
                        try_layers,
                        kEncLayers);
                }
                break;
            }
            if (try_layers > 16) {
                try_layers -= 16;
            } else if (try_layers > 0) {
                try_layers = 0;
            } else {
                break;
            }
        }

        if (!allocated_gpu) {
            ggml_backend_sched_free(fctx->sched);
            fctx->sched = nullptr;
            ggml_backend_free(fctx->gpu_backend);
            fctx->gpu_backend = nullptr;
            fctx->is_gpu = false;
            fctx->gpu_enc_layers = 0;
            fctx->compute_backend = fctx->cpu_backend;
            ggml_backend_t cpu_only[1] = {fctx->cpu_backend};
            fctx->sched = ggml_backend_sched_new(cpu_only, nullptr, 1, 16384, false, true);
            if (!fctx->sched || !try_alloc_weights(0, false, to_load, alloc_err)) {
                cleanup_gguf();
                set_err(err_buf, err_cap, alloc_err.empty() ? "Failed to allocate CPU weights after GPU fallback" : alloc_err);
                return nullptr;
            }
        }
    } else {
        if (!try_alloc_weights(0, false, to_load, alloc_err)) {
            cleanup_gguf();
            set_err(err_buf, err_cap, alloc_err);
            return nullptr;
        }
    }

    const uint64_t data_off = static_cast<uint64_t>(gguf_get_data_offset(gctx));
    bool loaded_via_mmap = false;
#ifndef _WIN32
    int fd = ::open(gguf_path, O_RDONLY);
    if (fd >= 0) {
        struct stat st {};
        if (::fstat(fd, &st) == 0 && st.st_size > 0) {
            const size_t file_size = static_cast<size_t>(st.st_size);
            void * mapped = ::mmap(nullptr, file_size, PROT_READ, MAP_PRIVATE, fd, 0);
            if (mapped != MAP_FAILED) {
#ifdef MADV_SEQUENTIAL
                ::madvise(mapped, file_size, MADV_SEQUENTIAL);
#endif
                const auto * base = static_cast<const uint8_t *>(mapped);
                for (const auto & item : to_load) {
                    ggml_tensor * dst = item.first;
                    const int64_t idx = item.second;
                    const size_t nbytes = ggml_nbytes(dst);
                    const uint64_t off = data_off + static_cast<uint64_t>(gguf_get_tensor_offset(gctx, idx));
                    if (off > file_size || nbytes > file_size - off) {
                        ::munmap(mapped, file_size);
                        ::close(fd);
                        cleanup_gguf();
                        set_err(err_buf, err_cap, std::string("Truncated GGUF tensor bytes for ") + ggml_get_name(dst));
                        return nullptr;
                    }
                    ggml_backend_tensor_set(dst, base + off, 0, nbytes);
                }
                ::munmap(mapped, file_size);
                loaded_via_mmap = true;
            }
        }
        ::close(fd);
    }
#endif
    if (!loaded_via_mmap) {
        FILE * fp = std::fopen(gguf_path, "rb");
        if (!fp) {
            cleanup_gguf();
            set_err(err_buf, err_cap, std::string("Cannot reopen GGUF for streaming weights: ") + gguf_path);
            return nullptr;
        }
        std::vector<uint8_t> scratch;
        for (const auto & item : to_load) {
            ggml_tensor * dst = item.first;
            const int64_t idx = item.second;
            const size_t nbytes = ggml_nbytes(dst);
            const uint64_t off = data_off + static_cast<uint64_t>(gguf_get_tensor_offset(gctx, idx));
            if (scratch.size() < nbytes) {
                scratch.resize(nbytes);
            }
            if (!seek_file(fp, off) || std::fread(scratch.data(), 1, nbytes, fp) != nbytes) {
                std::fclose(fp);
                cleanup_gguf();
                set_err(err_buf, err_cap, std::string("Failed reading tensor bytes for ") + ggml_get_name(dst));
                return nullptr;
            }
            ggml_backend_tensor_set(dst, scratch.data(), 0, nbytes);
        }
        std::fclose(fp);
    }
    cleanup_gguf();

    return fctx.release();
}

extern "C" void frontier_free(frontier_ctx * ctx) {
    delete ctx;
}

extern "C" int frontier_is_gpu(const frontier_ctx * ctx) {
    return (ctx && ctx->is_gpu) ? 1 : 0;
}

extern "C" int frontier_transcribe(
    frontier_ctx * ctx,
    const float * pcm_16khz,
    int n_samples,
    char * out_utf8,
    size_t out_cap,
    char * err_buf,
    size_t err_cap) {
    if (!ctx || !out_utf8 || out_cap == 0) {
        set_err(err_buf, err_cap, "Invalid frontier_transcribe arguments");
        return -1;
    }
    out_utf8[0] = '\0';
    if (!pcm_16khz || n_samples <= 0) {
        return 0;
    }

    const int n_frames = compute_fe_frames(n_samples);
    if (n_frames <= 0) {
        return 0;
    }

    std::lock_guard<std::mutex> lock(ctx->mu);

    const char * dump_dir = std::getenv("FRONTIER_DUMP_DIR");
    const bool dump_debug = dump_dir && dump_dir[0];

    // 1. Exact fairseq2 F.layer_norm(waveform, waveform.shape, eps=1e-5)
    double sum = 0.0;
    for (int i = 0; i < n_samples; ++i) {
        sum += static_cast<double>(pcm_16khz[i]);
    }
    const double mean = sum / static_cast<double>(n_samples);
    double var_sum = 0.0;
    for (int i = 0; i < n_samples; ++i) {
        const double d = static_cast<double>(pcm_16khz[i]) - mean;
        var_sum += d * d;
    }
    const double inv_std = 1.0 / std::sqrt(var_sum / static_cast<double>(n_samples) + 1e-5);
    std::vector<float> norm_wav(static_cast<size_t>(n_samples));
    for (int i = 0; i < n_samples; ++i) {
        norm_wav[i] = static_cast<float>((static_cast<double>(pcm_16khz[i]) - mean) * inv_std);
    }
    dump_f32_file(dump_dir, "norm_wav.bin", norm_wav.data(), norm_wav.size());

    // 2. Encode graph: feature extractor + pos conv + 128-layer encoder + enc_proj
    const size_t enc_meta_bytes = ggml_tensor_overhead() * 16384 + ggml_graph_overhead_custom(16384, false);
    if (ctx->gbuf.size() < enc_meta_bytes) {
        ctx->gbuf.resize(enc_meta_bytes);
    }
    ggml_context * gctx = ggml_init({enc_meta_bytes, ctx->gbuf.data(), true});
    if (!gctx) {
        set_err(err_buf, err_cap, "Failed to create encoder graph context");
        return -1;
    }
    ggml_cgraph * gf = ggml_new_graph_custom(gctx, 16384, false);
    EncodeGraphOutputs enc_io = build_encode_graph(ctx, gctx, gf, n_samples, n_frames, dump_debug);

    ggml_backend_sched_reset(ctx->sched);
    if (!ggml_backend_sched_alloc_graph(ctx->sched, gf)) {
        ggml_free(gctx);
        set_err(err_buf, err_cap, "Failed to allocate encoder compute graph");
        return -1;
    }
    ggml_backend_tensor_set(enc_io.wav_in, norm_wav.data(), 0, norm_wav.size() * sizeof(float));
    if (ggml_backend_sched_graph_compute(ctx->sched, gf) != GGML_STATUS_SUCCESS) {
        ggml_free(gctx);
        set_err(err_buf, err_cap, "Encoder compute graph failed");
        return -1;
    }

    std::vector<float> enc_proj_host(static_cast<size_t>(ctx->hp.dec_dim) * n_frames);
    ggml_backend_tensor_get(enc_io.enc_proj_out, enc_proj_host.data(), 0, enc_proj_host.size() * sizeof(float));

    if (dump_debug) {
        std::vector<float> tmp(ggml_nelements(enc_io.fe_out));
        ggml_backend_tensor_get(enc_io.fe_out, tmp.data(), 0, tmp.size() * sizeof(float));
        dump_f32_file(dump_dir, "fe_out.bin", tmp.data(), tmp.size());

        tmp.resize(ggml_nelements(enc_io.enc_in));
        ggml_backend_tensor_get(enc_io.enc_in, tmp.data(), 0, tmp.size() * sizeof(float));
        dump_f32_file(dump_dir, "enc_in.bin", tmp.data(), tmp.size());

        tmp.resize(ggml_nelements(enc_io.enc_l0));
        ggml_backend_tensor_get(enc_io.enc_l0, tmp.data(), 0, tmp.size() * sizeof(float));
        dump_f32_file(dump_dir, "enc_l0.bin", tmp.data(), tmp.size());

        dump_f32_file(dump_dir, "enc_proj.bin", enc_proj_host.data(), enc_proj_host.size());
    }
    ggml_free(gctx);

    // 3. Prefill decoder graph over [enc_proj (T), lid_marker, lang_emb_ydd, BOS]
    const int s_prefill = n_frames + 3;
    const int max_gen = std::min(1536, n_frames * 3 + 64);
    std::string kv_err;
    if (!ensure_kv_cache(ctx, s_prefill + max_gen + 16, kv_err)) {
        set_err(err_buf, err_cap, kv_err);
        return -1;
    }

    const size_t dec_meta_bytes = ggml_tensor_overhead() * 4096 + ggml_graph_overhead_custom(4096, false);
    if (ctx->gbuf.size() < dec_meta_bytes) {
        ctx->gbuf.resize(dec_meta_bytes);
    }
    gctx = ggml_init({dec_meta_bytes, ctx->gbuf.data(), true});
    if (!gctx) {
        set_err(err_buf, err_cap, "Failed to create decoder prefill context");
        return -1;
    }
    gf = ggml_new_graph_custom(gctx, 4096, false);
    DecoderGraphIO dec_io = build_decoder_graph(ctx, gctx, gf, true, s_prefill, 0, s_prefill);

    ggml_backend_sched_reset(ctx->sched);
    if (!ggml_backend_sched_alloc_graph(ctx->sched, gf)) {
        ggml_free(gctx);
        set_err(err_buf, err_cap, "Failed to allocate decoder prefill graph");
        return -1;
    }

    ggml_backend_tensor_set(dec_io.enc_proj_in, enc_proj_host.data(), 0, enc_proj_host.size() * sizeof(float));
    const int32_t special_ids[2] = {ctx->hp.lid_marker_id, ctx->hp.bos_id};
    ggml_backend_tensor_set(dec_io.special_ids, special_ids, 0, sizeof(special_ids));
    std::vector<int32_t> pos_vec(static_cast<size_t>(s_prefill));
    for (int i = 0; i < s_prefill; ++i) {
        pos_vec[i] = i;
    }
    ggml_backend_tensor_set(dec_io.pos, pos_vec.data(), 0, pos_vec.size() * sizeof(int32_t));

    std::vector<float> causal_mask(static_cast<size_t>(s_prefill) * s_prefill, 0.0f);
    for (int r = 0; r < s_prefill; ++r) {
        for (int c = r + 1; c < s_prefill; ++c) {
            causal_mask[static_cast<size_t>(r) * s_prefill + c] = -std::numeric_limits<float>::infinity();
        }
    }
    ggml_backend_tensor_set(dec_io.mask, causal_mask.data(), 0, causal_mask.size() * sizeof(float));

    if (ggml_backend_sched_graph_compute(ctx->sched, gf) != GGML_STATUS_SUCCESS) {
        ggml_free(gctx);
        set_err(err_buf, err_cap, "Decoder prefill compute graph failed");
        return -1;
    }

    std::vector<float> logits(static_cast<size_t>(ctx->hp.vocab_size));
    ggml_backend_tensor_get(dec_io.logits, logits.data(), 0, logits.size() * sizeof(float));
    dump_f32_file(dump_dir, "bos_logits.bin", logits.data(), logits.size());
    ggml_free(gctx);

    std::vector<int> generated;
    int next_tok = 0;
    float tok_lp = 0.0f;
    token_logprob(logits, &next_tok, &tok_lp);
    double sum_lp = 0.0;
    int lp_count = 0;
    bool loop_hit = false;

    // 4. Autoregressive cached decode loop
    for (int step = 0; step < max_gen; ++step) {
        if (next_tok == ctx->hp.eos_id) {
            break;
        }
        sum_lp += static_cast<double>(tok_lp);
        lp_count += 1;
        generated.push_back(next_tok);
        if (trim_repeat_loop(generated)) {
            loop_hit = true;
            break;
        }

        const int cur_pos = s_prefill + step;
        const int n_kv = cur_pos + 1;

        gctx = ggml_init({dec_meta_bytes, ctx->gbuf.data(), true});
        if (!gctx) {
            set_err(err_buf, err_cap, "Failed to create decoder step context");
            return -1;
        }
        gf = ggml_new_graph_custom(gctx, 4096, false);
        DecoderGraphIO step_io = build_decoder_graph(ctx, gctx, gf, false, 1, cur_pos, n_kv);

        ggml_backend_sched_reset(ctx->sched);
        if (!ggml_backend_sched_alloc_graph(ctx->sched, gf)) {
            ggml_free(gctx);
            set_err(err_buf, err_cap, "Failed to allocate decoder step graph");
            return -1;
        }
        const int32_t tok_i32 = static_cast<int32_t>(next_tok);
        const int32_t pos_i32 = static_cast<int32_t>(cur_pos);
        ggml_backend_tensor_set(step_io.tok_id, &tok_i32, 0, sizeof(tok_i32));
        ggml_backend_tensor_set(step_io.pos, &pos_i32, 0, sizeof(pos_i32));

        if (ggml_backend_sched_graph_compute(ctx->sched, gf) != GGML_STATUS_SUCCESS) {
            ggml_free(gctx);
            set_err(err_buf, err_cap, "Decoder step compute graph failed");
            return -1;
        }
        ggml_backend_tensor_get(step_io.logits, logits.data(), 0, logits.size() * sizeof(float));
        ggml_free(gctx);

        token_logprob(logits, &next_tok, &tok_lp);
    }

    const float mean_lp = lp_count > 0 ? static_cast<float>(sum_lp / lp_count) : 0.0f;
    if (const char * dbg = std::getenv("FRONTIER_DEBUG_STATS"); dbg && std::strcmp(dbg, "1") == 0) {
        std::fprintf(
            stderr,
            "[frontier_stats] n_samples=%d tokens=%zu raw_tokens=%d mean_lp=%.4f loop=%d\n",
            n_samples,
            generated.size(),
            lp_count,
            mean_lp,
            loop_hit ? 1 : 0);
    }
    const char * no_guard_env = std::getenv("THREE_YIDDISH_NO_SPEECH_GUARD");
    const bool guard_on = !(no_guard_env && std::strcmp(no_guard_env, "1") == 0);
    float min_lp = -0.35f;
    if (const char * lp_env = std::getenv("FRONTIER_MIN_LOGPROB"); lp_env && lp_env[0]) {
        min_lp = std::strtof(lp_env, nullptr);
    }
    float loop_min_lp = -0.16f;
    if (const char * llp_env = std::getenv("FRONTIER_LOOP_MIN_LOGPROB"); llp_env && llp_env[0]) {
        loop_min_lp = std::strtof(llp_env, nullptr);
    }
    if (guard_on && lp_count > 0 && (mean_lp < min_lp || (loop_hit && mean_lp < loop_min_lp))) {
        out_utf8[0] = '\0';
        return 0;
    }

    if (dump_debug) {
        std::string ids_str;
        for (size_t i = 0; i < generated.size(); ++i) {
            if (i > 0) ids_str += ",";
            ids_str += std::to_string(generated[i]);
        }
        ids_str += "\n";
        dump_text_file(dump_dir, "tokens.txt", ids_str);
    }

    std::string text;
    for (int tok : generated) {
        if (tok >= 4 && tok < static_cast<int>(ctx->vocab.size())) {
            text += ctx->vocab[static_cast<size_t>(tok)];
        }
    }

    const size_t copy_n = std::min(text.size(), out_cap - 1);
    std::memcpy(out_utf8, text.data(), copy_n);
    out_utf8[copy_n] = '\0';
    return 0;
}

namespace {

std::string json_escape(const std::string & s) {
    std::string out;
    out.reserve(s.size() + 8);
    for (unsigned char c : s) {
        switch (c) {
            case '"': out += "\\\""; break;
            case '\\': out += "\\\\"; break;
            case '\b': out += "\\b"; break;
            case '\f': out += "\\f"; break;
            case '\n': out += "\\n"; break;
            case '\r': out += "\\r"; break;
            case '\t': out += "\\t"; break;
            default:
                if (c < 0x20) {
                    char buf[8];
                    std::snprintf(buf, sizeof(buf), "\\u%04x", c);
                    out += buf;
                } else {
                    out.push_back(static_cast<char>(c));
                }
        }
    }
    return out;
}

bool get_file_size_bytes(const char * path, uint64_t * out_size) {
    FILE * f = std::fopen(path, "rb");
    if (!f) {
        return false;
    }
#ifdef _WIN32
    const bool ok = _fseeki64(f, 0, SEEK_END) == 0;
    if (ok) {
        const __int64 sz = _ftelli64(f);
        *out_size = sz >= 0 ? static_cast<uint64_t>(sz) : 0;
    }
#else
    const bool ok = fseeko(f, 0, SEEK_END) == 0;
    if (ok) {
        const off_t sz = ftello(f);
        *out_size = sz >= 0 ? static_cast<uint64_t>(sz) : 0;
    }
#endif
    std::fclose(f);
    return ok;
}

std::string get_str_kv_or(const gguf_context * ctx, const char * key, const char * fallback) {
    const int64_t idx = gguf_find_key(ctx, key);
    if (idx >= 0 && gguf_get_kv_type(ctx, idx) == GGUF_TYPE_STRING) {
        const char * v = gguf_get_val_str(ctx, idx);
        if (v) {
            return v;
        }
    }
    return fallback;
}

bool starts_with(const std::string & s, const char * prefix) {
    const size_t n = std::strlen(prefix);
    return s.size() >= n && s.compare(0, n, prefix) == 0;
}

bool ends_with(const std::string & s, const char * suffix) {
    const size_t n = std::strlen(suffix);
    return s.size() >= n && s.compare(s.size() - n, n, suffix) == 0;
}

bool parse_quant_preset(const char * preset, enum ggml_type * enc_type, enum ggml_type * dec_type) {
    if (!preset) {
        return false;
    }
    if (std::strcmp(preset, "q8_0") == 0) {
        *enc_type = GGML_TYPE_Q8_0;
        *dec_type = GGML_TYPE_Q8_0;
        return true;
    }
    if (std::strcmp(preset, "hybrid_q6_k") == 0) {
        *enc_type = GGML_TYPE_Q6_K;
        *dec_type = GGML_TYPE_Q8_0;
        return true;
    }
    if (std::strcmp(preset, "q6_k") == 0) {
        *enc_type = GGML_TYPE_Q6_K;
        *dec_type = GGML_TYPE_Q6_K;
        return true;
    }
    if (std::strcmp(preset, "hybrid_q5_k") == 0) {
        *enc_type = GGML_TYPE_Q5_K;
        *dec_type = GGML_TYPE_Q8_0;
        return true;
    }
    if (std::strcmp(preset, "q5_k") == 0) {
        *enc_type = GGML_TYPE_Q5_K;
        *dec_type = GGML_TYPE_Q5_K;
        return true;
    }
    if (std::strcmp(preset, "hybrid_q4_k") == 0) {
        *enc_type = GGML_TYPE_Q4_K;
        *dec_type = GGML_TYPE_Q8_0;
        return true;
    }
    if (std::strcmp(preset, "hybrid_q4_k_q6") == 0) {
        *enc_type = GGML_TYPE_Q4_K;
        *dec_type = GGML_TYPE_Q6_K;
        return true;
    }
    if (std::strcmp(preset, "hybrid_iq4_xs") == 0) {
        *enc_type = GGML_TYPE_IQ4_XS;
        *dec_type = GGML_TYPE_Q8_0;
        return true;
    }
    if (std::strcmp(preset, "hybrid_iq4_nl") == 0) {
        *enc_type = GGML_TYPE_IQ4_NL;
        *dec_type = GGML_TYPE_Q8_0;
        return true;
    }
    return false;
}

bool is_enc_gemm_weight(const std::string & name) {
    if (!starts_with(name, "enc.") || !ends_with(name, ".weight")) {
        return false;
    }
    return ends_with(name, ".wq.weight") || ends_with(name, ".wk.weight") ||
           ends_with(name, ".wv.weight") || ends_with(name, ".wo.weight") ||
           ends_with(name, ".ffn_up.weight") || ends_with(name, ".ffn_down.weight");
}

bool is_dec_gemm_weight(const std::string & name) {
    if (!starts_with(name, "dec.") || !ends_with(name, ".weight")) {
        return false;
    }
    return ends_with(name, ".wq.weight") || ends_with(name, ".wk.weight") ||
           ends_with(name, ".wv.weight") || ends_with(name, ".wo.weight") ||
           ends_with(name, ".w_gate.weight") || ends_with(name, ".w_up.weight") ||
           ends_with(name, ".w_down.weight");
}

bool load_imatrix_file(
    const char * path,
    std::unordered_map<std::string, std::vector<float>> & out,
    std::string & err) {
    FILE * f = std::fopen(path, "rb");
    if (!f) {
        err = std::string("Cannot open imatrix file: ") + path;
        return false;
    }
    char magic[4] = {};
    uint32_t version = 0;
    uint32_t n_entries = 0;
    if (std::fread(magic, 1, 4, f) != 4 || std::memcmp(magic, "3YIM", 4) != 0 ||
        std::fread(&version, sizeof(uint32_t), 1, f) != 1 || version != 1 ||
        std::fread(&n_entries, sizeof(uint32_t), 1, f) != 1) {
        std::fclose(f);
        err = "Invalid 3YIM imatrix header";
        return false;
    }
    for (uint32_t i = 0; i < n_entries; ++i) {
        uint32_t name_len = 0;
        if (std::fread(&name_len, sizeof(uint32_t), 1, f) != 1 || name_len == 0 || name_len > 1024) {
            std::fclose(f);
            err = "Corrupt imatrix tensor name length";
            return false;
        }
        std::string name(name_len, '\0');
        uint32_t dim = 0;
        if (std::fread(&name[0], 1, name_len, f) != name_len ||
            std::fread(&dim, sizeof(uint32_t), 1, f) != 1 || dim == 0 || dim > 1048576) {
            std::fclose(f);
            err = "Corrupt imatrix entry metadata";
            return false;
        }
        std::vector<float> vals(dim);
        if (std::fread(vals.data(), sizeof(float), dim, f) != dim) {
            std::fclose(f);
            err = "Truncated imatrix vector data";
            return false;
        }
        out.emplace(std::move(name), std::move(vals));
    }
    std::fclose(f);
    return true;
}

} // namespace

extern "C" int frontier_inspect_gguf(
    const char * gguf_path,
    char * out_json,
    size_t out_cap,
    char * err_buf,
    size_t err_cap) {
    if (!gguf_path || !gguf_path[0] || !out_json || out_cap == 0) {
        set_err(err_buf, err_cap, "Invalid frontier_inspect_gguf arguments");
        return -1;
    }
    out_json[0] = '\0';

    uint64_t file_bytes = 0;
    if (!get_file_size_bytes(gguf_path, &file_bytes)) {
        set_err(err_buf, err_cap, std::string("Cannot stat GGUF file: ") + gguf_path);
        return -1;
    }

    struct ggml_context * meta_ctx = nullptr;
    struct gguf_init_params gparams = {true, &meta_ctx};
    struct gguf_context * gctx = gguf_init_from_file(gguf_path, gparams);
    if (!gctx || !meta_ctx) {
        if (meta_ctx) ggml_free(meta_ctx);
        if (gctx) gguf_free(gctx);
        set_err(err_buf, err_cap, std::string("Cannot open GGUF file: ") + gguf_path);
        return -1;
    }

    const std::string arch = get_str_kv_or(gctx, "general.architecture", "unknown");
    const std::string name = get_str_kv_or(gctx, "general.name", "");
    const std::string file_type = get_str_kv_or(gctx, "general.file_type", "unknown");
    const std::string lang_code = get_str_kv_or(gctx, "frontier.lang_code", "");
    int32_t enc_layers = 0, dec_layers = 0, vocab_size = 0;
    get_u32_kv(gctx, "frontier.enc_layers", &enc_layers);
    get_u32_kv(gctx, "frontier.dec_layers", &dec_layers);
    get_u32_kv(gctx, "frontier.vocab_size", &vocab_size);

    std::string enc_quant = "unknown";
    std::string dec_quant = "unknown";
    if (ggml_tensor * t = ggml_get_tensor(meta_ctx, "enc.0.wq.weight")) {
        enc_quant = ggml_type_name(t->type);
    }
    if (ggml_tensor * t = ggml_get_tensor(meta_ctx, "dec.0.wq.weight")) {
        dec_quant = ggml_type_name(t->type);
    }

    struct Tally {
        int64_t count = 0;
        uint64_t bytes = 0;
    };
    std::unordered_map<std::string, Tally> by_type;
    std::vector<std::string> type_order;
    const int64_t n_tensors = gguf_get_n_tensors(gctx);
    for (int64_t i = 0; i < n_tensors; ++i) {
        const char * tname = gguf_get_tensor_name(gctx, i);
        ggml_tensor * t = ggml_get_tensor(meta_ctx, tname);
        if (!t) {
            continue;
        }
        const std::string tn = ggml_type_name(t->type);
        auto it = by_type.find(tn);
        if (it == by_type.end()) {
            type_order.push_back(tn);
            it = by_type.emplace(tn, Tally{}).first;
        }
        it->second.count += 1;
        it->second.bytes += static_cast<uint64_t>(ggml_nbytes(t));
    }

    std::string json = "{";
    json += "\"architecture\":\"" + json_escape(arch) + "\"";
    json += ",\"name\":\"" + json_escape(name) + "\"";
    json += ",\"file_type\":\"" + json_escape(file_type) + "\"";
    json += ",\"lang_code\":\"" + json_escape(lang_code) + "\"";
    json += ",\"enc_layers\":" + std::to_string(enc_layers);
    json += ",\"dec_layers\":" + std::to_string(dec_layers);
    json += ",\"vocab_size\":" + std::to_string(vocab_size);
    json += ",\"n_tensors\":" + std::to_string(n_tensors);
    json += ",\"file_bytes\":" + std::to_string(file_bytes);
    json += ",\"enc_quant\":\"" + json_escape(enc_quant) + "\"";
    json += ",\"dec_quant\":\"" + json_escape(dec_quant) + "\"";
    json += ",\"dtypes\":{";
    for (size_t i = 0; i < type_order.size(); ++i) {
        if (i > 0) json += ",";
        const auto & tn = type_order[i];
        const auto & tally = by_type[tn];
        json += "\"" + json_escape(tn) + "\":{\"count\":" + std::to_string(tally.count) +
                ",\"bytes\":" + std::to_string(tally.bytes) + "}";
    }
    json += "}}";

    ggml_free(meta_ctx);
    gguf_free(gctx);

    if (json.size() >= out_cap) {
        set_err(err_buf, err_cap, "Inspect JSON buffer too small");
        return -1;
    }
    std::memcpy(out_json, json.data(), json.size() + 1);
    return 0;
}

extern "C" int frontier_quantize_gguf(
    const char * in_gguf_path,
    const char * out_gguf_path,
    const char * preset,
    const char * imatrix_path,
    int n_threads,
    char * err_buf,
    size_t err_cap) {
    if (!in_gguf_path || !in_gguf_path[0] || !out_gguf_path || !out_gguf_path[0]) {
        set_err(err_buf, err_cap, "Invalid frontier_quantize_gguf paths");
        return -1;
    }
    enum ggml_type enc_type = GGML_TYPE_Q8_0;
    enum ggml_type dec_type = GGML_TYPE_Q8_0;
    if (!parse_quant_preset(preset, &enc_type, &dec_type)) {
        set_err(
            err_buf,
            err_cap,
            std::string("Unknown preset '") + (preset ? preset : "") +
                "'. Supported: q8_0, hybrid_q6_k, q6_k, hybrid_q5_k, q5_k, hybrid_q4_k, hybrid_q4_k_q6, hybrid_iq4_xs, hybrid_iq4_nl");
        return -1;
    }

    std::unordered_map<std::string, std::vector<float>> imatrix;
    if (imatrix_path && imatrix_path[0]) {
        std::string im_err;
        if (!load_imatrix_file(imatrix_path, imatrix, im_err)) {
            set_err(err_buf, err_cap, im_err);
            return -1;
        }
    }
    if ((ggml_quantize_requires_imatrix(enc_type) || ggml_quantize_requires_imatrix(dec_type)) &&
        imatrix.empty()) {
        set_err(err_buf, err_cap, std::string("Preset '") + preset + "' requires an --imatrix file");
        return -1;
    }

    struct ggml_context * in_meta = nullptr;
    struct gguf_init_params gparams = {true, &in_meta};
    struct gguf_context * in_gguf = gguf_init_from_file(in_gguf_path, gparams);
    if (!in_gguf || !in_meta) {
        if (in_meta) ggml_free(in_meta);
        if (in_gguf) gguf_free(in_gguf);
        set_err(err_buf, err_cap, std::string("Cannot open input GGUF: ") + in_gguf_path);
        return -1;
    }

    const int64_t n_tensors = gguf_get_n_tensors(in_gguf);
    struct ggml_init_params out_params = {
        /*.mem_size   =*/ ggml_tensor_overhead() * static_cast<size_t>(n_tensors + 64),
        /*.mem_buffer =*/ nullptr,
        /*.no_alloc   =*/ true,
    };
    struct ggml_context * out_meta = ggml_init(out_params);
    struct gguf_context * out_gguf = gguf_init_empty();
    if (!out_meta || !out_gguf) {
        if (out_meta) ggml_free(out_meta);
        if (out_gguf) gguf_free(out_gguf);
        ggml_free(in_meta);
        gguf_free(in_gguf);
        set_err(err_buf, err_cap, "Failed allocating output GGUF metadata contexts");
        return -1;
    }

    gguf_set_kv(out_gguf, in_gguf);
    gguf_set_val_str(out_gguf, "general.file_type", preset);

    struct TensorPlan {
        int64_t idx;
        std::string name;
        ggml_tensor * src;
        ggml_tensor * dst;
        enum ggml_type dst_type;
        bool quantize;
    };
    std::vector<TensorPlan> plans;
    plans.reserve(static_cast<size_t>(n_tensors));

    for (int64_t i = 0; i < n_tensors; ++i) {
        const char * tname = gguf_get_tensor_name(in_gguf, i);
        ggml_tensor * src_t = ggml_get_tensor(in_meta, tname);
        if (!src_t) {
            gguf_free(out_gguf);
            ggml_free(out_meta);
            ggml_free(in_meta);
            gguf_free(in_gguf);
            set_err(err_buf, err_cap, std::string("Missing tensor in input GGUF: ") + tname);
            return -1;
        }
        const std::string name_s(tname);
        enum ggml_type target_type = src_t->type;
        bool do_quant = false;
        if (ggml_n_dims(src_t) == 2 && (src_t->type == GGML_TYPE_F32 || src_t->type == GGML_TYPE_F16)) {
            if (is_enc_gemm_weight(name_s)) {
                target_type = enc_type;
                do_quant = true;
            } else if (is_dec_gemm_weight(name_s)) {
                target_type = dec_type;
                do_quant = true;
            }
        }
        ggml_tensor * dst_t = do_quant
            ? ggml_new_tensor_2d(out_meta, target_type, src_t->ne[0], src_t->ne[1])
            : ggml_dup_tensor(out_meta, src_t);
        ggml_set_name(dst_t, tname);
        gguf_add_tensor(out_gguf, dst_t);
        plans.push_back(TensorPlan{i, name_s, src_t, dst_t, target_type, do_quant});
    }

    const std::string tmp_path = std::string(out_gguf_path) + ".tmp";
    if (!gguf_write_to_file(out_gguf, tmp_path.c_str(), true)) {
        gguf_free(out_gguf);
        ggml_free(out_meta);
        ggml_free(in_meta);
        gguf_free(in_gguf);
        set_err(err_buf, err_cap, std::string("Failed writing GGUF header: ") + tmp_path);
        return -1;
    }

    FILE * fin = std::fopen(in_gguf_path, "rb");
    FILE * fout = std::fopen(tmp_path.c_str(), "r+b");
    if (!fin || !fout) {
        if (fin) std::fclose(fin);
        if (fout) std::fclose(fout);
        std::remove(tmp_path.c_str());
        gguf_free(out_gguf);
        ggml_free(out_meta);
        ggml_free(in_meta);
        gguf_free(in_gguf);
        set_err(err_buf, err_cap, "Failed opening files for streaming GGUF quantization");
        return -1;
    }

    ggml_quantize_init(enc_type);
    if (dec_type != enc_type) {
        ggml_quantize_init(dec_type);
    }

    const uint64_t in_data_off = static_cast<uint64_t>(gguf_get_data_offset(in_gguf));
    const uint64_t out_data_off = static_cast<uint64_t>(gguf_get_meta_size(out_gguf));
    const size_t align = std::max<size_t>(1, gguf_get_alignment(out_gguf));
    const int threads = std::max(1, n_threads);

    std::vector<uint8_t> raw_buf;
    std::vector<float> f32_buf;
    std::vector<uint8_t> quant_buf;
    uint64_t cur_end = out_data_off;
    bool ok = true;
    std::string io_err;

    for (const auto & plan : plans) {
        const size_t src_bytes = ggml_nbytes(plan.src);
        const uint64_t in_off = in_data_off + static_cast<uint64_t>(gguf_get_tensor_offset(in_gguf, plan.idx));
        const uint64_t out_off = out_data_off + static_cast<uint64_t>(gguf_get_tensor_offset(out_gguf, plan.idx));
        if (raw_buf.size() < src_bytes) {
            raw_buf.resize(src_bytes);
        }
        if (!seek_file(fin, in_off) || std::fread(raw_buf.data(), 1, src_bytes, fin) != src_bytes) {
            io_err = std::string("Failed reading source tensor ") + plan.name;
            ok = false;
            break;
        }

        const uint8_t * write_ptr = raw_buf.data();
        size_t write_bytes = src_bytes;

        if (plan.quantize) {
            const int64_t n_per_row = plan.src->ne[0];
            const int64_t nrows = ggml_nrows(plan.src);
            const int64_t n_elems = n_per_row * nrows;
            if (n_per_row % ggml_blck_size(plan.dst_type) != 0) {
                io_err = std::string("Incompatible row size for quantizing ") + plan.name;
                ok = false;
                break;
            }
            const float * f32_ptr = nullptr;
            if (plan.src->type == GGML_TYPE_F32) {
                f32_ptr = reinterpret_cast<const float *>(raw_buf.data());
            } else {
                if (f32_buf.size() < static_cast<size_t>(n_elems)) {
                    f32_buf.resize(static_cast<size_t>(n_elems));
                }
                ggml_fp16_to_fp32_row(
                    reinterpret_cast<const ggml_fp16_t *>(raw_buf.data()),
                    f32_buf.data(),
                    n_elems);
                f32_ptr = f32_buf.data();
            }

            const float * imat_ptr = nullptr;
            if (!imatrix.empty()) {
                auto it = imatrix.find(plan.name);
                if (it != imatrix.end() && static_cast<int64_t>(it->second.size()) == n_per_row) {
                    imat_ptr = it->second.data();
                } else if (ggml_quantize_requires_imatrix(plan.dst_type)) {
                    io_err = std::string("Missing imatrix entry matching shape for ") + plan.name;
                    ok = false;
                    break;
                }
            }

            const size_t row_bytes = ggml_row_size(plan.dst_type, n_per_row);
            write_bytes = static_cast<size_t>(nrows) * row_bytes;
            if (quant_buf.size() < write_bytes) {
                quant_buf.resize(write_bytes);
            }

            const int active_threads = static_cast<int>(std::min<int64_t>(threads, nrows));
            if (active_threads <= 1) {
                const size_t got = ggml_quantize_chunk(
                    plan.dst_type, f32_ptr, quant_buf.data(), 0, nrows, n_per_row, imat_ptr);
                if (got != write_bytes) {
                    io_err = std::string("Quantized byte count mismatch for ") + plan.name;
                    ok = false;
                    break;
                }
            } else {
                std::vector<std::thread> pool;
                pool.reserve(static_cast<size_t>(active_threads));
                for (int t = 0; t < active_threads; ++t) {
                    const int64_t r0 = (nrows * t) / active_threads;
                    const int64_t r1 = (nrows * (t + 1)) / active_threads;
                    const int64_t chunk = r1 - r0;
                    if (chunk <= 0) continue;
                    pool.emplace_back([&, r0, chunk]() {
                        ggml_quantize_chunk(
                            plan.dst_type,
                            f32_ptr,
                            quant_buf.data(),
                            r0 * n_per_row,
                            chunk,
                            n_per_row,
                            imat_ptr);
                    });
                }
                for (auto & th : pool) {
                    th.join();
                }
            }
            write_ptr = quant_buf.data();
        }

        if (out_off > cur_end) {
            std::vector<uint8_t> zeros(static_cast<size_t>(out_off - cur_end), 0);
            if (!seek_file(fout, cur_end) || std::fwrite(zeros.data(), 1, zeros.size(), fout) != zeros.size()) {
                io_err = "Failed writing alignment padding";
                ok = false;
                break;
            }
        }
        if (!seek_file(fout, out_off) || std::fwrite(write_ptr, 1, write_bytes, fout) != write_bytes) {
            io_err = std::string("Failed writing tensor ") + plan.name;
            ok = false;
            break;
        }
        cur_end = out_off + write_bytes;
    }

    if (ok) {
        const size_t rem = static_cast<size_t>((cur_end - out_data_off) % align);
        if (rem != 0) {
            std::vector<uint8_t> zeros(align - rem, 0);
            if (!seek_file(fout, cur_end) || std::fwrite(zeros.data(), 1, zeros.size(), fout) != zeros.size()) {
                io_err = "Failed writing final GGUF alignment padding";
                ok = false;
            }
        }
    }

    std::fclose(fin);
    std::fclose(fout);
    ggml_quantize_free();
    gguf_free(out_gguf);
    ggml_free(out_meta);
    ggml_free(in_meta);
    gguf_free(in_gguf);

    if (!ok) {
        std::remove(tmp_path.c_str());
        set_err(err_buf, err_cap, io_err);
        return -1;
    }
    if (std::rename(tmp_path.c_str(), out_gguf_path) != 0) {
        std::remove(tmp_path.c_str());
        set_err(err_buf, err_cap, std::string("Failed renaming output GGUF to ") + out_gguf_path);
        return -1;
    }
    return 0;
}
