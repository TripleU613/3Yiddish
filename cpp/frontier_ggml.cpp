#include "frontier_ggml.h"

#include "ggml-alloc.h"
#include "ggml-backend.h"
#include "ggml.h"
#include "gguf.h"

#include <algorithm>
#include <array>
#include <cctype>
#include <chrono>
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
#include <unordered_set>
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
constexpr int kMaxEncLayers = 128;
constexpr int kMaxDecLayers = 32;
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

    std::vector<EncLayerWeights> enc;
    ggml_tensor * enc_ln_w = nullptr;
    ggml_tensor * enc_ln_b = nullptr;
    ggml_tensor * enc_proj_w = nullptr;
    ggml_tensor * enc_proj_b = nullptr;

    ggml_tensor * proj_layer_weights = nullptr;
    ggml_tensor * proj_in_norm_w = nullptr;
    ggml_tensor * proj_in_norm_b = nullptr;
    ggml_tensor * proj_fc1_w = nullptr;
    ggml_tensor * proj_fc2_w = nullptr;

    ggml_tensor * text_emb_w = nullptr;
    ggml_tensor * lang_emb_ydd = nullptr;
    ggml_tensor * rope_freqs = nullptr;

    std::vector<DecLayerWeights> dec;
    ggml_tensor * dec_norm_w = nullptr;
    ggml_tensor * final_proj_w = nullptr;
};

struct FrontierHParams {
    bool is_speech_llm_llama3 = false;
    int32_t enc_layers = 128;
    int32_t enc_dim = 2048;
    int32_t enc_heads = 16;
    int32_t enc_ffn_dim = 8192;
    int32_t pos_conv_kernel = 128;
    int32_t pos_conv_groups = 16;
    int32_t proj_mix_layers = 8;
    int32_t dec_layers = 12;
    int32_t dec_dim = 4096;
    int32_t dec_heads = 8;
    int32_t dec_kv_heads = 8;
    int32_t dec_ffn_dim = 2816;
    int32_t dec_max_seq_len = 8192;
    float rope_theta = 10000.0f;
    int32_t rope_orig_ctx = 8192;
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

bool get_i32_arr_kv(const gguf_context * ctx, const char * key, std::vector<int32_t> & out) {
    out.clear();
    const int64_t idx = gguf_find_key(ctx, key);
    if (idx < 0 || gguf_get_kv_type(ctx, idx) != GGUF_TYPE_ARRAY) {
        return false;
    }
    const enum gguf_type et = gguf_get_arr_type(ctx, idx);
    const size_t n = gguf_get_arr_n(ctx, idx);
    out.reserve(n);
    if (et == GGUF_TYPE_INT32) {
        const int32_t * data = static_cast<const int32_t *>(gguf_get_arr_data(ctx, idx));
        out.assign(data, data + n);
        return true;
    }
    if (et == GGUF_TYPE_UINT32) {
        const uint32_t * data = static_cast<const uint32_t *>(gguf_get_arr_data(ctx, idx));
        for (size_t i = 0; i < n; ++i) {
            out.push_back(static_cast<int32_t>(data[i]));
        }
        return true;
    }
    return false;
}

static std::string decode_gpt2_bpe_str(const std::string & s) {
    // Inverse of HF/GPT-2 bytes_to_unicode() for Llama-3 UTF-8 BPE strings.
    std::string out;
    out.reserve(s.size());
    const unsigned char * p = reinterpret_cast<const unsigned char *>(s.data());
    size_t i = 0;
    const size_t n = s.size();
    static int u2b[324];
    static bool init = false;
    if (!init) {
        for (int & x : u2b) x = -1;
        std::vector<int> bs;
        for (int b = 33; b <= 126; ++b) bs.push_back(b);
        for (int b = 161; b <= 172; ++b) bs.push_back(b);
        for (int b = 174; b <= 255; ++b) bs.push_back(b);
        std::vector<int> cs = bs;
        int extra = 0;
        for (int b = 0; b < 256; ++b) {
            if (std::find(bs.begin(), bs.end(), b) == bs.end()) {
                bs.push_back(b);
                cs.push_back(256 + extra);
                ++extra;
            }
        }
        for (size_t k = 0; k < bs.size(); ++k) {
            u2b[cs[k]] = bs[k];
        }
        init = true;
    }
    while (i < n) {
        uint32_t cp = 0;
        if (p[i] < 0x80) {
            cp = p[i];
            i += 1;
        } else if ((p[i] & 0xE0) == 0xC0 && i + 1 < n) {
            cp = ((p[i] & 0x1F) << 6) | (p[i + 1] & 0x3F);
            i += 2;
        } else if ((p[i] & 0xF0) == 0xE0 && i + 2 < n) {
            cp = ((p[i] & 0x0F) << 12) | ((p[i + 1] & 0x3F) << 6) | (p[i + 2] & 0x3F);
            i += 3;
        } else {
            out.push_back(static_cast<char>(p[i]));
            i += 1;
            continue;
        }
        if (cp < 324 && u2b[cp] >= 0) {
            out.push_back(static_cast<char>(u2b[cp]));
        }
    }
    return out;
}

static const std::array<std::string, 256> & gpt2_byte_to_utf8_table() {
    static std::array<std::string, 256> tbl;
    static bool init = false;
    if (!init) {
        std::array<int, 256> b2u{};
        std::vector<int> bs;
        for (int b = 33; b <= 126; ++b) bs.push_back(b);
        for (int b = 161; b <= 172; ++b) bs.push_back(b);
        for (int b = 174; b <= 255; ++b) bs.push_back(b);
        std::vector<int> cs = bs;
        int extra = 0;
        for (int b = 0; b < 256; ++b) {
            if (std::find(bs.begin(), bs.end(), b) == bs.end()) {
                bs.push_back(b);
                cs.push_back(256 + extra);
                ++extra;
            }
        }
        for (size_t k = 0; k < bs.size(); ++k) {
            b2u[static_cast<size_t>(bs[k])] = cs[k];
        }
        for (int b = 0; b < 256; ++b) {
            const int cp = b2u[static_cast<size_t>(b)];
            std::string s;
            if (cp < 0x80) {
                s.push_back(static_cast<char>(cp));
            } else {
                s.push_back(static_cast<char>(0xC0 | (cp >> 6)));
                s.push_back(static_cast<char>(0x80 | (cp & 0x3F)));
            }
            tbl[static_cast<size_t>(b)] = std::move(s);
        }
        init = true;
    }
    return tbl;
}

static std::string encode_gpt2_bpe_str(const std::string & utf8) {
    const auto & tbl = gpt2_byte_to_utf8_table();
    std::string out;
    out.reserve(utf8.size() * 2);
    for (unsigned char b : utf8) {
        out += tbl[b];
    }
    return out;
}

static size_t next_utf8_cp(const std::string & s, size_t pos, uint32_t * out_cp) {
    const size_t n = s.size();
    const unsigned char c = static_cast<unsigned char>(s[pos]);
    if (c < 0x80) {
        *out_cp = c;
        return pos + 1;
    }
    if ((c & 0xE0) == 0xC0 && pos + 1 < n) {
        *out_cp = ((c & 0x1F) << 6) | (static_cast<unsigned char>(s[pos + 1]) & 0x3F);
        return pos + 2;
    }
    if ((c & 0xF0) == 0xE0 && pos + 2 < n) {
        *out_cp = ((c & 0x0F) << 12) |
                  ((static_cast<unsigned char>(s[pos + 1]) & 0x3F) << 6) |
                  (static_cast<unsigned char>(s[pos + 2]) & 0x3F);
        return pos + 3;
    }
    if ((c & 0xF8) == 0xF0 && pos + 3 < n) {
        *out_cp = ((c & 0x07) << 18) |
                  ((static_cast<unsigned char>(s[pos + 1]) & 0x3F) << 12) |
                  ((static_cast<unsigned char>(s[pos + 2]) & 0x3F) << 6) |
                  (static_cast<unsigned char>(s[pos + 3]) & 0x3F);
        return pos + 4;
    }
    *out_cp = c;
    return pos + 1;
}

static bool bpe_is_nl(uint32_t cp) {
    return cp == '\r' || cp == '\n';
}

static bool bpe_is_ws(uint32_t cp) {
    return cp == ' ' || cp == '\t' || cp == '\n' || cp == '\r' || cp == '\v' || cp == '\f' || cp == 0x00A0;
}

static bool bpe_is_digit(uint32_t cp) {
    return cp >= '0' && cp <= '9';
}

static bool bpe_is_letter(uint32_t cp) {
    if ((cp >= 'A' && cp <= 'Z') || (cp >= 'a' && cp <= 'z')) {
        return true;
    }
    if (cp >= 0x05D0 && cp <= 0x05EA) {
        return true;
    }
    if (cp >= 0x05B0 && cp <= 0x05C7) {
        return true;
    }
    if (cp >= 0x00C0 && !bpe_is_ws(cp) && !(cp >= 0x2000 && cp <= 0x206F) &&
        cp != 0x05BE && cp != 0x05F3 && cp != 0x05F4) {
        return true;
    }
    return false;
}

static size_t match_llama3_contraction(const std::string & s, size_t pos) {
    if (pos >= s.size() || s[pos] != '\'') {
        return 0;
    }
    if (pos + 1 < s.size()) {
        const char c1 = static_cast<char>(std::tolower(static_cast<unsigned char>(s[pos + 1])));
        if (pos + 2 < s.size()) {
            const char c2 = static_cast<char>(std::tolower(static_cast<unsigned char>(s[pos + 2])));
            if ((c1 == 'r' && c2 == 'e') || (c1 == 'v' && c2 == 'e') || (c1 == 'l' && c2 == 'l')) {
                return 3;
            }
        }
        if (c1 == 's' || c1 == 't' || c1 == 'm' || c1 == 'd') {
            return 2;
        }
    }
    return 0;
}

static std::vector<std::string> llama3_pretokenize(const std::string & utf8) {
    std::vector<std::string> out;
    const size_t n = utf8.size();
    size_t pos = 0;
    while (pos < n) {
        if (const size_t clen = match_llama3_contraction(utf8, pos); clen > 0) {
            out.push_back(utf8.substr(pos, clen));
            pos += clen;
            continue;
        }
        uint32_t cp = 0;
        const size_t nxt = next_utf8_cp(utf8, pos, &cp);
        // Optional single non-(nl/letter/digit) prefix before a letter run (e.g. " שלום", " hello")
        if (!bpe_is_nl(cp) && !bpe_is_digit(cp) && (bpe_is_letter(cp) || nxt < n)) {
            if (bpe_is_letter(cp)) {
                size_t p = nxt;
                while (p < n) {
                    uint32_t ncp = 0;
                    const size_t np = next_utf8_cp(utf8, p, &ncp);
                    if (!bpe_is_letter(ncp)) break;
                    p = np;
                }
                out.push_back(utf8.substr(pos, p - pos));
                pos = p;
                continue;
            }
            uint32_t cp2 = 0;
            const size_t nxt2 = next_utf8_cp(utf8, nxt, &cp2);
            if (bpe_is_letter(cp2)) {
                size_t p = nxt2;
                while (p < n) {
                    uint32_t ncp = 0;
                    const size_t np = next_utf8_cp(utf8, p, &ncp);
                    if (!bpe_is_letter(ncp)) break;
                    p = np;
                }
                out.push_back(utf8.substr(pos, p - pos));
                pos = p;
                continue;
            }
        }
        if (bpe_is_digit(cp)) {
            size_t p = nxt;
            int cnt = 1;
            while (p < n && cnt < 3) {
                uint32_t ncp = 0;
                const size_t np = next_utf8_cp(utf8, p, &ncp);
                if (!bpe_is_digit(ncp)) break;
                p = np;
                cnt += 1;
            }
            out.push_back(utf8.substr(pos, p - pos));
            pos = p;
            continue;
        }
        // Optional single space before punctuation run (+ trailing \r/\n)
        if ((cp == ' ' && nxt < n)) {
            uint32_t cp2 = 0;
            const size_t nxt2 = next_utf8_cp(utf8, nxt, &cp2);
            if (!bpe_is_ws(cp2) && !bpe_is_letter(cp2) && !bpe_is_digit(cp2)) {
                size_t p = nxt2;
                while (p < n) {
                    uint32_t ncp = 0;
                    const size_t np = next_utf8_cp(utf8, p, &ncp);
                    if (bpe_is_ws(ncp) || bpe_is_letter(ncp) || bpe_is_digit(ncp)) break;
                    p = np;
                }
                while (p < n && (utf8[p] == '\r' || utf8[p] == '\n')) ++p;
                out.push_back(utf8.substr(pos, p - pos));
                pos = p;
                continue;
            }
        }
        if (!bpe_is_ws(cp) && !bpe_is_letter(cp) && !bpe_is_digit(cp)) {
            size_t p = nxt;
            while (p < n) {
                uint32_t ncp = 0;
                const size_t np = next_utf8_cp(utf8, p, &ncp);
                if (bpe_is_ws(ncp) || bpe_is_letter(ncp) || bpe_is_digit(ncp)) break;
                p = np;
            }
            while (p < n && (utf8[p] == '\r' || utf8[p] == '\n')) ++p;
            out.push_back(utf8.substr(pos, p - pos));
            pos = p;
            continue;
        }
        // Whitespace: handle newlines or spaces before another token carefully
        if (bpe_is_ws(cp)) {
            size_t p = pos;
            while (p < n) {
                uint32_t ncp = 0;
                const size_t np = next_utf8_cp(utf8, p, &ncp);
                if (!bpe_is_ws(ncp) || bpe_is_nl(ncp)) break;
                p = np;
            }
            if (p < n && bpe_is_nl(static_cast<unsigned char>(utf8[p]))) {
                while (p < n && (utf8[p] == '\r' || utf8[p] == '\n')) ++p;
                out.push_back(utf8.substr(pos, p - pos));
                pos = p;
                continue;
            }
            // Leave trailing single space attached to the next non-ws token if any
            if (p < n && p > pos + 1) {
                out.push_back(utf8.substr(pos, (p - 1) - pos));
                pos = p - 1;
                continue;
            }
            out.push_back(utf8.substr(pos, std::max(nxt, p) - pos));
            pos = std::max(nxt, p);
            continue;
        }
        out.push_back(utf8.substr(pos, nxt - pos));
        pos = nxt;
    }
    return out;
}

static std::vector<int32_t> encode_bpe_tokens(
    const std::unordered_map<std::string, int32_t> & tok_to_id,
    const std::unordered_map<std::string, int> & bpe_ranks,
    const std::string & utf8) {
    std::vector<int32_t> ids;
    for (const std::string & raw_piece : llama3_pretokenize(utf8)) {
        const std::string gp = encode_gpt2_bpe_str(raw_piece);
        if (auto it = tok_to_id.find(gp); it != tok_to_id.end()) {
            ids.push_back(it->second);
            continue;
        }
        std::vector<std::string> syms;
        for (size_t i = 0; i < gp.size();) {
            const unsigned char c = static_cast<unsigned char>(gp[i]);
            const size_t len = (c < 0x80) ? 1 : ((c & 0xE0) == 0xC0 ? 2 : 1);
            const size_t take = std::min(len, gp.size() - i);
            syms.push_back(gp.substr(i, take));
            i += take;
        }
        while (syms.size() >= 2) {
            int best_rank = std::numeric_limits<int>::max();
            std::string best_a;
            std::string best_b;
            for (size_t i = 0; i + 1 < syms.size(); ++i) {
                const std::string key = syms[i] + '\x01' + syms[i + 1];
                auto rit = bpe_ranks.find(key);
                if (rit != bpe_ranks.end() && rit->second < best_rank) {
                    best_rank = rit->second;
                    best_a = syms[i];
                    best_b = syms[i + 1];
                }
            }
            if (best_rank == std::numeric_limits<int>::max()) {
                break;
            }
            std::vector<std::string> merged;
            merged.reserve(syms.size());
            size_t i = 0;
            while (i < syms.size()) {
                if (i + 1 < syms.size() && syms[i] == best_a && syms[i + 1] == best_b) {
                    merged.push_back(best_a + best_b);
                    i += 2;
                } else {
                    merged.push_back(std::move(syms[i]));
                    i += 1;
                }
            }
            syms = std::move(merged);
        }
        for (const auto & s : syms) {
            if (auto it = tok_to_id.find(s); it != tok_to_id.end()) {
                ids.push_back(it->second);
            }
        }
    }
    return ids;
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

static std::string nbest_json_escape(const std::string & s) {
    std::string out;
    out.reserve(s.size() + 8);
    for (unsigned char c : s) {
        if (c == '\\') out += "\\\\";
        else if (c == '"') out += "\\\"";
        else if (c == '\n') out += "\\n";
        else if (c == '\r') out += "\\r";
        else if (c == '\t') out += "\\t";
        else if (c < 0x20) {
            char buf[8];
            std::snprintf(buf, sizeof(buf), "\\u%04x", c);
            out += buf;
        } else {
            out.push_back(static_cast<char>(c));
        }
    }
    return out;
}

static std::string decode_tokens_utf8(
    const std::vector<int> & toks,
    const std::vector<std::string> & vocab,
    bool is_llama3_bpe = false,
    const std::vector<int32_t> * tok_types = nullptr) {
    std::string raw;
    for (int tok : toks) {
        if (tok < 0 || tok >= static_cast<int>(vocab.size())) {
            continue;
        }
        if (is_llama3_bpe) {
            if (tok_types && static_cast<size_t>(tok) < tok_types->size() && (*tok_types)[tok] == 3) {
                continue;
            }
            raw += vocab[static_cast<size_t>(tok)];
        } else if (tok >= 4) {
            raw += vocab[static_cast<size_t>(tok)];
        }
    }
    return is_llama3_bpe ? decode_gpt2_bpe_str(raw) : raw;
}

static void dump_nbest_jsonl(
    const char * path,
    int n_samples,
    const std::vector<std::tuple<std::string, double, double, double, int>> & entries) {
    if (!path || !path[0]) return;
    FILE * f = std::fopen(path, "ab");
    if (!f) return;
    std::fprintf(f, "{\"n_samples\":%d,\"hyps\":[", n_samples);
    for (size_t i = 0; i < entries.size(); ++i) {
        const auto & [txt, sc, ac, lm, cnt] = entries[i];
        std::fprintf(
            f,
            "%s{\"text\":\"%s\",\"score\":%.6f,\"acoustic_sum\":%.6f,\"lm_sum\":%.6f,\"lp_count\":%d}",
            i > 0 ? "," : "",
            nbest_json_escape(txt).c_str(),
            sc,
            ac,
            lm,
            cnt);
    }
    std::fprintf(f, "]}\n");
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
        if (idx >= kMaxEncLayers) {
            return -1;
        }
        ++p;
    }
    return (*p == '.') ? idx : -1;
}

int parse_dec_layer_idx(const char * name) {
    if (!name || std::strncmp(name, "dec.", 4) != 0) {
        return -1;
    }
    const char * p = name + 4;
    if (*p < '0' || *p > '9') {
        return -1;
    }
    int idx = 0;
    while (*p >= '0' && *p <= '9') {
        idx = idx * 10 + (*p - '0');
        if (idx >= kMaxDecLayers) {
            return -1;
        }
        ++p;
    }
    return (*p == '.') ? idx : -1;
}

struct BigramRec {
    uint64_t key;
    float lp;
    float bow;
};

struct TrigramRec {
    uint64_t ctx;
    uint32_t w3;
    float lp;
};

struct WordNgramLM {
    float unk_lp = -12.0f;
    std::unordered_map<std::string, uint32_t> vocab;
    std::vector<float> p1;
    std::vector<float> bow1;
    std::vector<BigramRec> n2;
    std::vector<TrigramRec> n3;

    static bool load(const char * path, std::unique_ptr<WordNgramLM> & out, std::string & err) {
        FILE * f = std::fopen(path, "rb");
        if (!f) {
            err = std::string("Cannot open YLM file: ") + path;
            return false;
        }
        char magic[4] = {};
        uint32_t hdr[5] = {};
        float unk_lp_val = -12.0f;
        if (std::fread(magic, 1, 4, f) != 4 || std::memcmp(magic, "3YLM", 4) != 0 ||
            std::fread(hdr, sizeof(uint32_t), 5, f) != 5 || hdr[0] != 1 ||
            std::fread(&unk_lp_val, sizeof(float), 1, f) != 1) {
            std::fclose(f);
            err = "Invalid 3YLM header";
            return false;
        }
        const uint32_t v_sz = hdr[1];
        const uint32_t n1_cnt = hdr[2];
        const uint32_t n2_cnt = hdr[3];
        const uint32_t n3_cnt = hdr[4];
        if (v_sz == 0 || n1_cnt != v_sz || v_sz > 2000000 || n2_cnt > 20000000 || n3_cnt > 40000000) {
            std::fclose(f);
            err = "Invalid 3YLM table sizes";
            return false;
        }
        auto lm = std::make_unique<WordNgramLM>();
        lm->unk_lp = unk_lp_val;
        lm->vocab.reserve(v_sz);
        for (uint32_t i = 0; i < v_sz; ++i) {
            uint16_t len = 0;
            if (std::fread(&len, sizeof(uint16_t), 1, f) != 1 || len > 512) {
                std::fclose(f);
                err = "Corrupt 3YLM vocab entry";
                return false;
            }
            std::string w(len, '\0');
            if (len > 0 && std::fread(&w[0], 1, len, f) != len) {
                std::fclose(f);
                err = "Truncated 3YLM vocab string";
                return false;
            }
            lm->vocab.emplace(std::move(w), i);
        }
        lm->p1.resize(v_sz);
        lm->bow1.resize(v_sz);
        for (uint32_t i = 0; i < v_sz; ++i) {
            float pair[2] = {};
            if (std::fread(pair, sizeof(float), 2, f) != 2) {
                std::fclose(f);
                err = "Truncated 3YLM unigrams";
                return false;
            }
            lm->p1[i] = pair[0];
            lm->bow1[i] = pair[1];
        }
        lm->n2.resize(n2_cnt);
        if (n2_cnt > 0) {
            std::vector<uint8_t> raw(static_cast<size_t>(n2_cnt) * 16);
            if (std::fread(raw.data(), 1, raw.size(), f) != raw.size()) {
                std::fclose(f);
                err = "Truncated 3YLM bigrams";
                return false;
            }
            for (uint32_t i = 0; i < n2_cnt; ++i) {
                const uint8_t * p = raw.data() + static_cast<size_t>(i) * 16;
                std::memcpy(&lm->n2[i].key, p, 8);
                std::memcpy(&lm->n2[i].lp, p + 8, 4);
                std::memcpy(&lm->n2[i].bow, p + 12, 4);
            }
        }
        lm->n3.resize(n3_cnt);
        if (n3_cnt > 0) {
            std::vector<uint8_t> raw(static_cast<size_t>(n3_cnt) * 16);
            if (std::fread(raw.data(), 1, raw.size(), f) != raw.size()) {
                std::fclose(f);
                err = "Truncated 3YLM trigrams";
                return false;
            }
            for (uint32_t i = 0; i < n3_cnt; ++i) {
                const uint8_t * p = raw.data() + static_cast<size_t>(i) * 16;
                std::memcpy(&lm->n3[i].ctx, p, 8);
                std::memcpy(&lm->n3[i].w3, p + 8, 4);
                std::memcpy(&lm->n3[i].lp, p + 12, 4);
            }
        }
        std::fclose(f);
        out = std::move(lm);
        return true;
    }

    uint32_t word_id(const std::string & w) const {
        auto it = vocab.find(w);
        return (it != vocab.end()) ? it->second : 0;
    }

    float score_word(uint32_t w1, uint32_t w2, const std::string & word, uint32_t * out_w3) const {
        const uint32_t w3 = word_id(word);
        if (out_w3) {
            *out_w3 = w3;
        }
        const uint64_t ctx3 = (static_cast<uint64_t>(w1) << 32) | w2;
        if (!n3.empty()) {
            auto it3 = std::lower_bound(
                n3.begin(), n3.end(), std::pair<uint64_t, uint32_t>{ctx3, w3},
                [](const TrigramRec & r, const std::pair<uint64_t, uint32_t> & tgt) {
                    return r.ctx < tgt.first || (r.ctx == tgt.first && r.w3 < tgt.second);
                });
            if (it3 != n3.end() && it3->ctx == ctx3 && it3->w3 == w3) {
                return it3->lp;
            }
        }
        float bow2 = 0.0f;
        if (!n2.empty()) {
            auto it_ctx = std::lower_bound(
                n2.begin(), n2.end(), ctx3,
                [](const BigramRec & r, uint64_t k) { return r.key < k; });
            if (it_ctx != n2.end() && it_ctx->key == ctx3) {
                bow2 = it_ctx->bow;
            }
            const uint64_t k2 = (static_cast<uint64_t>(w2) << 32) | w3;
            auto it2 = std::lower_bound(
                n2.begin(), n2.end(), k2,
                [](const BigramRec & r, uint64_t k) { return r.key < k; });
            if (it2 != n2.end() && it2->key == k2) {
                return it2->lp + bow2;
            }
        }
        const float bw1 = (w2 < bow1.size()) ? bow1[w2] : 0.0f;
        const float u = (w3 < p1.size()) ? p1[w3] : unk_lp;
        return u + bw1 + bow2;
    }
};

struct LexEntry {
    uint32_t off;
    uint16_t len;
    uint8_t cls;
    float log_freq;
};

struct LexBigram {
    uint64_t key;
    float bonus;
};

struct WordLexicon {
    std::string word_blob;
    std::vector<LexEntry> entries;
    std::vector<LexBigram> lk_bigrams;

    static bool load(const char * path, std::unique_ptr<WordLexicon> & out, std::string & err) {
        FILE * f = std::fopen(path, "rb");
        if (!f) {
            err = std::string("Cannot open 3YLX file: ") + path;
            return false;
        }
        char magic[4] = {};
        uint32_t hdr[3] = {};
        if (std::fread(magic, 1, 4, f) != 4 || std::memcmp(magic, "3YLX", 4) != 0 ||
            std::fread(hdr, sizeof(uint32_t), 3, f) != 3 || hdr[0] != 1) {
            std::fclose(f);
            err = "Invalid 3YLX header";
            return false;
        }
        const uint32_t n_words = hdr[1];
        const uint32_t n_bg = hdr[2];
        if (n_words == 0 || n_words > 15000000 || n_bg > 15000000) {
            std::fclose(f);
            err = "Invalid 3YLX table sizes";
            return false;
        }
        auto lx = std::make_unique<WordLexicon>();
        lx->entries.resize(n_words);
        lx->word_blob.reserve(static_cast<size_t>(n_words) * 14);
        for (uint32_t i = 0; i < n_words; ++i) {
            uint8_t cls = 0;
            float lf = 0.0f;
            uint16_t wlen = 0;
            if (std::fread(&cls, 1, 1, f) != 1 ||
                std::fread(&lf, sizeof(float), 1, f) != 1 ||
                std::fread(&wlen, sizeof(uint16_t), 1, f) != 1 ||
                wlen == 0 || wlen > 512) {
                std::fclose(f);
                err = "Truncated 3YLX word header";
                return false;
            }
            const size_t off = lx->word_blob.size();
            lx->word_blob.resize(off + wlen);
            if (std::fread(&lx->word_blob[off], 1, wlen, f) != wlen) {
                std::fclose(f);
                err = "Truncated 3YLX word bytes";
                return false;
            }
            lx->entries[i] = LexEntry{static_cast<uint32_t>(off), wlen, cls, lf};
        }
        lx->lk_bigrams.resize(n_bg);
        for (uint32_t i = 0; i < n_bg; ++i) {
            uint32_t pair[2] = {};
            float bonus = 0.0f;
            if (std::fread(pair, sizeof(uint32_t), 2, f) != 2 ||
                std::fread(&bonus, sizeof(float), 1, f) != 1) {
                std::fclose(f);
                err = "Truncated 3YLX bigrams";
                return false;
            }
            lx->lk_bigrams[i] = LexBigram{
                (static_cast<uint64_t>(pair[0]) << 32) | pair[1], bonus};
        }
        std::fclose(f);
        out = std::move(lx);
        return true;
    }

    int32_t find_word(const std::string & w) const {
        if (entries.empty()) {
            return -1;
        }
        auto it = std::lower_bound(
            entries.begin(), entries.end(), w,
            [this](const LexEntry & e, const std::string & key) {
                const int cmp = std::memcmp(
                    word_blob.data() + e.off, key.data(), std::min<size_t>(e.len, key.size()));
                if (cmp != 0) {
                    return cmp < 0;
                }
                return e.len < key.size();
            });
        if (it != entries.end() && it->len == w.size() &&
            std::memcmp(word_blob.data() + it->off, w.data(), it->len) == 0) {
            return static_cast<int32_t>(it - entries.begin());
        }
        return -1;
    }

    float find_lk_bigram(uint32_t w1, uint32_t w2) const {
        if (lk_bigrams.empty()) {
            return 0.0f;
        }
        const uint64_t key = (static_cast<uint64_t>(w1) << 32) | w2;
        auto it = std::lower_bound(
            lk_bigrams.begin(), lk_bigrams.end(), key,
            [](const LexBigram & b, uint64_t k) { return b.key < k; });
        if (it != lk_bigrams.end() && it->key == key) {
            return it->bonus;
        }
        return 0.0f;
    }

    bool in_lexicon_or_morph(const std::string & w) const {
        if (find_word(w) >= 0) {
            return true;
        }
        static const char * kPrefixes[] = {
            "\xD7\xA6\xD7\x95\xD7\x96\xD7\x90\xD7\x9E\xD7\xA2\xD7\x9F", // צוזאמען
            "\xD7\x90\xD7\xA8\xD7\x99\xD7\x99\xD7\xA0",                 // אריינ
            "\xD7\x90\xD7\xA8\xD7\x95\xD7\x99\xD7\xA1",                 // ארויס
            "\xD7\x90\xD7\xA8\xD7\x95\xD7\x99\xD7\xA4",                 // ארויפ
            "\xD7\x90\xD7\xA8\xD7\x90\xD7\xA4",                         // אראפ
            "\xD7\x93\xD7\xA2\xD7\xA8",                                 // דער
            "\xD7\xA4\xD7\x90\xD7\xA8",                                 // פאר
            "\xD7\x90\xD7\x95\xD7\x99\xD7\xA1",                         // אויס
            "\xD7\x90\xD7\xA4",                                         // אפ
            "\xD7\x92\xD7\xA2",                                         // גע
            "\xD7\x91\xD7\x90",                                         // בא
            "\xD7\xA1'", "\xD7\x9B'", "\xD7\x9E'", "\xD7\x93'", "\xD7\x96'",
            "\xD7\x95\xD7\x95'",
        };
        static const char * kSuffixes[] = {
            "\xD7\xA2\xD7\xA1",         // עס
            "\xD7\xA2\xD7\xA8",         // ער
            "\xD7\xA1\xD7\x98",         // סט
            "\xD7\x9C\xD7\xA2\xD7\x9A", // לעך
            "\xD7\x9F",                 // ן
            "\xD7\xA2",                 // ע
            "\xD7\x98",                 // ט
            "'\xD7\xA1",                // 'ס
        };
        auto check_stems = [&](const std::string & base) -> bool {
            if (base.size() >= 4 && find_word(base) >= 0) {
                return true;
            }
            for (const char * suf : kSuffixes) {
                const size_t slen = std::strlen(suf);
                if (base.size() > slen + 3 &&
                    base.compare(base.size() - slen, slen, suf) == 0) {
                    std::string st = base.substr(0, base.size() - slen);
                    if (find_word(st) >= 0) {
                        return true;
                    }
                    // Final-form restoration (כ->ך, מ->ם, נ->ן, פ->ף, צ->ץ)
                    static const char * kMedFin[5][2] = {
                        {"\xD7\x9B", "\xD7\x9A"},
                        {"\xD7\x9E", "\xD7\x9D"},
                        {"\xD7\xA0", "\xD7\x9F"},
                        {"\xD7\xA4", "\xD7\xA3"},
                        {"\xD7\xA6", "\xD7\xA5"},
                    };
                    if (st.size() >= 2) {
                        for (const auto & mf : kMedFin) {
                            if (st.compare(st.size() - 2, 2, mf[0]) == 0) {
                                std::string restored = st;
                                restored.replace(restored.size() - 2, 2, mf[1]);
                                if (find_word(restored) >= 0) {
                                    return true;
                                }
                            }
                        }
                    }
                }
            }
            return false;
        };
        if (check_stems(w)) {
            return true;
        }
        for (const char * pref : kPrefixes) {
            const size_t plen = std::strlen(pref);
            if (w.size() > plen + 3 && w.compare(0, plen, pref) == 0) {
                if (check_stems(w.substr(plen))) {
                    return true;
                }
            }
        }
        return false;
    }
};

struct DecoderGraphIO {
    ggml_tensor * enc_proj_in = nullptr; // prefill only
    ggml_tensor * special_ids = nullptr; // v2 prefill [lid_marker_id, bos_id]
    ggml_tensor * prefix_ids = nullptr;  // v3 Speech-LLM prefill [n_prefix]
    ggml_tensor * suffix_ids = nullptr;  // v3 Speech-LLM prefill [n_suffix]
    ggml_tensor * draft_ids = nullptr;   // speculative prefix tokens [n_draft]
    ggml_tensor * tok_id = nullptr;      // decode step [1]
    ggml_tensor * pos = nullptr;         // [n_tokens] I32
    ggml_tensor * pos_i64 = nullptr;     // [n_tokens] I64 (for ggml_set_rows + fused RoPE)
    ggml_tensor * mask = nullptr;        // [kv_len, mask_rows] F16 (FA) or F32
    ggml_tensor * logits = nullptr;      // [vocab_size, n_out]
    ggml_tensor * probs = nullptr;       // [vocab_size, n_out] F32 (when GPU argmax)
    ggml_tensor * argmax_id = nullptr;   // [n_out] I32
    ggml_tensor * best_prob = nullptr;   // [1, 1] F32 (when n_out == 1)
    bool use_fa = false;
    int kv_len = 0;
    int mask_rows = 0;
};

struct CachedDecodeGraph {
    int kv_cap = 0;
    bool use_fa = false;
    std::vector<uint8_t> gbuf;
    ggml_context * gctx = nullptr;
    ggml_cgraph * gf = nullptr;
    DecoderGraphIO io;
    std::vector<ggml_fp16_t> mask_f16;
    std::vector<float> mask_f32;
    bool allocated = false;
};

struct frontier_ctx {
    FrontierHParams hp;
    FrontierWeights w;
    std::vector<std::string> vocab;
    std::vector<int32_t> tok_types;
    std::vector<float> proj_mix_weights;
    std::vector<int32_t> audio_prefix_ids;
    std::vector<int32_t> stt_suffix_ids;
    std::vector<int32_t> speech_en_suffix_ids;
    std::vector<int32_t> text_yi_prefix_ids;
    std::vector<int32_t> text_en_tag_ids;
    std::vector<int32_t> text_en_prefix_ids;
    std::vector<int32_t> text_yi_tag_ids;
    std::unordered_map<std::string, int32_t> token_to_id;
    std::unordered_map<std::string, int> bpe_ranks;
    int task_mode = 0; // 0 = stt, 1 = speech_en

    ggml_context * weights_ctx = nullptr;
    ggml_backend_buffer_t weights_buf = nullptr;
    ggml_context * cpu_weights_ctx = nullptr;
    ggml_backend_buffer_t cpu_weights_buf = nullptr;

    ggml_backend_t cpu_backend = nullptr;
    ggml_backend_t gpu_backend = nullptr;
    ggml_backend_t compute_backend = nullptr;
    ggml_backend_sched_t sched = nullptr;
    ggml_backend_sched_t decode_sched = nullptr;
    bool is_gpu = false;
    bool use_fa = false;
    bool enable_spec = true;
    int gpu_enc_layers = 0;

    ggml_context * kv_ctx = nullptr;
    ggml_backend_buffer_t kv_buf = nullptr;
    ggml_tensor * kv_k = nullptr;
    ggml_tensor * kv_v = nullptr;
    enum ggml_type kv_type = GGML_TYPE_F16;
    int max_kv_ctx = 0;
    int max_kv_slots = 1;

    CachedDecodeGraph dec_cache;

    // Rolling live preview cache for 100% bit-exact greedy speculative prefix verification
    std::vector<float> live_prev_pcm;
    int live_prev_task_mode = -1;
    std::vector<int> live_prev_tokens;
    bool live_prev_loop_hit = false;

    int beam_size = 1;
    std::unique_ptr<WordNgramLM> lm;
    float lm_alpha = 0.0f;
    float lm_beta = 0.0f;
    std::unique_ptr<WordLexicon> lex;
    float lex_oov_penalty = 0.6f;
    float lex_lk_bonus = 0.4f;
    float lex_bg_weight = 0.5f;

    std::vector<uint8_t> gbuf;
    std::mutex mu;

    void reset_decode_cache() {
        if (decode_sched) {
            ggml_backend_sched_reset(decode_sched);
        }
        if (dec_cache.gctx) {
            ggml_free(dec_cache.gctx);
            dec_cache.gctx = nullptr;
        }
        dec_cache.gf = nullptr;
        dec_cache.kv_cap = 0;
        dec_cache.allocated = false;
    }

    ~frontier_ctx() {
        reset_decode_cache();
        if (decode_sched) {
            ggml_backend_sched_free(decode_sched);
        }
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

bool ensure_kv_cache(frontier_ctx * ctx, int needed_ctx, int needed_slots, std::string & err) {
    const int target_ctx = std::max(2048, ((needed_ctx + 255) / 256) * 256);
    const int target_slots = std::max(1, needed_slots);
    if (ctx->kv_buf && ctx->max_kv_ctx >= target_ctx && ctx->max_kv_slots >= target_slots) {
        return true;
    }
    ctx->reset_decode_cache();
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

    const int dec_head_dim = ctx->hp.dec_dim / ctx->hp.dec_heads;
    const int kv_dim = ctx->hp.dec_kv_heads * dec_head_dim;
    const int64_t total_floats =
        static_cast<int64_t>(target_slots) * ctx->hp.dec_layers * target_ctx * kv_dim;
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
    ggml_backend_tensor_memset(ctx->kv_k, 0, 0, ggml_nbytes(ctx->kv_k));
    ggml_backend_tensor_memset(ctx->kv_v, 0, 0, ggml_nbytes(ctx->kv_v));
    ctx->max_kv_ctx = target_ctx;
    ctx->max_kv_slots = target_slots;
    return true;
}

bool copy_kv_range(
    frontier_ctx * ctx,
    const std::vector<std::pair<int, int>> & pairs,
    int pos_start,
    int n_pos,
    std::string & err) {
    if (pairs.empty() || n_pos <= 0) {
        return true;
    }
    const int dec_head_dim = ctx->hp.dec_dim / ctx->hp.dec_heads;
    const int kv_dim = ctx->hp.dec_kv_heads * dec_head_dim;
    const int dec_layers = ctx->hp.dec_layers;
    const int max_ctx = ctx->max_kv_ctx;
    const size_t kv_el = ggml_type_size(ctx->kv_type);
    const size_t slot_stride = static_cast<size_t>(dec_layers) * max_ctx * kv_dim * kv_el;
    const int max_nodes = static_cast<int>(pairs.size()) * dec_layers * 8 + 64;
    const size_t meta_bytes = ggml_tensor_overhead() * max_nodes + ggml_graph_overhead_custom(max_nodes, false);
    if (ctx->gbuf.size() < meta_bytes) {
        ctx->gbuf.resize(meta_bytes);
    }
    ggml_context * gctx = ggml_init({meta_bytes, ctx->gbuf.data(), true});
    if (!gctx) {
        err = "Failed to create KV copy context";
        return false;
    }
    ggml_cgraph * gf = ggml_new_graph_custom(gctx, max_nodes, false);
    for (const auto & pr : pairs) {
        const int src_slot = pr.first;
        const int dst_slot = pr.second;
        if (src_slot == dst_slot) {
            continue;
        }
        const size_t src_base = static_cast<size_t>(src_slot) * slot_stride;
        const size_t dst_base = static_cast<size_t>(dst_slot) * slot_stride;
        for (int il = 0; il < dec_layers; ++il) {
            const size_t k_off = (static_cast<size_t>(il) * max_ctx + pos_start) * kv_dim * kv_el;
            ggml_tensor * k_src = ggml_view_2d(gctx, ctx->kv_k, kv_dim, n_pos, kv_dim * kv_el, src_base + k_off);
            ggml_tensor * k_dst = ggml_view_2d(gctx, ctx->kv_k, kv_dim, n_pos, kv_dim * kv_el, dst_base + k_off);
            ggml_build_forward_expand(gf, ggml_cpy(gctx, k_src, k_dst));

            ggml_tensor * v_src = ggml_view_2d(gctx, ctx->kv_v, kv_dim, n_pos, kv_dim * kv_el, src_base + k_off);
            ggml_tensor * v_dst = ggml_view_2d(gctx, ctx->kv_v, kv_dim, n_pos, kv_dim * kv_el, dst_base + k_off);
            ggml_build_forward_expand(gf, ggml_cpy(gctx, v_src, v_dst));
        }
    }
    ggml_backend_sched_reset(ctx->sched);
    if (!ggml_backend_sched_alloc_graph(ctx->sched, gf) ||
        ggml_backend_sched_graph_compute(ctx->sched, gf) != GGML_STATUS_SUCCESS) {
        ggml_free(gctx);
        err = "Failed to execute KV slot copy graph";
        return false;
    }
    ggml_free(gctx);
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
    ctx->w.text_emb_w = req("text_emb.weight");
    if (ctx->hp.is_speech_llm_llama3) {
        ctx->w.proj_layer_weights = req("proj.layer_weights");
        ctx->w.proj_in_norm_w = req("proj.in_norm.weight");
        ctx->w.proj_in_norm_b = req("proj.in_norm.bias");
        ctx->w.proj_fc1_w = req("proj.fc1.weight");
        ctx->w.proj_fc2_w = req("proj.fc2.weight");
        ctx->w.rope_freqs = req("rope_freqs.weight");
    } else {
        ctx->w.enc_proj_w = req("enc_proj.weight");
        ctx->w.enc_proj_b = req("enc_proj.bias");
        ctx->w.lang_emb_ydd = req("lang_emb_ydd");
    }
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

    // Pre-LN Wav2Vec2 Transformer encoder
    const int mix_k = fctx->hp.is_speech_llm_llama3
        ? std::min(fctx->hp.proj_mix_layers, fctx->hp.enc_layers)
        : 0;
    const int mix_start = fctx->hp.enc_layers - mix_k;
    std::vector<ggml_tensor *> mix_states;
    if (mix_k > 0) {
        mix_states.reserve(static_cast<size_t>(mix_k));
    }

    const bool enc_fa_dim_ok =
        enc_head_dim == 64 || enc_head_dim == 80 || enc_head_dim == 96 ||
        enc_head_dim == 112 || enc_head_dim == 128 || enc_head_dim == 256;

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
        ggml_tensor * attns = nullptr;
        if (fctx->use_fa && enc_fa_dim_ok && il < fctx->gpu_enc_layers) {
            ggml_tensor * v = ggml_permute(
                gctx,
                ggml_reshape_3d(gctx, linear_bias(gctx, ew.wv_w, ew.wv_b, h), enc_head_dim, enc_heads, n_frames),
                0, 2, 1, 3);
            ggml_tensor * kqv = ggml_flash_attn_ext(gctx, q, k, v, nullptr, attn_scale, 0.0f, 0.0f);
            ggml_flash_attn_ext_set_prec(kqv, GGML_PREC_F32);
            attns = ggml_reshape_2d(gctx, kqv, enc_dim, n_frames);
        } else {
            ggml_tensor * v = ggml_cont(
                gctx,
                ggml_permute(
                    gctx,
                    ggml_reshape_3d(gctx, linear_bias(gctx, ew.wv_w, ew.wv_b, h), enc_head_dim, enc_heads, n_frames),
                    1, 2, 0, 3));
            ggml_tensor * kq = ggml_mul_mat(gctx, k, q);
            ggml_tensor * kq_sm = ggml_soft_max_ext(gctx, kq, nullptr, attn_scale, 0.0f);
            ggml_tensor * kqv = ggml_mul_mat(gctx, v, kq_sm);
            attns = ggml_cont_2d(gctx, ggml_permute(gctx, kqv, 0, 2, 1, 3), enc_dim, n_frames);
        }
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
        if (mix_k > 0 && il >= mix_start) {
            mix_states.push_back(x);
        }
    }

    if (fctx->hp.is_speech_llm_llama3) {
        ggml_tensor * mixed = nullptr;
        const int mix_offset = static_cast<int>(fctx->proj_mix_weights.size()) - mix_k;
        for (int i = 0; i < mix_k; ++i) {
            const float w_i = fctx->proj_mix_weights[static_cast<size_t>(std::max(0, mix_offset + i))];
            ggml_tensor * scaled = ggml_scale(gctx, mix_states[static_cast<size_t>(i)], w_i);
            mixed = mixed ? ggml_add(gctx, mixed, scaled) : scaled;
        }
        // Final encoder norm AFTER layer mixture (matches model.py encode_audio), then 4x SLAM-ASR projector.
        ggml_tensor * p = layer_norm_affine(gctx, mixed, fctx->w.enc_ln_w, fctx->w.enc_ln_b, eps);
        p = layer_norm_affine(gctx, p, fctx->w.proj_in_norm_w, fctx->w.proj_in_norm_b, 1e-5f);

        const int t_in = static_cast<int>(p->ne[1]);
        const int pad_t = (t_in % 4 != 0) ? (4 - (t_in % 4)) : 0;
        const int t_out = (t_in + pad_t) / 4;
        if (pad_t > 0) {
            p = ggml_pad(gctx, p, 0, pad_t, 0, 0);
        }
        p = ggml_reshape_2d(gctx, ggml_cont(gctx, p), fctx->hp.enc_dim * 4, t_out);
        p = ggml_silu(gctx, ggml_mul_mat(gctx, fctx->w.proj_fc1_w, p));
        p = ggml_norm(gctx, p, 1e-5f);
        out.enc_proj_out = ggml_mul_mat(gctx, fctx->w.proj_fc2_w, p);
    } else {
        x = layer_norm_affine(gctx, x, fctx->w.enc_ln_w, fctx->w.enc_ln_b, eps);
        out.enc_proj_out = linear_bias(gctx, fctx->w.enc_proj_w, fctx->w.enc_proj_b, x);
    }
    ggml_set_output(out.enc_proj_out);
    ggml_build_forward_expand(gf, out.enc_proj_out);
    return out;
}

DecoderGraphIO build_decoder_graph(
    frontier_ctx * fctx,
    ggml_context * gctx,
    ggml_cgraph * gf,
    bool is_prefill,
    int n_tokens,
    int kv_write_pos,
    int n_kv,
    bool text_only = false,
    int n_draft = 0,
    bool want_gpu_argmax = false) {
    (void) kv_write_pos;
    DecoderGraphIO io;
    const int dec_dim = fctx->hp.dec_dim;
    const int dec_heads = fctx->hp.dec_heads;
    const int dec_kv_heads = fctx->hp.dec_kv_heads;
    const int dec_head_dim = dec_dim / dec_heads;
    const int kv_dim = dec_kv_heads * dec_head_dim;
    const float eps = fctx->hp.norm_eps;
    const float attn_scale = 1.0f / std::sqrt(static_cast<float>(dec_head_dim));
    const int max_ctx = fctx->max_kv_ctx;
    const int rope_mode = fctx->hp.is_speech_llm_llama3 ? 2 : 0;
    ggml_tensor * rope_freqs = fctx->hp.is_speech_llm_llama3 ? fctx->w.rope_freqs : nullptr;
    const int rope_orig_ctx = fctx->hp.is_speech_llm_llama3 ? fctx->hp.rope_orig_ctx : fctx->hp.dec_max_seq_len;
    const bool dec_fa_dim_ok =
        dec_head_dim == 64 || dec_head_dim == 80 || dec_head_dim == 96 ||
        dec_head_dim == 112 || dec_head_dim == 128 || dec_head_dim == 256;
    const bool use_fa = fctx->use_fa && dec_fa_dim_ok;
    const int kv_len = use_fa ? std::min(max_ctx, ((std::max(1, n_kv) + 255) / 256) * 256) : n_kv;
    const int mask_rows = use_fa ? static_cast<int>(GGML_PAD(n_tokens, 16)) : n_tokens;
    io.use_fa = use_fa;
    io.kv_len = kv_len;
    io.mask_rows = mask_rows;

    io.pos = ggml_new_tensor_1d(gctx, GGML_TYPE_I32, n_tokens);
    ggml_set_name(io.pos, "dec_pos");
    ggml_set_input(io.pos);

    io.pos_i64 = ggml_new_tensor_1d(gctx, GGML_TYPE_I64, n_tokens);
    ggml_set_name(io.pos_i64, "dec_pos_i64");
    ggml_set_input(io.pos_i64);

    ggml_tensor * x = nullptr;
    if (is_prefill) {
        const int base_tokens = n_tokens - n_draft;
        if (text_only) {
            io.prefix_ids = ggml_new_tensor_1d(gctx, GGML_TYPE_I32, base_tokens);
            ggml_set_name(io.prefix_ids, "prefix_ids");
            ggml_set_input(io.prefix_ids);
            x = ggml_get_rows(gctx, fctx->w.text_emb_w, io.prefix_ids);
        } else if (fctx->hp.is_speech_llm_llama3) {
            const int n_prefix = static_cast<int>(fctx->audio_prefix_ids.size());
            const auto & suf_vec = (fctx->task_mode == 1 && !fctx->speech_en_suffix_ids.empty())
                ? fctx->speech_en_suffix_ids
                : fctx->stt_suffix_ids;
            const int n_suffix = static_cast<int>(suf_vec.size());
            const int n_frames = base_tokens - n_prefix - n_suffix;
            io.enc_proj_in = ggml_new_tensor_2d(gctx, GGML_TYPE_F32, dec_dim, n_frames);
            ggml_set_name(io.enc_proj_in, "enc_proj_in");
            ggml_set_input(io.enc_proj_in);

            io.prefix_ids = ggml_new_tensor_1d(gctx, GGML_TYPE_I32, n_prefix);
            ggml_set_name(io.prefix_ids, "prefix_ids");
            ggml_set_input(io.prefix_ids);

            io.suffix_ids = ggml_new_tensor_1d(gctx, GGML_TYPE_I32, n_suffix);
            ggml_set_name(io.suffix_ids, "suffix_ids");
            ggml_set_input(io.suffix_ids);

            ggml_tensor * pref_emb = ggml_get_rows(gctx, fctx->w.text_emb_w, io.prefix_ids);
            ggml_tensor * suff_emb = ggml_get_rows(gctx, fctx->w.text_emb_w, io.suffix_ids);
            x = ggml_concat(gctx, pref_emb, io.enc_proj_in, 1);
            x = ggml_concat(gctx, x, suff_emb, 1);
        } else {
            const int n_frames = base_tokens - 3;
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
        }

        if (n_draft > 0) {
            io.draft_ids = ggml_new_tensor_1d(gctx, GGML_TYPE_I32, n_draft);
            ggml_set_name(io.draft_ids, "draft_ids");
            ggml_set_input(io.draft_ids);
            ggml_tensor * draft_emb = ggml_get_rows(gctx, fctx->w.text_emb_w, io.draft_ids);
            x = ggml_concat(gctx, x, draft_emb, 1);
        }
    } else {
        io.tok_id = ggml_new_tensor_1d(gctx, GGML_TYPE_I32, 1);
        ggml_set_name(io.tok_id, "tok_id");
        ggml_set_input(io.tok_id);
        x = ggml_get_rows(gctx, fctx->w.text_emb_w, io.tok_id); // [dec_dim, 1] F32
    }

    io.mask = ggml_new_tensor_2d(gctx, use_fa ? GGML_TYPE_F16 : GGML_TYPE_F32, kv_len, mask_rows);
    ggml_set_name(io.mask, "dec_mask");
    ggml_set_input(io.mask);

    for (int il = 0; il < fctx->hp.dec_layers; ++il) {
        const auto & dw = fctx->w.dec[il];
        ggml_tensor * h = rms_norm_scale(gctx, x, dw.attn_norm_w, eps);
        ggml_set_name(h, "attn_norm");

        ggml_tensor * q_raw = ggml_reshape_3d(
            gctx, ggml_mul_mat(gctx, dw.wq_w, h), dec_head_dim, dec_heads, n_tokens);
        ggml_tensor * k_raw = ggml_reshape_3d(
            gctx, ggml_mul_mat(gctx, dw.wk_w, h), dec_head_dim, dec_kv_heads, n_tokens);
        ggml_tensor * v_raw = ggml_mul_mat(gctx, dw.wv_w, h); // [kv_dim, n_tokens]

        ggml_tensor * q_rope = ggml_rope_ext(
            gctx, q_raw, io.pos, rope_freqs, dec_head_dim, rope_mode, rope_orig_ctx,
            fctx->hp.rope_theta, 1.0f, 0.0f, 1.0f, 0.0f, 0.0f);
        ggml_tensor * k_rope = ggml_rope_ext(
            gctx, k_raw, io.pos, rope_freqs, dec_head_dim, rope_mode, rope_orig_ctx,
            fctx->hp.rope_theta, 1.0f, 0.0f, 1.0f, 0.0f, 0.0f);

        // Dynamic row-indexed KV cache writes via ggml_set_rows:
        // 1) constant tensor addresses across decode steps (enables CUDA Graphs!)
        // 2) ROPE + VIEW + SET_ROWS fuses into 1 CUDA kernel in ggml-cuda!
        const size_t kv_el = ggml_type_size(fctx->kv_type);
        const size_t k_layer_off = static_cast<size_t>(il) * max_ctx * kv_dim * kv_el;
        ggml_tensor * k_layer = ggml_view_2d(
            gctx, fctx->kv_k, kv_dim, max_ctx, kv_dim * kv_el, k_layer_off);
        ggml_tensor * k_rope_2d = ggml_view_2d(
            gctx, k_rope, kv_dim, n_tokens, static_cast<size_t>(kv_dim) * sizeof(float), 0);
        ggml_build_forward_expand(gf, ggml_set_rows(gctx, k_layer, k_rope_2d, io.pos_i64));

        ggml_tensor * v_layer = ggml_view_2d(
            gctx, fctx->kv_v, kv_dim, max_ctx, kv_dim * kv_el, k_layer_off);
        ggml_build_forward_expand(gf, ggml_set_rows(gctx, v_layer, v_raw, io.pos_i64));

        // Read KV over [0..kv_len-1]
        ggml_tensor * q = ggml_permute(gctx, q_rope, 0, 2, 1, 3); // [dec_head_dim, n_tokens, dec_heads]
        ggml_tensor * attns = nullptr;
        if (use_fa) {
            ggml_tensor * k = ggml_view_3d(
                gctx, fctx->kv_k, dec_head_dim, kv_len, dec_kv_heads,
                kv_dim * kv_el, dec_head_dim * kv_el, k_layer_off);
            ggml_tensor * v = ggml_view_3d(
                gctx, fctx->kv_v, dec_head_dim, kv_len, dec_kv_heads,
                kv_dim * kv_el, dec_head_dim * kv_el, k_layer_off);
            ggml_tensor * kqv = ggml_flash_attn_ext(
                gctx, q, k, v, io.mask, attn_scale, 0.0f, 0.0f);
            ggml_flash_attn_ext_set_prec(kqv, GGML_PREC_F32);
            attns = ggml_reshape_2d(gctx, kqv, dec_dim, n_tokens);
        } else {
            ggml_tensor * k = ggml_view_3d(
                gctx, fctx->kv_k, dec_head_dim, kv_len, dec_kv_heads,
                kv_dim * kv_el, dec_head_dim * kv_el, k_layer_off);
            ggml_tensor * kq = ggml_mul_mat(gctx, k, q); // [kv_len, n_tokens, dec_heads]
            ggml_tensor * kq_sm = ggml_soft_max_ext(gctx, kq, io.mask, attn_scale, 0.0f);
            ggml_tensor * v_raw_3d = ggml_view_3d(
                gctx, fctx->kv_v, dec_head_dim, kv_len, dec_kv_heads,
                kv_dim * kv_el, dec_head_dim * kv_el, k_layer_off);
            ggml_tensor * v = ggml_cont(gctx, ggml_permute(gctx, v_raw_3d, 1, 0, 2, 3));
            ggml_tensor * kqv = ggml_mul_mat(gctx, v, kq_sm);
            attns = ggml_cont_2d(
                gctx, ggml_permute(gctx, kqv, 0, 2, 1, 3), dec_dim, n_tokens);
        }
        x = ggml_add(gctx, x, ggml_mul_mat(gctx, dw.wo_w, attns));

        // Fused MUL_MAT(gate) + MUL_MAT(up) + SWIGLU FFN
        ggml_tensor * fh = rms_norm_scale(gctx, x, dw.ffn_norm_w, eps);
        ggml_tensor * gate = ggml_mul_mat(gctx, dw.w_gate_w, fh);
        ggml_tensor * up = ggml_mul_mat(gctx, dw.w_up_w, fh);
        ggml_tensor * ffn = ggml_mul_mat(gctx, dw.w_down_w, ggml_swiglu_split(gctx, gate, up));
        x = ggml_add(gctx, x, ffn);
    }

    const int n_out = is_prefill ? (n_draft + 1) : 1;
    ggml_tensor * last = x;
    if (n_tokens > n_out) {
        last = ggml_view_2d(
            gctx, x, dec_dim, n_out, x->nb[1], static_cast<size_t>(n_tokens - n_out) * x->nb[1]);
    }
    ggml_tensor * last_norm = rms_norm_scale(gctx, last, fctx->w.dec_norm_w, eps);
    io.logits = ggml_mul_mat(gctx, fctx->w.final_proj_w, last_norm);
    if (want_gpu_argmax) {
        io.argmax_id = ggml_argmax(gctx, io.logits);
        io.probs = ggml_soft_max(gctx, io.logits);
        ggml_set_output(io.argmax_id);
        if (n_out == 1) {
            ggml_tensor * sm_rows = ggml_reshape_2d(gctx, io.probs, 1, fctx->hp.vocab_size);
            io.best_prob = ggml_get_rows(gctx, sm_rows, io.argmax_id);
            ggml_set_output(io.best_prob);
            ggml_build_forward_expand(gf, io.argmax_id);
            ggml_build_forward_expand(gf, io.best_prob);
        } else {
            ggml_set_output(io.probs);
            ggml_build_forward_expand(gf, io.argmax_id);
            ggml_build_forward_expand(gf, io.probs);
        }
    } else {
        ggml_set_output(io.logits);
        ggml_build_forward_expand(gf, io.logits);
    }
    return io;
}

DecoderGraphIO build_decoder_graph_batched(
    frontier_ctx * fctx,
    ggml_context * gctx,
    ggml_cgraph * gf,
    const std::vector<int> & active_slots,
    int kv_write_pos,
    int n_kv) {
    DecoderGraphIO io;
    const int n_tokens = static_cast<int>(active_slots.size());
    const int dec_dim = fctx->hp.dec_dim;
    const int dec_heads = fctx->hp.dec_heads;
    const int dec_kv_heads = fctx->hp.dec_kv_heads;
    const int dec_head_dim = dec_dim / dec_heads;
    const int kv_dim = dec_kv_heads * dec_head_dim;
    const float eps = fctx->hp.norm_eps;
    const float attn_scale = 1.0f / std::sqrt(static_cast<float>(dec_head_dim));
    const int max_ctx = fctx->max_kv_ctx;
    const size_t kv_el = ggml_type_size(fctx->kv_type);
    const size_t slot_stride = static_cast<size_t>(fctx->hp.dec_layers) * max_ctx * kv_dim * kv_el;
    const int rope_mode = fctx->hp.is_speech_llm_llama3 ? 2 : 0;
    ggml_tensor * rope_freqs = fctx->hp.is_speech_llm_llama3 ? fctx->w.rope_freqs : nullptr;
    const int rope_orig_ctx = fctx->hp.is_speech_llm_llama3 ? fctx->hp.rope_orig_ctx : fctx->hp.dec_max_seq_len;

    io.pos = ggml_new_tensor_1d(gctx, GGML_TYPE_I32, n_tokens);
    ggml_set_name(io.pos, "dec_pos");
    ggml_set_input(io.pos);

    io.tok_id = ggml_new_tensor_1d(gctx, GGML_TYPE_I32, n_tokens);
    ggml_set_name(io.tok_id, "tok_id");
    ggml_set_input(io.tok_id);
    ggml_tensor * x = ggml_get_rows(gctx, fctx->w.text_emb_w, io.tok_id); // [dec_dim, A]

    for (int il = 0; il < fctx->hp.dec_layers; ++il) {
        const auto & dw = fctx->w.dec[il];
        ggml_tensor * h = rms_norm_scale(gctx, x, dw.attn_norm_w, eps);

        ggml_tensor * q_raw = ggml_reshape_3d(
            gctx, ggml_mul_mat(gctx, dw.wq_w, h), dec_head_dim, dec_heads, n_tokens);
        ggml_tensor * k_raw = ggml_reshape_3d(
            gctx, ggml_mul_mat(gctx, dw.wk_w, h), dec_head_dim, dec_kv_heads, n_tokens);
        ggml_tensor * v_raw = ggml_mul_mat(gctx, dw.wv_w, h); // [kv_dim, A]

        ggml_tensor * q_rope = ggml_rope_ext(
            gctx, q_raw, io.pos, rope_freqs, dec_head_dim, rope_mode, rope_orig_ctx,
            fctx->hp.rope_theta, 1.0f, 0.0f, 1.0f, 0.0f, 0.0f);
        ggml_tensor * k_rope = ggml_rope_ext(
            gctx, k_raw, io.pos, rope_freqs, dec_head_dim, rope_mode, rope_orig_ctx,
            fctx->hp.rope_theta, 1.0f, 0.0f, 1.0f, 0.0f, 0.0f);

        ggml_tensor * attns = nullptr;
        for (int a = 0; a < n_tokens; ++a) {
            const size_t slot_base = static_cast<size_t>(active_slots[a]) * slot_stride;
            ggml_tensor * k_rope_a = ggml_view_3d(
                gctx, k_rope, dec_head_dim, dec_kv_heads, 1,
                k_rope->nb[1], k_rope->nb[2], static_cast<size_t>(a) * k_rope->nb[2]);
            const size_t k_off =
                slot_base + (static_cast<size_t>(il) * max_ctx + kv_write_pos) * kv_dim * kv_el;
            ggml_tensor * k_dst = ggml_view_3d(
                gctx, fctx->kv_k, dec_head_dim, dec_kv_heads, 1,
                dec_head_dim * kv_el, kv_dim * kv_el, k_off);
            ggml_build_forward_expand(gf, ggml_cpy(gctx, k_rope_a, k_dst));

            ggml_tensor * v_raw_a = ggml_view_2d(
                gctx, v_raw, kv_dim, 1, v_raw->nb[1], static_cast<size_t>(a) * v_raw->nb[1]);
            ggml_tensor * v_dst = ggml_view_2d(
                gctx, fctx->kv_v, kv_dim, 1, kv_dim * kv_el, k_off);
            ggml_build_forward_expand(gf, ggml_cpy(gctx, v_raw_a, v_dst));

            ggml_tensor * q_a = ggml_permute(
                gctx,
                ggml_view_3d(
                    gctx, q_rope, dec_head_dim, dec_heads, 1,
                    q_rope->nb[1], q_rope->nb[2], static_cast<size_t>(a) * q_rope->nb[2]),
                0, 2, 1, 3);
            const size_t k_layer_off =
                slot_base + static_cast<size_t>(il) * max_ctx * kv_dim * kv_el;
            ggml_tensor * k_a = ggml_view_3d(
                gctx, fctx->kv_k, dec_head_dim, n_kv, dec_kv_heads,
                kv_dim * kv_el, dec_head_dim * kv_el, k_layer_off);
            ggml_tensor * kq_a = ggml_mul_mat(gctx, k_a, q_a);
            ggml_tensor * kq_sm_a = ggml_soft_max_ext(gctx, kq_a, nullptr, attn_scale, 0.0f);
            ggml_tensor * v_raw_3d = ggml_view_3d(
                gctx, fctx->kv_v, dec_head_dim, n_kv, dec_kv_heads,
                kv_dim * kv_el, dec_head_dim * kv_el, k_layer_off);
            ggml_tensor * v_a = ggml_cont(gctx, ggml_permute(gctx, v_raw_3d, 1, 0, 2, 3));
            ggml_tensor * kqv_a = ggml_mul_mat(gctx, v_a, kq_sm_a);
            ggml_tensor * attn_a = ggml_cont_2d(
                gctx, ggml_permute(gctx, kqv_a, 0, 2, 1, 3), dec_dim, 1);
            attns = attns ? ggml_concat(gctx, attns, attn_a, 1) : attn_a;
        }

        x = ggml_add(gctx, x, ggml_mul_mat(gctx, dw.wo_w, attns));

        ggml_tensor * fh = rms_norm_scale(gctx, x, dw.ffn_norm_w, eps);
        ggml_tensor * gate = ggml_mul_mat(gctx, dw.w_gate_w, fh);
        ggml_tensor * up = ggml_mul_mat(gctx, dw.w_up_w, fh);
        ggml_tensor * ffn = ggml_mul_mat(gctx, dw.w_down_w, ggml_swiglu_split(gctx, gate, up));
        x = ggml_add(gctx, x, ffn);
    }

    ggml_tensor * last_norm = rms_norm_scale(gctx, x, fctx->w.dec_norm_w, eps);
    io.logits = ggml_mul_mat(gctx, fctx->w.final_proj_w, last_norm);
    ggml_set_output(io.logits);
    ggml_build_forward_expand(gf, io.logits);
    return io;
}

void compute_logprobs(const float * v, int n, std::vector<float> & out_lp) {
    float best_val = -std::numeric_limits<float>::infinity();
    for (int i = 0; i < n; ++i) {
        if (v[i] > best_val) {
            best_val = v[i];
        }
    }
    double sum_exp = 0.0;
    for (int i = 0; i < n; ++i) {
        sum_exp += std::exp(static_cast<double>(v[i]) - static_cast<double>(best_val));
    }
    const double lse = static_cast<double>(best_val) + (sum_exp > 0.0 ? std::log(sum_exp) : 30.0);
    out_lp.resize(static_cast<size_t>(n));
    for (int i = 0; i < n; ++i) {
        out_lp[i] = static_cast<float>(static_cast<double>(v[i]) - lse);
    }
}

bool is_hebrew_letter_utf8(const std::string & tok) {
    if (tok.size() != 2) {
        return false;
    }
    const uint8_t b0 = static_cast<uint8_t>(tok[0]);
    const uint8_t b1 = static_cast<uint8_t>(tok[1]);
    return b0 == 0xD7 && b1 >= 0x90 && b1 <= 0xAA;
}

bool is_word_token(const std::string & tok) {
    return is_hebrew_letter_utf8(tok) || tok == "'" || tok == "\"";
}

std::string strip_word_quotes(std::string s) {
    while (!s.empty() && (s.front() == '\'' || s.front() == '"')) {
        s.erase(s.begin());
    }
    while (!s.empty() && (s.back() == '\'' || s.back() == '"')) {
        s.pop_back();
    }
    for (size_t i = 0; i + 1 < s.size(); ++i) {
        if (static_cast<uint8_t>(s[i]) == 0xD7 && static_cast<uint8_t>(s[i + 1]) >= 0x90) {
            return s;
        }
    }
    return "";
}

struct BeamHyp {
    int slot = 0;
    std::vector<int> toks;
    double acoustic_sum = 0.0;
    double eos_lp = 0.0;
    double lm_sum = 0.0;
    int lp_count = 0;
    std::string cur_word;
    uint32_t lm_prev2 = 1;
    uint32_t lm_prev1 = 1;
    std::string bpe_pending;
    std::string lex_cur_word;
    double lex_sum = 0.0;
    uint32_t lex_prev_id = UINT32_MAX;
    int lex_streak = 0;
    bool finished = false;
    bool loop_hit = false;

    double total_score() const {
        return acoustic_sum + 0.06 * static_cast<double>(lp_count) + eos_lp + lm_sum + lex_sum;
    }
};

void score_flushed_lex_word(
    BeamHyp & h,
    const WordLexicon * lex,
    float oov_pen,
    float lk_bonus,
    float bg_weight) {
    if (!lex || h.lex_cur_word.empty()) {
        h.lex_cur_word.clear();
        return;
    }
    std::string clean = strip_word_quotes(std::move(h.lex_cur_word));
    h.lex_cur_word.clear();
    if (clean.empty()) {
        return;
    }
    int heb_len = 0;
    for (size_t i = 0; i + 1 < clean.size(); ++i) {
        if (static_cast<uint8_t>(clean[i]) == 0xD7 &&
            static_cast<uint8_t>(clean[i + 1]) >= 0x90 &&
            static_cast<uint8_t>(clean[i + 1]) <= 0xAA) {
            ++heb_len;
            ++i;
        }
    }
    const int32_t wid = lex->find_word(clean);
    if (wid >= 0) {
        const uint32_t uid = static_cast<uint32_t>(wid);
        const uint8_t cls = lex->entries[uid].cls;
        const float bg = (h.lex_streak >= 1 && h.lex_prev_id != UINT32_MAX)
            ? lex->find_lk_bigram(h.lex_prev_id, uid)
            : 0.0f;
        if (cls == 2) { // LK_ARAMAIC
            if (h.lex_streak >= 1) {
                h.lex_sum += static_cast<double>(lk_bonus) * (bg > 0.0f ? 1.0 : 0.35)
                           + static_cast<double>(bg_weight) * static_cast<double>(bg);
            }
            h.lex_streak = std::min(h.lex_streak + 1, 16);
            h.lex_prev_id = uid;
        } else if (cls == 4) { // SHARED
            if (h.lex_streak >= 1 && bg > 0.0f) {
                h.lex_sum += static_cast<double>(lk_bonus)
                           + static_cast<double>(bg_weight) * static_cast<double>(bg);
                h.lex_streak = std::min(h.lex_streak + 1, 16);
                h.lex_prev_id = uid;
            } else {
                h.lex_streak = (h.lex_streak > 0) ? (h.lex_streak - 1) : 0;
                h.lex_prev_id = (h.lex_streak > 0) ? uid : UINT32_MAX;
            }
        } else if (cls == 1) { // YIDDISH
            h.lex_streak = 0;
            h.lex_prev_id = UINT32_MAX;
        } else { // MODERN_HE
            if (h.lex_streak >= 1 && bg > 0.0f) {
                h.lex_sum += 0.5 * static_cast<double>(lk_bonus)
                           + static_cast<double>(bg_weight) * static_cast<double>(bg);
            }
            h.lex_streak = 0;
            h.lex_prev_id = uid;
        }
    } else {
        if (!lex->in_lexicon_or_morph(clean) && heb_len >= 3) {
            h.lex_sum -= static_cast<double>(oov_pen);
        }
        h.lex_streak = 0;
        h.lex_prev_id = UINT32_MAX;
    }
}

void advance_beam_lexicon(
    BeamHyp & h,
    int tok,
    bool is_eos,
    const std::vector<std::string> & vocab,
    bool is_llama3_bpe,
    const std::vector<int32_t> * tok_types,
    const WordLexicon * lex,
    float oov_pen,
    float lk_bonus,
    float bg_weight) {
    if (!lex || (oov_pen == 0.0f && lk_bonus == 0.0f && bg_weight == 0.0f)) {
        return;
    }
    if (!is_eos && tok >= 0 && tok < static_cast<int>(vocab.size())) {
        bool skip = false;
        if (is_llama3_bpe) {
            if (tok_types && static_cast<size_t>(tok) < tok_types->size() && (*tok_types)[tok] == 3) {
                skip = true;
            }
        } else if (tok < 4) {
            skip = true;
        }
        if (!skip) {
            const std::string raw = is_llama3_bpe
                ? decode_gpt2_bpe_str(vocab[static_cast<size_t>(tok)])
                : vocab[static_cast<size_t>(tok)];
            if (h.bpe_pending.size() + raw.size() <= 512) {
                h.bpe_pending += raw;
            }
        }
    }

    const size_t n = h.bpe_pending.size();
    const auto * p = reinterpret_cast<const uint8_t *>(h.bpe_pending.data());
    size_t i = 0;
    while (i < n) {
        uint32_t cp = 0;
        size_t step = 1;
        if (p[i] < 0x80) {
            cp = p[i];
            step = 1;
        } else if ((p[i] & 0xE0) == 0xC0) {
            if (i + 1 >= n) break;
            cp = ((p[i] & 0x1F) << 6) | (p[i + 1] & 0x3F);
            step = 2;
        } else if ((p[i] & 0xF0) == 0xE0) {
            if (i + 2 >= n) break;
            cp = ((p[i] & 0x0F) << 12) | ((p[i + 1] & 0x3F) << 6) | (p[i + 2] & 0x3F);
            step = 3;
        } else if ((p[i] & 0xF8) == 0xF0) {
            if (i + 3 >= n) break;
            cp = ((p[i] & 0x07) << 18) | ((p[i + 1] & 0x3F) << 12) | ((p[i + 2] & 0x3F) << 6) | (p[i + 3] & 0x3F);
            step = 4;
        } else {
            cp = 0;
            step = 1;
        }
        i += step;

        if (cp >= 0x05D0 && cp <= 0x05EA) {
            if (h.lex_cur_word.size() < 252) {
                h.lex_cur_word.push_back(static_cast<char>(0xC0 | (cp >> 6)));
                h.lex_cur_word.push_back(static_cast<char>(0x80 | (cp & 0x3F)));
            }
        } else if (cp == 0x05F0) {
            if (h.lex_cur_word.size() < 250) h.lex_cur_word += "\xD7\x95\xD7\x95"; // װ -> וו
        } else if (cp == 0x05F1) {
            if (h.lex_cur_word.size() < 250) h.lex_cur_word += "\xD7\x95\xD7\x99"; // ױ -> וי
        } else if (cp == 0x05F2) {
            if (h.lex_cur_word.size() < 250) h.lex_cur_word += "\xD7\x99\xD7\x99"; // ײ -> יי
        } else if (cp >= 0x0591 && cp <= 0x05C7) {
            // Strip cantillation & niqqud cleanly without breaking words
        } else if (cp == '\'' || cp == 0x05F3 || cp == 0x2018 || cp == 0x2019) {
            if (!h.lex_cur_word.empty() && h.lex_cur_word.size() < 254) {
                h.lex_cur_word.push_back('\'');
            }
        } else if (cp == '"' || cp == 0x05F4 || cp == 0x201C || cp == 0x201D) {
            if (!h.lex_cur_word.empty() && h.lex_cur_word.size() < 254) {
                h.lex_cur_word.push_back('"');
            }
        } else {
            score_flushed_lex_word(h, lex, oov_pen, lk_bonus, bg_weight);
        }
    }
    if (i > 0) {
        h.bpe_pending.erase(0, i);
    }
    if (is_eos) {
        h.bpe_pending.clear();
        score_flushed_lex_word(h, lex, oov_pen, lk_bonus, bg_weight);
    }
}

void advance_beam_lm(
    BeamHyp & h,
    int tok,
    bool is_eos,
    const std::vector<std::string> & vocab,
    const WordNgramLM * lm,
    float lm_alpha,
    float lm_beta) {
    if (!lm || (lm_alpha == 0.0f && lm_beta == 0.0f)) {
        return;
    }
    const std::string & s = (!is_eos && tok >= 4 && tok < static_cast<int>(vocab.size())) ? vocab[tok] : std::string();
    if (!is_eos && is_word_token(s)) {
        if (h.cur_word.size() < 256) {
            h.cur_word += s;
        }
        return;
    }
    if (!h.cur_word.empty()) {
        std::string clean = strip_word_quotes(std::move(h.cur_word));
        h.cur_word.clear();
        if (!clean.empty()) {
            uint32_t next_id = 0;
            const float lp = lm->score_word(h.lm_prev2, h.lm_prev1, clean, &next_id);
            h.lm_sum += static_cast<double>(lm_alpha) * static_cast<double>(lp) + static_cast<double>(lm_beta);
            h.lm_prev2 = h.lm_prev1;
            h.lm_prev1 = next_id;
        }
    }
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
    const char * arch_s = (arch_k >= 0) ? gguf_get_val_str(gctx, arch_k) : nullptr;
    if (!arch_s || (std::strcmp(arch_s, "omnilingual_wav2vec2_llama") != 0 &&
                    std::strcmp(arch_s, "yiddish_speech_llm_llama3") != 0)) {
        cleanup_gguf();
        set_err(err_buf, err_cap, "Unsupported GGUF architecture (expected omnilingual_wav2vec2_llama or yiddish_speech_llm_llama3)");
        return nullptr;
    }
    fctx->hp.is_speech_llm_llama3 = (std::strcmp(arch_s, "yiddish_speech_llm_llama3") == 0);

    get_u32_kv(gctx, "frontier.enc_layers", &fctx->hp.enc_layers);
    get_u32_kv(gctx, "frontier.enc_dim", &fctx->hp.enc_dim);
    get_u32_kv(gctx, "frontier.enc_heads", &fctx->hp.enc_heads);
    get_u32_kv(gctx, "frontier.enc_ffn_dim", &fctx->hp.enc_ffn_dim);
    get_u32_kv(gctx, "frontier.pos_conv_kernel", &fctx->hp.pos_conv_kernel);
    get_u32_kv(gctx, "frontier.pos_conv_groups", &fctx->hp.pos_conv_groups);
    get_u32_kv(gctx, "frontier.proj_mix_layers", &fctx->hp.proj_mix_layers);
    get_u32_kv(gctx, "frontier.dec_layers", &fctx->hp.dec_layers);
    get_u32_kv(gctx, "frontier.dec_dim", &fctx->hp.dec_dim);
    get_u32_kv(gctx, "frontier.dec_heads", &fctx->hp.dec_heads);
    if (!get_u32_kv(gctx, "frontier.dec_kv_heads", &fctx->hp.dec_kv_heads)) {
        fctx->hp.dec_kv_heads = fctx->hp.dec_heads;
    }
    get_u32_kv(gctx, "frontier.dec_ffn_dim", &fctx->hp.dec_ffn_dim);
    get_u32_kv(gctx, "frontier.dec_max_seq_len", &fctx->hp.dec_max_seq_len);
    get_f32_kv(gctx, "frontier.rope_theta", &fctx->hp.rope_theta);
    if (!get_u32_kv(gctx, "frontier.rope_orig_ctx", &fctx->hp.rope_orig_ctx)) {
        fctx->hp.rope_orig_ctx = fctx->hp.dec_max_seq_len;
    }
    get_f32_kv(gctx, "frontier.norm_eps", &fctx->hp.norm_eps);
    get_u32_kv(gctx, "frontier.vocab_size", &fctx->hp.vocab_size);
    get_u32_kv(gctx, "frontier.bos_id", &fctx->hp.bos_id);
    get_u32_kv(gctx, "frontier.pad_id", &fctx->hp.pad_id);
    get_u32_kv(gctx, "frontier.eos_id", &fctx->hp.eos_id);
    if (fctx->hp.is_speech_llm_llama3) {
        fctx->hp.unk_id = -1;
        get_u32_kv(gctx, "frontier.unk_id", &fctx->hp.unk_id);
        get_i32_arr_kv(gctx, "frontier.audio_prefix_ids", fctx->audio_prefix_ids);
        get_i32_arr_kv(gctx, "frontier.stt_suffix_ids", fctx->stt_suffix_ids);
        get_i32_arr_kv(gctx, "frontier.speech_en_suffix_ids", fctx->speech_en_suffix_ids);
        get_i32_arr_kv(gctx, "frontier.text_yi_prefix_ids", fctx->text_yi_prefix_ids);
        get_i32_arr_kv(gctx, "frontier.text_en_tag_ids", fctx->text_en_tag_ids);
        get_i32_arr_kv(gctx, "frontier.text_en_prefix_ids", fctx->text_en_prefix_ids);
        get_i32_arr_kv(gctx, "frontier.text_yi_tag_ids", fctx->text_yi_tag_ids);
        get_i32_arr_kv(gctx, "tokenizer.ggml.token_type", fctx->tok_types);
    } else {
        get_u32_kv(gctx, "frontier.unk_id", &fctx->hp.unk_id);
        get_u32_kv(gctx, "frontier.lid_marker_id", &fctx->hp.lid_marker_id);
    }

    if (fctx->hp.enc_layers < 1 || fctx->hp.enc_layers > kMaxEncLayers ||
        fctx->hp.dec_layers < 1 || fctx->hp.dec_layers > kMaxDecLayers ||
        fctx->hp.dec_kv_heads < 1 || (fctx->hp.dec_heads % fctx->hp.dec_kv_heads) != 0) {
        cleanup_gguf();
        set_err(err_buf, err_cap, "Unexpected layer or GQA head count in GGUF metadata");
        return nullptr;
    }
    fctx->w.enc.resize(static_cast<size_t>(fctx->hp.enc_layers));
    fctx->w.dec.resize(static_cast<size_t>(fctx->hp.dec_layers));
    if (fctx->hp.is_speech_llm_llama3 &&
        (fctx->audio_prefix_ids.empty() || fctx->stt_suffix_ids.empty())) {
        cleanup_gguf();
        set_err(err_buf, err_cap, "Missing Speech-LLM prompt token ID arrays in GGUF");
        return nullptr;
    }
    if (const char * tm = std::getenv("FRONTIER_TASK_MODE"); tm && std::strcmp(tm, "speech_en") == 0) {
        fctx->task_mode = 1;
    }

    const int64_t tok_k = gguf_find_key(gctx, "tokenizer.ggml.tokens");
    if (tok_k < 0) {
        cleanup_gguf();
        set_err(err_buf, err_cap, "Missing tokenizer.ggml.tokens in GGUF");
        return nullptr;
    }
    const size_t n_toks = gguf_get_arr_n(gctx, tok_k);
    fctx->vocab.reserve(n_toks);
    fctx->token_to_id.reserve(n_toks);
    for (size_t i = 0; i < n_toks; ++i) {
        const char * s = gguf_get_arr_str(gctx, tok_k, i);
        fctx->vocab.emplace_back(s ? s : "");
        fctx->token_to_id.emplace(fctx->vocab.back(), static_cast<int32_t>(i));
    }
    const int64_t mrg_k = gguf_find_key(gctx, "tokenizer.ggml.merges");
    if (mrg_k >= 0) {
        const size_t n_mrg = gguf_get_arr_n(gctx, mrg_k);
        fctx->bpe_ranks.reserve(n_mrg);
        for (size_t i = 0; i < n_mrg; ++i) {
            const char * ms = gguf_get_arr_str(gctx, mrg_k, i);
            if (!ms) continue;
            const char * sp = std::strchr(ms, ' ');
            if (!sp) continue;
            std::string key(ms, static_cast<size_t>(sp - ms));
            key.push_back('\x01');
            key += (sp + 1);
            fctx->bpe_ranks.emplace(std::move(key), static_cast<int>(i));
        }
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
    const char * disable_fa_env = std::getenv("FRONTIER_DISABLE_FA");
    fctx->use_fa = fctx->is_gpu && fctx->kv_type == GGML_TYPE_F16 &&
                   !(disable_fa_env && std::strcmp(disable_fa_env, "1") == 0);
    const char * disable_spec_env = std::getenv("FRONTIER_DISABLE_SPEC");
    fctx->enable_spec = !(disable_spec_env && std::strcmp(disable_spec_env, "1") == 0);

    if (const char * beam_env = std::getenv("FRONTIER_BEAM_SIZE"); beam_env && beam_env[0]) {
        const long b = std::strtol(beam_env, nullptr, 10);
        if (b >= 1 && b <= 8) {
            fctx->beam_size = static_cast<int>(b);
        }
    }
    if (const char * alpha_env = std::getenv("FRONTIER_LM_ALPHA"); alpha_env && alpha_env[0]) {
        fctx->lm_alpha = std::strtof(alpha_env, nullptr);
    }
    if (const char * beta_env = std::getenv("FRONTIER_LM_BETA"); beta_env && beta_env[0]) {
        fctx->lm_beta = std::strtof(beta_env, nullptr);
    }
    if (const char * lm_env = std::getenv("FRONTIER_LM_PATH"); lm_env && lm_env[0]) {
        std::string lm_err;
        if (!WordNgramLM::load(lm_env, fctx->lm, lm_err)) {
            cleanup_gguf();
            set_err(err_buf, err_cap, lm_err);
            return nullptr;
        }
    }
    if (const char * oov_env = std::getenv("FRONTIER_LEX_OOV_PENALTY"); oov_env && oov_env[0]) {
        fctx->lex_oov_penalty = std::strtof(oov_env, nullptr);
    }
    if (const char * lkb_env = std::getenv("FRONTIER_LEX_LK_BONUS"); lkb_env && lkb_env[0]) {
        fctx->lex_lk_bonus = std::strtof(lkb_env, nullptr);
    }
    if (const char * bgw_env = std::getenv("FRONTIER_LEX_BG_WEIGHT"); bgw_env && bgw_env[0]) {
        fctx->lex_bg_weight = std::strtof(bgw_env, nullptr);
    }
    if (const char * lex_env = std::getenv("FRONTIER_LEX_PATH"); lex_env && lex_env[0]) {
        std::string lex_err;
        if (!WordLexicon::load(lex_env, fctx->lex, lex_err)) {
            cleanup_gguf();
            set_err(err_buf, err_cap, lex_err);
            return nullptr;
        }
    }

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
    fctx->decode_sched = ggml_backend_sched_new(backends.data(), nullptr, static_cast<int>(backends.size()), 4096, false, true);
    if (!fctx->decode_sched) {
        cleanup_gguf();
        set_err(err_buf, err_cap, "Failed to create ggml decode scheduler");
        return nullptr;
    }

    const int64_t n_tensors = gguf_get_n_tensors(gctx);
    const bool is_v3 = fctx->hp.is_speech_llm_llama3;
    const int total_layers = is_v3 ? (fctx->hp.dec_layers + fctx->hp.enc_layers) : fctx->hp.enc_layers;
    auto layer_slot = [&](const char * name) -> int {
        if (is_v3) {
            const int dl = parse_dec_layer_idx(name);
            if (dl >= 0 && dl < fctx->hp.dec_layers) {
                return dl;
            }
            const int el = parse_enc_layer_idx(name);
            if (el >= 0 && el < fctx->hp.enc_layers) {
                return fctx->hp.dec_layers + el;
            }
            return -1;
        }
        const int el = parse_enc_layer_idx(name);
        return (el >= 0 && el < fctx->hp.enc_layers) ? el : -1;
    };

    size_t base_gpu_bytes = 0;
    std::vector<size_t> layer_bytes(static_cast<size_t>(total_layers), 0);
    for (int64_t i = 0; i < n_tensors; ++i) {
        const char * name = gguf_get_tensor_name(gctx, i);
        ggml_tensor * src = ggml_get_tensor(meta_ctx, name);
        if (!src) {
            cleanup_gguf();
            set_err(err_buf, err_cap, std::string("Failed to lookup tensor in meta_ctx: ") + name);
            return nullptr;
        }
        const int slot = layer_slot(name);
        const size_t nb = ggml_nbytes(src);
        if (slot < 0) {
            base_gpu_bytes += nb;
        } else {
            layer_bytes[static_cast<size_t>(slot)] += nb;
        }
    }

    auto reset_weight_allocs = [&]() {
        fctx->reset_decode_cache();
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
        fctx->max_kv_slots = 1;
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
            const int slot = layer_slot(name);
            if (!on_gpu || (slot >= 0 && slot >= gpu_layers)) {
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
            const int slot = layer_slot(name);
            const bool place_on_cpu = on_gpu && slot >= 0 && slot >= gpu_layers;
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

        if (!ensure_kv_cache(fctx.get(), 2048, fctx->beam_size, fail_err)) {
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

        int try_layers = total_layers;
        if (const char * gl_env = std::getenv("FRONTIER_GPU_LAYERS"); gl_env && gl_env[0]) {
            char * endp = nullptr;
            const long v = std::strtol(gl_env, &endp, 10);
            if (endp != gl_env && *endp == '\0' && v >= 0 && v <= total_layers) {
                try_layers = static_cast<int>(v);
            }
        } else if (free_vram > 0) {
            const int kv_dim = fctx->hp.dec_kv_heads * (fctx->hp.dec_dim / fctx->hp.dec_heads);
            const size_t kv_slots = is_v3
                ? static_cast<size_t>(std::max(1, fctx->beam_size))
                : static_cast<size_t>(std::max(0, fctx->beam_size - 1));
            const size_t extra_kv =
                kv_slots *
                static_cast<size_t>(fctx->hp.dec_layers) * 2048ULL *
                static_cast<size_t>(kv_dim) * ggml_type_size(fctx->kv_type) * 2ULL;
            const size_t kHeadroom = 1152ULL * 1024ULL * 1024ULL + extra_kv;
            if (free_vram <= kHeadroom + base_gpu_bytes) {
                try_layers = -1;
            } else {
                const size_t budget = free_vram - kHeadroom;
                size_t used = base_gpu_bytes;
                try_layers = 0;
                for (int i = 0; i < total_layers; ++i) {
                    if (used + layer_bytes[static_cast<size_t>(i)] > budget) {
                        break;
                    }
                    used += layer_bytes[static_cast<size_t>(i)];
                    try_layers = i + 1;
                }
            }
        }

        bool allocated_gpu = false;
        while (try_layers >= 0) {
            if (try_alloc_weights(try_layers, true, to_load, alloc_err)) {
                const int enc_gpu = is_v3 ? std::max(0, try_layers - fctx->hp.dec_layers) : try_layers;
                const int dec_gpu = is_v3 ? std::min(try_layers, fctx->hp.dec_layers) : fctx->hp.dec_layers;
                fctx->gpu_enc_layers = enc_gpu;
                allocated_gpu = true;
                if (try_layers < total_layers) {
                    if (is_v3) {
                        std::fprintf(
                            stderr,
                            "frontier: GPU hybrid offload (%d/%d decoder + %d/%d encoder layers on GPU)\n",
                            dec_gpu,
                            fctx->hp.dec_layers,
                            enc_gpu,
                            fctx->hp.enc_layers);
                    } else {
                        std::fprintf(
                            stderr,
                            "frontier: GPU hybrid offload (%d/%d encoder layers + decoder on GPU)\n",
                            try_layers,
                            fctx->hp.enc_layers);
                    }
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

    if (fctx->hp.is_speech_llm_llama3) {
        const int k_mix = fctx->hp.proj_mix_layers;
        std::vector<float> lw(static_cast<size_t>(k_mix), 0.0f);
        ggml_backend_tensor_get(fctx->w.proj_layer_weights, lw.data(), 0, lw.size() * sizeof(float));
        float max_lw = -std::numeric_limits<float>::infinity();
        for (float v : lw) {
            if (v > max_lw) max_lw = v;
        }
        double sum_exp = 0.0;
        fctx->proj_mix_weights.resize(static_cast<size_t>(k_mix));
        for (int i = 0; i < k_mix; ++i) {
            const double e = std::exp(static_cast<double>(lw[i]) - static_cast<double>(max_lw));
            fctx->proj_mix_weights[static_cast<size_t>(i)] = static_cast<float>(e);
            sum_exp += e;
        }
        if (sum_exp > 0.0) {
            for (float & wv : fctx->proj_mix_weights) {
                wv = static_cast<float>(static_cast<double>(wv) / sum_exp);
            }
        }
    }

    // Pre-reserve scheduler high-water scratch buffers once at startup on full-GPU hosts
    // so growing rolling live previews never trigger ~250ms cudaFree/cudaMalloc stalls.
    if (fctx->is_gpu && fctx->hp.is_speech_llm_llama3 && fctx->gpu_enc_layers == fctx->hp.enc_layers) {
        const size_t dec_graph_nodes = std::max<size_t>(
            4096, static_cast<size_t>(fctx->hp.dec_layers) * 96 + 512);
        const size_t dec_meta_bytes =
            ggml_tensor_overhead() * dec_graph_nodes + ggml_graph_overhead_custom(dec_graph_nodes, false);
        const size_t enc_meta_bytes =
            ggml_tensor_overhead() * 16384 + ggml_graph_overhead_custom(16384, false);
        if (fctx->gbuf.size() < std::max(enc_meta_bytes, dec_meta_bytes)) {
            fctx->gbuf.resize(std::max(enc_meta_bytes, dec_meta_bytes));
        }
        // Reserve worst-case 12s live encoder graph + 256-token prefill graph on ctx->sched
        if (ggml_context * rctx = ggml_init({enc_meta_bytes, fctx->gbuf.data(), true})) {
            const int res_samples = 16000 * 12;
            const int res_frames = compute_fe_frames(res_samples);
            ggml_cgraph * rgf = ggml_new_graph_custom(rctx, 16384, false);
            build_encode_graph(fctx.get(), rctx, rgf, res_samples, res_frames, false);
            ggml_backend_sched_reserve(fctx->sched, rgf);
            ggml_free(rctx);
        }
        if (fctx->max_kv_ctx >= 512) {
            if (ggml_context * rctx = ggml_init({dec_meta_bytes, fctx->gbuf.data(), true})) {
                ggml_cgraph * rgf = ggml_new_graph_custom(rctx, dec_graph_nodes, false);
                build_decoder_graph(fctx.get(), rctx, rgf, true, 256, 0, 256, false, 32, true);
                ggml_backend_sched_reserve(fctx->sched, rgf);
                ggml_free(rctx);
            }
        }
    }

    return fctx.release();
}

extern "C" void frontier_free(frontier_ctx * ctx) {
    delete ctx;
}

extern "C" int frontier_is_gpu(const frontier_ctx * ctx) {
    return (ctx && ctx->is_gpu) ? 1 : 0;
}

static int pick_kv_bucket(int needed, int max_ctx) {
    int cap = 256;
    while (cap < needed && cap < max_ctx) {
        cap = (cap < 1024) ? (cap * 2) : (cap + 512);
    }
    return std::min(max_ctx, ((std::max(cap, needed) + 255) / 256) * 256);
}

static bool ensure_cached_decode_graph(
    frontier_ctx * ctx,
    int want_cap,
    size_t dec_meta_bytes,
    size_t dec_graph_nodes,
    char * err_buf,
    size_t err_cap) {
    const int dec_head_dim = ctx->hp.dec_dim / ctx->hp.dec_heads;
    const bool dec_fa_dim_ok =
        dec_head_dim == 64 || dec_head_dim == 80 || dec_head_dim == 96 ||
        dec_head_dim == 112 || dec_head_dim == 128 || dec_head_dim == 256;
    const bool want_fa = ctx->use_fa && dec_fa_dim_ok;
    if (ctx->dec_cache.allocated &&
        ctx->dec_cache.kv_cap == want_cap &&
        ctx->dec_cache.use_fa == want_fa) {
        return true;
    }
    ctx->reset_decode_cache();
    if (ctx->dec_cache.gbuf.size() < dec_meta_bytes) {
        ctx->dec_cache.gbuf.resize(dec_meta_bytes);
    }
    ctx->dec_cache.gctx = ggml_init({dec_meta_bytes, ctx->dec_cache.gbuf.data(), true});
    if (!ctx->dec_cache.gctx) {
        set_err(err_buf, err_cap, "Failed to create cached decoder step context");
        return false;
    }
    ctx->dec_cache.gf = ggml_new_graph_custom(ctx->dec_cache.gctx, dec_graph_nodes, false);
    ctx->dec_cache.io = build_decoder_graph(
        ctx, ctx->dec_cache.gctx, ctx->dec_cache.gf, false, 1, 0, want_cap, false, 0, true);
    ggml_backend_sched_reset(ctx->decode_sched);
    if (!ggml_backend_sched_alloc_graph(ctx->decode_sched, ctx->dec_cache.gf)) {
        ctx->reset_decode_cache();
        set_err(err_buf, err_cap, "Failed to allocate cached decoder step graph");
        return false;
    }
    ctx->dec_cache.kv_cap = ctx->dec_cache.io.kv_len;
    ctx->dec_cache.use_fa = ctx->dec_cache.io.use_fa;
    if (ctx->dec_cache.use_fa) {
        const ggml_fp16_t h_zero = ggml_fp32_to_fp16(0.0f);
        const ggml_fp16_t h_ninf = ggml_fp32_to_fp16(-std::numeric_limits<float>::infinity());
        const size_t total = static_cast<size_t>(ctx->dec_cache.kv_cap) * ctx->dec_cache.io.mask_rows;
        ctx->dec_cache.mask_f16.assign(total, h_ninf);
        for (int r = 1; r < ctx->dec_cache.io.mask_rows; ++r) {
            ctx->dec_cache.mask_f16[static_cast<size_t>(r) * ctx->dec_cache.kv_cap] = h_zero;
        }
    } else {
        ctx->dec_cache.mask_f32.assign(
            static_cast<size_t>(ctx->dec_cache.kv_cap),
            -std::numeric_limits<float>::infinity());
    }
    ctx->dec_cache.allocated = true;
    return true;
}

static bool decode_after_prefill(
    frontier_ctx * ctx,
    int s_prefill,
    int max_gen,
    int beam_size,
    size_t dec_meta_bytes,
    size_t dec_graph_nodes,
    int n_samples,
    bool allow_lm_lex,
    std::vector<float> & logits,
    std::vector<int> & generated,
    double & sum_lp,
    int & lp_count,
    bool & loop_hit,
    char * err_buf,
    size_t err_cap,
    int init_tok = -1,
    float init_lp = 0.0f) {
    const bool use_lm = allow_lm_lex && (ctx->lm != nullptr);
    const bool use_lex = allow_lm_lex && (ctx->lex != nullptr);
    if (beam_size == 1 && !use_lm && !use_lex) {
        int next_tok = init_tok;
        float tok_lp = init_lp;
        if (next_tok < 0) {
            token_logprob(logits, &next_tok, &tok_lp);
        }

        const ggml_fp16_t h_zero = ggml_fp32_to_fp16(0.0f);
        const ggml_fp16_t h_ninf = ggml_fp32_to_fp16(-std::numeric_limits<float>::infinity());
        const float f_ninf = -std::numeric_limits<float>::infinity();

        // 4. Autoregressive cached decode loop (persistent bucketed graph -> CUDA Graphs + 8-byte GPU argmax!)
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
            const int want_cap = pick_kv_bucket(n_kv, ctx->max_kv_ctx);
            if (!ensure_cached_decode_graph(ctx, want_cap, dec_meta_bytes, dec_graph_nodes, err_buf, err_cap)) {
                return false;
            }

            auto & dc = ctx->dec_cache;
            const int32_t tok_i32 = static_cast<int32_t>(next_tok);
            const int32_t pos_i32 = static_cast<int32_t>(cur_pos);
            const int64_t pos_i64 = static_cast<int64_t>(cur_pos);
            ggml_backend_tensor_set(dc.io.tok_id, &tok_i32, 0, sizeof(tok_i32));
            ggml_backend_tensor_set(dc.io.pos, &pos_i32, 0, sizeof(pos_i32));
            ggml_backend_tensor_set(dc.io.pos_i64, &pos_i64, 0, sizeof(pos_i64));

            if (dc.use_fa) {
                ggml_fp16_t * row0 = dc.mask_f16.data();
                std::fill_n(row0, cur_pos + 1, h_zero);
                if (cur_pos + 1 < dc.kv_cap) {
                    std::fill_n(row0 + cur_pos + 1, dc.kv_cap - (cur_pos + 1), h_ninf);
                }
                ggml_backend_tensor_set(dc.io.mask, dc.mask_f16.data(), 0, dc.mask_f16.size() * sizeof(ggml_fp16_t));
            } else {
                float * row0 = dc.mask_f32.data();
                std::fill_n(row0, cur_pos + 1, 0.0f);
                if (cur_pos + 1 < dc.kv_cap) {
                    std::fill_n(row0 + cur_pos + 1, dc.kv_cap - (cur_pos + 1), f_ninf);
                }
                ggml_backend_tensor_set(dc.io.mask, dc.mask_f32.data(), 0, dc.mask_f32.size() * sizeof(float));
            }

            if (ggml_backend_sched_graph_compute(ctx->decode_sched, dc.gf) != GGML_STATUS_SUCCESS) {
                set_err(err_buf, err_cap, "Decoder step compute graph failed");
                return false;
            }
            int32_t best_id = 0;
            float best_p = 1e-13f;
            ggml_backend_tensor_get(dc.io.argmax_id, &best_id, 0, sizeof(best_id));
            ggml_backend_tensor_get(dc.io.best_prob, &best_p, 0, sizeof(best_p));
            next_tok = static_cast<int>(best_id);
            tok_lp = std::log(std::max(best_p, 1e-13f));
        }
        return true;
    }

    // 4B. Batched beam search with optional Heimish word LM + 3YLX lexicon shallow fusion
    if (beam_size > 1 && s_prefill > 0) {
        std::vector<std::pair<int, int>> init_copies;
        init_copies.reserve(static_cast<size_t>(beam_size - 1));
        for (int b = 1; b < beam_size; ++b) {
            init_copies.emplace_back(0, b);
        }
        std::string cp_err;
        if (!copy_kv_range(ctx, init_copies, 0, s_prefill, cp_err)) {
            set_err(err_buf, err_cap, cp_err);
            return false;
        }
    }

    const int v_sz = ctx->hp.vocab_size;
    std::vector<float> lps;
    compute_logprobs(logits.data(), v_sz, lps);
    std::vector<int> top_ids(static_cast<size_t>(v_sz));
    for (int i = 0; i < v_sz; ++i) top_ids[i] = i;
    const int init_k = std::min(v_sz, beam_size + 2);
    std::partial_sort(
        top_ids.begin(), top_ids.begin() + init_k, top_ids.end(),
        [&](int a, int b) { return lps[a] > lps[b]; });

    std::vector<BeamHyp> active;
    std::vector<BeamHyp> completed;
    for (int i = 0; i < init_k; ++i) {
        const int tok = top_ids[i];
        if (tok != ctx->hp.eos_id && (tok == ctx->hp.pad_id || tok == ctx->hp.unk_id)) {
            continue;
        }
        BeamHyp h;
        if (tok == ctx->hp.eos_id) {
            h.eos_lp = static_cast<double>(lps[tok]);
            h.finished = true;
            completed.push_back(std::move(h));
            continue;
        }
        h.acoustic_sum = static_cast<double>(lps[tok]);
        if (static_cast<int>(active.size()) < beam_size) {
            h.slot = static_cast<int>(active.size());
            h.lp_count = 1;
            h.toks.push_back(tok);
            if (use_lm) {
                advance_beam_lm(h, tok, false, ctx->vocab, ctx->lm.get(), ctx->lm_alpha, ctx->lm_beta);
            }
            if (use_lex) {
                advance_beam_lexicon(
                    h, tok, false, ctx->vocab, ctx->hp.is_speech_llm_llama3, &ctx->tok_types,
                    ctx->lex.get(), ctx->lex_oov_penalty, ctx->lex_lk_bonus, ctx->lex_bg_weight);
            }
            active.push_back(std::move(h));
        }
    }

    for (int step = 0; step < max_gen && !active.empty(); ++step) {
        const int cur_pos = s_prefill + step;
        const int n_kv = cur_pos + 1;
        const int A = static_cast<int>(active.size());

        std::vector<int> active_slots(static_cast<size_t>(A));
        std::vector<int32_t> tok_ids(static_cast<size_t>(A));
        std::vector<int32_t> pos_ids(static_cast<size_t>(A), cur_pos);
        for (int a = 0; a < A; ++a) {
            active_slots[a] = active[a].slot;
            tok_ids[a] = static_cast<int32_t>(active[a].toks.back());
        }

        ggml_context * gctx = ggml_init({dec_meta_bytes, ctx->gbuf.data(), true});
        if (!gctx) {
            set_err(err_buf, err_cap, "Failed to create batched decoder step context");
            return false;
        }
        ggml_cgraph * gf = ggml_new_graph_custom(gctx, dec_graph_nodes, false);
        DecoderGraphIO step_io = build_decoder_graph_batched(ctx, gctx, gf, active_slots, cur_pos, n_kv);

        ggml_backend_sched_reset(ctx->sched);
        if (!ggml_backend_sched_alloc_graph(ctx->sched, gf)) {
            ggml_free(gctx);
            set_err(err_buf, err_cap, "Failed to allocate batched decoder step graph");
            return false;
        }
        ggml_backend_tensor_set(step_io.tok_id, tok_ids.data(), 0, tok_ids.size() * sizeof(int32_t));
        ggml_backend_tensor_set(step_io.pos, pos_ids.data(), 0, pos_ids.size() * sizeof(int32_t));

        if (ggml_backend_sched_graph_compute(ctx->sched, gf) != GGML_STATUS_SUCCESS) {
            ggml_free(gctx);
            set_err(err_buf, err_cap, "Batched decoder step compute graph failed");
            return false;
        }
        std::vector<float> batch_logits(static_cast<size_t>(A) * v_sz);
        ggml_backend_tensor_get(step_io.logits, batch_logits.data(), 0, batch_logits.size() * sizeof(float));
        ggml_free(gctx);

        struct Expanded {
            int parent;
            int tok;
            BeamHyp hyp;
        };
        std::vector<Expanded> cands;
        const int per_beam_k = std::min(v_sz, beam_size + 3);
        cands.reserve(static_cast<size_t>(A) * per_beam_k);

        for (int a = 0; a < A; ++a) {
            compute_logprobs(batch_logits.data() + static_cast<size_t>(a) * v_sz, v_sz, lps);
            std::partial_sort(
                top_ids.begin(), top_ids.begin() + per_beam_k, top_ids.end(),
                [&](int x, int y) { return lps[x] > lps[y]; });
            for (int i = 0; i < per_beam_k; ++i) {
                const int tok = top_ids[i];
                if (tok != ctx->hp.eos_id && (tok == ctx->hp.pad_id || tok == ctx->hp.unk_id)) {
                    continue;
                }
                if (tok == ctx->hp.eos_id && lps[tok] < -2.5f) {
                    continue;
                }
                BeamHyp nh = active[a];
                if (tok == ctx->hp.eos_id) {
                    nh.eos_lp = static_cast<double>(lps[tok]);
                    nh.finished = true;
                    if (use_lm) {
                        advance_beam_lm(nh, tok, true, ctx->vocab, ctx->lm.get(), ctx->lm_alpha, ctx->lm_beta);
                    }
                    if (use_lex) {
                        advance_beam_lexicon(
                            nh, tok, true, ctx->vocab, ctx->hp.is_speech_llm_llama3, &ctx->tok_types,
                            ctx->lex.get(), ctx->lex_oov_penalty, ctx->lex_lk_bonus, ctx->lex_bg_weight);
                    }
                    cands.push_back(Expanded{a, tok, std::move(nh)});
                } else {
                    nh.acoustic_sum += static_cast<double>(lps[tok]);
                    nh.lp_count += 1;
                    nh.toks.push_back(tok);
                    if (use_lm) {
                        advance_beam_lm(nh, tok, false, ctx->vocab, ctx->lm.get(), ctx->lm_alpha, ctx->lm_beta);
                    }
                    if (use_lex) {
                        advance_beam_lexicon(
                            nh, tok, false, ctx->vocab, ctx->hp.is_speech_llm_llama3, &ctx->tok_types,
                            ctx->lex.get(), ctx->lex_oov_penalty, ctx->lex_lk_bonus, ctx->lex_bg_weight);
                    }
                    if (trim_repeat_loop(nh.toks)) {
                        nh.loop_hit = true;
                        nh.finished = true;
                    }
                    cands.push_back(Expanded{a, tok, std::move(nh)});
                }
            }
        }

        std::sort(
            cands.begin(), cands.end(),
            [](const Expanded & x, const Expanded & y) {
                return x.hyp.total_score() > y.hyp.total_score();
            });

        std::vector<Expanded> next_active_exp;
        next_active_exp.reserve(static_cast<size_t>(beam_size));
        for (auto & c : cands) {
            if (c.hyp.finished) {
                completed.push_back(std::move(c.hyp));
                continue;
            }
            if (static_cast<int>(next_active_exp.size()) < beam_size) {
                next_active_exp.push_back(std::move(c));
            }
        }

        if (next_active_exp.empty()) {
            active.clear();
            break;
        }

        if (static_cast<int>(completed.size()) >= beam_size) {
            double best_done = -1e18;
            size_t best_done_len = 0;
            for (const auto & h : completed) {
                if (h.total_score() > best_done) {
                    best_done = h.total_score();
                    best_done_len = h.toks.size();
                }
            }
            const double best_act = next_active_exp[0].hyp.total_score();
            if (best_done >= best_act || step >= static_cast<int>(best_done_len) + 24) {
                active.clear();
                break;
            }
        }

        std::vector<bool> slot_taken(static_cast<size_t>(beam_size), false);
        std::vector<bool> parent_reused(static_cast<size_t>(A), false);
        for (auto & e : next_active_exp) {
            if (!parent_reused[e.parent]) {
                parent_reused[e.parent] = true;
                const int s = active[e.parent].slot;
                e.hyp.slot = s;
                slot_taken[s] = true;
            } else {
                e.hyp.slot = -1;
            }
        }
        std::vector<std::pair<int, int>> slot_copies;
        for (auto & e : next_active_exp) {
            if (e.hyp.slot < 0) {
                int free_s = -1;
                for (int s = 0; s < beam_size; ++s) {
                    if (!slot_taken[s]) {
                        free_s = s;
                        slot_taken[s] = true;
                        break;
                    }
                }
                if (free_s < 0) {
                    free_s = 0;
                }
                const int parent_slot = active[e.parent].slot;
                slot_copies.emplace_back(parent_slot, free_s);
                e.hyp.slot = free_s;
            }
        }
        if (!slot_copies.empty()) {
            std::string cp_err;
            if (!copy_kv_range(ctx, slot_copies, s_prefill, step + 1, cp_err)) {
                set_err(err_buf, err_cap, cp_err);
                return false;
            }
        }

        active.clear();
        for (auto & e : next_active_exp) {
            active.push_back(std::move(e.hyp));
        }
    }

    for (auto & h : active) {
        if (use_lm) {
            advance_beam_lm(h, ctx->hp.eos_id, true, ctx->vocab, ctx->lm.get(), ctx->lm_alpha, ctx->lm_beta);
        }
        if (use_lex) {
            advance_beam_lexicon(
                h, ctx->hp.eos_id, true, ctx->vocab, ctx->hp.is_speech_llm_llama3, &ctx->tok_types,
                ctx->lex.get(), ctx->lex_oov_penalty, ctx->lex_lk_bonus, ctx->lex_bg_weight);
        }
        completed.push_back(std::move(h));
    }

    if (!completed.empty()) {
        std::sort(
            completed.begin(), completed.end(),
            [](const BeamHyp & a, const BeamHyp & b) {
                return a.total_score() > b.total_score();
            });
        if (n_samples >= 0) {
            if (const char * nbest_out = std::getenv("FRONTIER_NBEST_OUT"); nbest_out && nbest_out[0]) {
                std::vector<std::tuple<std::string, double, double, double, int>> nbest;
                std::unordered_set<std::string> seen_txt;
                for (const auto & h : completed) {
                    std::string txt = decode_tokens_utf8(
                        h.toks, ctx->vocab, ctx->hp.is_speech_llm_llama3, &ctx->tok_types);
                    if (seen_txt.insert(txt).second) {
                        nbest.emplace_back(std::move(txt), h.total_score(), h.acoustic_sum, h.lm_sum, h.lp_count);
                        if (static_cast<int>(nbest.size()) >= std::min(beam_size, 16)) {
                            break;
                        }
                    }
                }
                dump_nbest_jsonl(nbest_out, n_samples, nbest);
            }
        }
        generated = completed[0].toks;
        sum_lp = completed[0].acoustic_sum;
        lp_count = completed[0].lp_count;
        loop_hit = completed[0].loop_hit;
    }
    return true;
}

extern "C" int frontier_transcribe_ex(
    frontier_ctx * ctx,
    const float * pcm_16khz,
    int n_samples,
    int task_mode,
    float * out_mean_lp,
    char * out_utf8,
    size_t out_cap,
    char * err_buf,
    size_t err_cap) {
    if (!ctx || !out_utf8 || out_cap == 0) {
        set_err(err_buf, err_cap, "Invalid frontier_transcribe arguments");
        return -1;
    }
    out_utf8[0] = '\0';
    if (out_mean_lp) {
        *out_mean_lp = 0.0f;
    }
    if (!pcm_16khz || n_samples <= 0) {
        return 0;
    }

    const int n_frames = compute_fe_frames(n_samples);
    if (n_frames <= 0) {
        return 0;
    }

    std::lock_guard<std::mutex> lock(ctx->mu);
    struct TaskModeRestorer {
        frontier_ctx * c;
        int saved;
        ~TaskModeRestorer() { c->task_mode = saved; }
    } restorer{ctx, ctx->task_mode};
    if (task_mode >= 0) {
        ctx->task_mode = (task_mode == 1) ? 1 : 0;
    }

    const auto & active_suffix_ids =
        (ctx->hp.is_speech_llm_llama3 && ctx->task_mode == 1 && !ctx->speech_en_suffix_ids.empty())
            ? ctx->speech_en_suffix_ids
            : ctx->stt_suffix_ids;
    const int n_prefix = ctx->hp.is_speech_llm_llama3 ? static_cast<int>(ctx->audio_prefix_ids.size()) : 0;
    const int n_suffix = ctx->hp.is_speech_llm_llama3 ? static_cast<int>(active_suffix_ids.size()) : 0;
    const int n_proj_frames = ctx->hp.is_speech_llm_llama3
        ? std::max(1, (n_frames + 3) / 4)
        : n_frames;
    const int s_prefill = ctx->hp.is_speech_llm_llama3
        ? (n_prefix + n_proj_frames + n_suffix)
        : (n_frames + 3);
    if (ctx->hp.dec_max_seq_len > 0 && s_prefill >= ctx->hp.dec_max_seq_len) {
        set_err(err_buf, err_cap, "Prompt exceeds max context length");
        return -1;
    }

    const char * dump_dir = std::getenv("FRONTIER_DUMP_DIR");
    const bool dump_debug = dump_dir && dump_dir[0];
    const auto t_start = std::chrono::steady_clock::now();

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
    if (ctx->is_gpu) {
        // CUDA maxGridSize[1..2] is 65,535; early Wav2Vec2 CNN feature-extractor ops on >20.5s audio
        // exceed 65,535 frames. Pin only those oversized nodes to CPU while keeping the Transformer
        // encoder, projector, and LLM decoder on GPU.
        const int n_nodes = ggml_graph_n_nodes(gf);
        for (int i = 0; i < n_nodes; ++i) {
            ggml_tensor * node = ggml_graph_node(gf, i);
            if (node->ne[0] > 65535 || node->ne[1] > 65535 || node->ne[2] > 65535 || node->ne[3] > 65535) {
                ggml_backend_sched_set_tensor_backend(ctx->sched, node, ctx->cpu_backend);
            }
        }
    }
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

    std::vector<float> enc_proj_host(static_cast<size_t>(ctx->hp.dec_dim) * n_proj_frames);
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
    const auto t_enc_done = std::chrono::steady_clock::now();

    // 3. Prefill decoder graph (with optional 100% bit-exact speculative prefix verification for Live Mode!)
    const int audio_secs = (n_samples + 15999) / 16000;
    const int max_gen = ctx->hp.is_speech_llm_llama3
        ? (ctx->task_mode == 1
               ? std::min(1536, std::max(160, audio_secs * 48 + 96))
               : std::min(1024, std::max(96, audio_secs * 24 + 64)))
        : std::min(768, n_frames * 2 + 48);
    const int beam_size = std::max(1, ctx->beam_size);
    const bool fast_greedy = (beam_size == 1 && ctx->lm == nullptr && ctx->lex == nullptr && !dump_debug);

    // Check if incoming live audio extends the previous rolling preview PCM prefix
    std::vector<int32_t> draft_ids;
    if (fast_greedy &&
        ctx->enable_spec &&
        ctx->hp.is_speech_llm_llama3 &&
        ctx->task_mode == ctx->live_prev_task_mode &&
        !ctx->live_prev_loop_hit &&
        ctx->live_prev_tokens.size() >= 3 &&
        ctx->live_prev_pcm.size() >= 6400 &&
        n_samples >= static_cast<int>(ctx->live_prev_pcm.size())) {
        const size_t check_len = ctx->live_prev_pcm.size() - 3200;
        bool prefix_match = true;
        // Fast strided probe first, then exact scan
        for (size_t i = 0; i < check_len; i += 257) {
            if (std::fabs(pcm_16khz[i] - ctx->live_prev_pcm[i]) > 2e-4f) {
                prefix_match = false;
                break;
            }
        }
        if (prefix_match) {
            for (size_t i = 0; i < check_len; ++i) {
                if (std::fabs(pcm_16khz[i] - ctx->live_prev_pcm[i]) > 2e-4f) {
                    prefix_match = false;
                    break;
                }
            }
        }
        if (prefix_match) {
            const int k_draft = std::min<int>(static_cast<int>(ctx->live_prev_tokens.size()) - 2, 192);
            if (k_draft > 0) {
                draft_ids.resize(static_cast<size_t>(k_draft));
                for (int i = 0; i < k_draft; ++i) {
                    draft_ids[static_cast<size_t>(i)] = static_cast<int32_t>(ctx->live_prev_tokens[static_cast<size_t>(i)]);
                }
            }
        }
    }

    const int n_draft = static_cast<int>(draft_ids.size());
    const int s_total = s_prefill + n_draft;
    std::string kv_err;
    if (!ensure_kv_cache(ctx, s_total + max_gen + 16, beam_size, kv_err)) {
        set_err(err_buf, err_cap, kv_err);
        return -1;
    }

    const size_t dec_graph_nodes = std::max<size_t>(
        4096,
        static_cast<size_t>(ctx->hp.dec_layers) * (beam_size > 1 ? 256 : 96) + 512);
    const size_t dec_meta_bytes = ggml_tensor_overhead() * dec_graph_nodes + ggml_graph_overhead_custom(dec_graph_nodes, false);
    if (ctx->gbuf.size() < dec_meta_bytes) {
        ctx->gbuf.resize(dec_meta_bytes);
    }
    gctx = ggml_init({dec_meta_bytes, ctx->gbuf.data(), true});
    if (!gctx) {
        set_err(err_buf, err_cap, "Failed to create decoder prefill context");
        return -1;
    }
    gf = ggml_new_graph_custom(gctx, dec_graph_nodes, false);
    DecoderGraphIO dec_io = build_decoder_graph(
        ctx, gctx, gf, true, s_total, 0, s_total, false, n_draft, fast_greedy);

    ggml_backend_sched_reset(ctx->sched);
    if (!ggml_backend_sched_alloc_graph(ctx->sched, gf)) {
        ggml_free(gctx);
        set_err(err_buf, err_cap, "Failed to allocate decoder prefill graph");
        return -1;
    }

    ggml_backend_tensor_set(dec_io.enc_proj_in, enc_proj_host.data(), 0, enc_proj_host.size() * sizeof(float));
    if (ctx->hp.is_speech_llm_llama3) {
        ggml_backend_tensor_set(
            dec_io.prefix_ids, ctx->audio_prefix_ids.data(), 0,
            ctx->audio_prefix_ids.size() * sizeof(int32_t));
        ggml_backend_tensor_set(
            dec_io.suffix_ids, active_suffix_ids.data(), 0,
            active_suffix_ids.size() * sizeof(int32_t));
    } else {
        const int32_t special_ids[2] = {ctx->hp.lid_marker_id, ctx->hp.bos_id};
        ggml_backend_tensor_set(dec_io.special_ids, special_ids, 0, sizeof(special_ids));
    }
    if (n_draft > 0) {
        ggml_backend_tensor_set(dec_io.draft_ids, draft_ids.data(), 0, draft_ids.size() * sizeof(int32_t));
    }
    std::vector<int32_t> pos_vec(static_cast<size_t>(s_total));
    std::vector<int64_t> pos64_vec(static_cast<size_t>(s_total));
    for (int i = 0; i < s_total; ++i) {
        pos_vec[static_cast<size_t>(i)] = i;
        pos64_vec[static_cast<size_t>(i)] = i;
    }
    ggml_backend_tensor_set(dec_io.pos, pos_vec.data(), 0, pos_vec.size() * sizeof(int32_t));
    ggml_backend_tensor_set(dec_io.pos_i64, pos64_vec.data(), 0, pos64_vec.size() * sizeof(int64_t));

    if (dec_io.use_fa) {
        const ggml_fp16_t h_zero = ggml_fp32_to_fp16(0.0f);
        const ggml_fp16_t h_ninf = ggml_fp32_to_fp16(-std::numeric_limits<float>::infinity());
        std::vector<ggml_fp16_t> mask_f16(
            static_cast<size_t>(dec_io.kv_len) * dec_io.mask_rows, h_ninf);
        for (int r = 0; r < s_total; ++r) {
            std::fill_n(mask_f16.data() + static_cast<size_t>(r) * dec_io.kv_len, r + 1, h_zero);
        }
        for (int r = s_total; r < dec_io.mask_rows; ++r) {
            mask_f16[static_cast<size_t>(r) * dec_io.kv_len] = h_zero;
        }
        ggml_backend_tensor_set(dec_io.mask, mask_f16.data(), 0, mask_f16.size() * sizeof(ggml_fp16_t));
    } else {
        std::vector<float> causal_mask(static_cast<size_t>(dec_io.kv_len) * s_total, 0.0f);
        for (int r = 0; r < s_total; ++r) {
            for (int c = r + 1; c < dec_io.kv_len; ++c) {
                causal_mask[static_cast<size_t>(r) * dec_io.kv_len + c] = -std::numeric_limits<float>::infinity();
            }
        }
        ggml_backend_tensor_set(dec_io.mask, causal_mask.data(), 0, causal_mask.size() * sizeof(float));
    }

    if (ggml_backend_sched_graph_compute(ctx->sched, gf) != GGML_STATUS_SUCCESS) {
        ggml_free(gctx);
        set_err(err_buf, err_cap, "Decoder prefill compute graph failed");
        return -1;
    }

    std::vector<int> generated;
    double sum_lp = 0.0;
    int lp_count = 0;
    bool loop_hit = false;
    std::vector<float> logits;
    int init_tok = -1;
    float init_lp = 0.0f;
    int decode_start_pos = s_prefill;
    int remaining_gen = max_gen;
    int spec_matched = 0;

    if (fast_greedy) {
        if (n_draft == 0) {
            int32_t best_id = 0;
            float best_p = 1e-13f;
            ggml_backend_tensor_get(dec_io.argmax_id, &best_id, 0, sizeof(best_id));
            ggml_backend_tensor_get(dec_io.best_prob, &best_p, 0, sizeof(best_p));
            init_tok = static_cast<int>(best_id);
            init_lp = std::log(std::max(best_p, 1e-13f));
        } else {
            const int n_out = n_draft + 1;
            std::vector<int32_t> pred_ids(static_cast<size_t>(n_out), 0);
            ggml_backend_tensor_get(dec_io.argmax_id, pred_ids.data(), 0, pred_ids.size() * sizeof(int32_t));
            const size_t vocab_sz = static_cast<size_t>(ctx->hp.vocab_size);
            auto read_prob_lp = [&](int col, int32_t tok_id) -> float {
                float p = 1e-13f;
                const size_t off = (static_cast<size_t>(col) * vocab_sz + static_cast<size_t>(tok_id)) * sizeof(float);
                ggml_backend_tensor_get(dec_io.probs, &p, off, sizeof(float));
                return std::log(std::max(p, 1e-13f));
            };
            while (spec_matched < n_draft &&
                   pred_ids[static_cast<size_t>(spec_matched)] == draft_ids[static_cast<size_t>(spec_matched)] &&
                   pred_ids[static_cast<size_t>(spec_matched)] != ctx->hp.eos_id) {
                const float lp_i = read_prob_lp(spec_matched, pred_ids[static_cast<size_t>(spec_matched)]);
                sum_lp += static_cast<double>(lp_i);
                lp_count += 1;
                generated.push_back(static_cast<int>(pred_ids[static_cast<size_t>(spec_matched)]));
                ++spec_matched;
                if (trim_repeat_loop(generated)) {
                    loop_hit = true;
                    break;
                }
            }
            if (loop_hit) {
                init_tok = ctx->hp.eos_id;
                remaining_gen = 0;
            } else {
                init_tok = static_cast<int>(pred_ids[static_cast<size_t>(spec_matched)]);
                init_lp = read_prob_lp(spec_matched, pred_ids[static_cast<size_t>(spec_matched)]);
                decode_start_pos = s_prefill + spec_matched;
                remaining_gen = std::max(0, max_gen - spec_matched);
            }
        }
    } else {
        logits.resize(static_cast<size_t>(ctx->hp.vocab_size));
        ggml_backend_tensor_get(dec_io.logits, logits.data(), 0, logits.size() * sizeof(float));
        dump_f32_file(dump_dir, "bos_logits.bin", logits.data(), logits.size());
    }
    ggml_free(gctx);
    const auto t_prefill_done = std::chrono::steady_clock::now();

    if (remaining_gen > 0 && !decode_after_prefill(
            ctx, decode_start_pos, remaining_gen, beam_size, dec_meta_bytes, dec_graph_nodes,
            n_samples, true, logits, generated, sum_lp, lp_count, loop_hit, err_buf, err_cap,
            init_tok, init_lp)) {
        return -1;
    }
    const auto t_dec_done = std::chrono::steady_clock::now();

    const float mean_lp = lp_count > 0 ? static_cast<float>(sum_lp / lp_count) : 0.0f;
    if (out_mean_lp) {
        *out_mean_lp = mean_lp;
    }
    if (const char * dbg = std::getenv("FRONTIER_DEBUG_STATS"); dbg && std::strcmp(dbg, "1") == 0) {
        const auto enc_ms = std::chrono::duration_cast<std::chrono::milliseconds>(t_enc_done - t_start).count();
        const auto pre_ms = std::chrono::duration_cast<std::chrono::milliseconds>(t_prefill_done - t_enc_done).count();
        const auto dec_ms = std::chrono::duration_cast<std::chrono::milliseconds>(t_dec_done - t_prefill_done).count();
        const int dec_steps = std::max(0, static_cast<int>(generated.size()) - spec_matched);
        std::fprintf(
            stderr,
            "[frontier_stats] n_samples=%d tokens=%zu raw_tokens=%d mean_lp=%.4f loop=%d fa=%d spec=%d/%d enc_ms=%lld pre_ms=%lld dec_ms=%lld dec_steps=%d\n",
            n_samples,
            generated.size(),
            lp_count,
            mean_lp,
            loop_hit ? 1 : 0,
            ctx->use_fa ? 1 : 0,
            spec_matched,
            n_draft,
            static_cast<long long>(enc_ms),
            static_cast<long long>(pre_ms),
            static_cast<long long>(dec_ms),
            dec_steps);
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
        ctx->live_prev_tokens.clear();
        ctx->live_prev_pcm.clear();
        out_utf8[0] = '\0';
        return 0;
    }

    // Save short rolling utterance prefix + tokens for next Live Mode preview/final speculative verification
    if (fast_greedy && ctx->enable_spec && n_samples <= 16000 * 12 && !generated.empty()) {
        ctx->live_prev_pcm.assign(pcm_16khz, pcm_16khz + n_samples);
        ctx->live_prev_task_mode = ctx->task_mode;
        ctx->live_prev_tokens = generated;
        ctx->live_prev_loop_hit = loop_hit;
    } else if (n_samples > 16000 * 12) {
        ctx->live_prev_pcm.clear();
        ctx->live_prev_tokens.clear();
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

    std::string text = decode_tokens_utf8(
        generated, ctx->vocab, ctx->hp.is_speech_llm_llama3, &ctx->tok_types);

    const size_t copy_n = std::min(text.size(), out_cap - 1);
    std::memcpy(out_utf8, text.data(), copy_n);
    out_utf8[copy_n] = '\0';
    return 0;
}

extern "C" int frontier_transcribe(
    frontier_ctx * ctx,
    const float * pcm_16khz,
    int n_samples,
    char * out_utf8,
    size_t out_cap,
    char * err_buf,
    size_t err_cap) {
    return frontier_transcribe_ex(
        ctx, pcm_16khz, n_samples, -1, nullptr, out_utf8, out_cap, err_buf, err_cap);
}

extern "C" int frontier_translate(
    frontier_ctx * ctx,
    const char * direction,
    const char * text_utf8,
    char * out_utf8,
    size_t out_cap,
    char * err_buf,
    size_t err_cap) {
    if (!ctx || !direction || !text_utf8 || !out_utf8 || out_cap == 0) {
        set_err(err_buf, err_cap, "Invalid frontier_translate arguments");
        return -1;
    }
    out_utf8[0] = '\0';

    const bool is_yi2en = (std::strcmp(direction, "yi-en") == 0);
    const bool is_en2yi = (std::strcmp(direction, "en-yi") == 0);
    if (!is_yi2en && !is_en2yi) {
        set_err(err_buf, err_cap, "direction must be yi-en or en-yi");
        return -1;
    }

    std::string src(text_utf8);
    const size_t first = src.find_first_not_of(" \t\r\n");
    if (first == std::string::npos) {
        return 0;
    }
    const size_t last = src.find_last_not_of(" \t\r\n");
    src = src.substr(first, last - first + 1);

    std::lock_guard<std::mutex> lock(ctx->mu);
    if (!ctx->hp.is_speech_llm_llama3) {
        set_err(err_buf, err_cap, "Text translation requires a Frontier v4 Speech-LLM GGUF");
        return -1;
    }
    const auto & prefix_ids = is_yi2en ? ctx->text_yi_prefix_ids : ctx->text_en_prefix_ids;
    const auto & tag_ids = is_yi2en ? ctx->text_en_tag_ids : ctx->text_yi_tag_ids;
    if (prefix_ids.empty() || tag_ids.empty() || ctx->bpe_ranks.empty()) {
        set_err(err_buf, err_cap, "GGUF lacks text translation prompt IDs or BPE merges");
        return -1;
    }

    const std::vector<int32_t> src_ids = encode_bpe_tokens(ctx->token_to_id, ctx->bpe_ranks, src);
    std::vector<int32_t> prompt_ids;
    prompt_ids.reserve(prefix_ids.size() + src_ids.size() + tag_ids.size());
    prompt_ids.insert(prompt_ids.end(), prefix_ids.begin(), prefix_ids.end());
    prompt_ids.insert(prompt_ids.end(), src_ids.begin(), src_ids.end());
    prompt_ids.insert(prompt_ids.end(), tag_ids.begin(), tag_ids.end());

    if (ctx->hp.dec_max_seq_len > 0 && prompt_ids.size() >= static_cast<size_t>(ctx->hp.dec_max_seq_len)) {
        set_err(err_buf, err_cap, "Prompt exceeds max context length");
        return -1;
    }
    const int s_prefill = static_cast<int>(prompt_ids.size());
    const int max_gen = std::clamp(static_cast<int>(src_ids.size()) * 2 + 96, 64, 1024);
    std::string kv_err;
    if (!ensure_kv_cache(ctx, s_prefill + max_gen + 16, 1, kv_err)) {
        set_err(err_buf, err_cap, kv_err);
        return -1;
    }

    const size_t dec_graph_nodes = std::max<size_t>(
        4096,
        static_cast<size_t>(ctx->hp.dec_layers) * 96 + 512);
    const size_t dec_meta_bytes =
        ggml_tensor_overhead() * dec_graph_nodes + ggml_graph_overhead_custom(dec_graph_nodes, false);
    if (ctx->gbuf.size() < dec_meta_bytes) {
        ctx->gbuf.resize(dec_meta_bytes);
    }
    ggml_context * gctx = ggml_init({dec_meta_bytes, ctx->gbuf.data(), true});
    if (!gctx) {
        set_err(err_buf, err_cap, "Failed to create translation prefill context");
        return -1;
    }
    ggml_cgraph * gf = ggml_new_graph_custom(gctx, dec_graph_nodes, false);
    DecoderGraphIO dec_io = build_decoder_graph(ctx, gctx, gf, true, s_prefill, 0, s_prefill, true, 0, true);

    ggml_backend_sched_reset(ctx->sched);
    if (!ggml_backend_sched_alloc_graph(ctx->sched, gf)) {
        ggml_free(gctx);
        set_err(err_buf, err_cap, "Failed to allocate translation prefill graph");
        return -1;
    }
    ggml_backend_tensor_set(dec_io.prefix_ids, prompt_ids.data(), 0, prompt_ids.size() * sizeof(int32_t));
    std::vector<int32_t> pos_vec(static_cast<size_t>(s_prefill));
    std::vector<int64_t> pos64_vec(static_cast<size_t>(s_prefill));
    for (int i = 0; i < s_prefill; ++i) {
        pos_vec[static_cast<size_t>(i)] = i;
        pos64_vec[static_cast<size_t>(i)] = i;
    }
    ggml_backend_tensor_set(dec_io.pos, pos_vec.data(), 0, pos_vec.size() * sizeof(int32_t));
    ggml_backend_tensor_set(dec_io.pos_i64, pos64_vec.data(), 0, pos64_vec.size() * sizeof(int64_t));

    if (dec_io.use_fa) {
        const ggml_fp16_t h_zero = ggml_fp32_to_fp16(0.0f);
        const ggml_fp16_t h_ninf = ggml_fp32_to_fp16(-std::numeric_limits<float>::infinity());
        std::vector<ggml_fp16_t> mask_f16(
            static_cast<size_t>(dec_io.kv_len) * dec_io.mask_rows, h_ninf);
        for (int r = 0; r < s_prefill; ++r) {
            std::fill_n(mask_f16.data() + static_cast<size_t>(r) * dec_io.kv_len, r + 1, h_zero);
        }
        for (int r = s_prefill; r < dec_io.mask_rows; ++r) {
            mask_f16[static_cast<size_t>(r) * dec_io.kv_len] = h_zero;
        }
        ggml_backend_tensor_set(dec_io.mask, mask_f16.data(), 0, mask_f16.size() * sizeof(ggml_fp16_t));
    } else {
        std::vector<float> causal_mask(static_cast<size_t>(dec_io.kv_len) * s_prefill, 0.0f);
        for (int r = 0; r < s_prefill; ++r) {
            for (int c = r + 1; c < dec_io.kv_len; ++c) {
                causal_mask[static_cast<size_t>(r) * dec_io.kv_len + c] = -std::numeric_limits<float>::infinity();
            }
        }
        ggml_backend_tensor_set(dec_io.mask, causal_mask.data(), 0, causal_mask.size() * sizeof(float));
    }

    if (ggml_backend_sched_graph_compute(ctx->sched, gf) != GGML_STATUS_SUCCESS) {
        ggml_free(gctx);
        set_err(err_buf, err_cap, "Translation prefill compute graph failed");
        return -1;
    }
    int32_t init_tok = 0;
    float init_p = 1e-13f;
    ggml_backend_tensor_get(dec_io.argmax_id, &init_tok, 0, sizeof(init_tok));
    ggml_backend_tensor_get(dec_io.best_prob, &init_p, 0, sizeof(init_p));
    ggml_free(gctx);

    std::vector<float> logits;
    std::vector<int> generated;
    double sum_lp = 0.0;
    int lp_count = 0;
    bool loop_hit = false;
    if (!decode_after_prefill(
            ctx, s_prefill, max_gen, 1, dec_meta_bytes, dec_graph_nodes,
            -1, false, logits, generated, sum_lp, lp_count, loop_hit, err_buf, err_cap,
            static_cast<int>(init_tok), std::log(std::max(init_p, 1e-13f)))) {
        return -1;
    }

    std::string text = decode_tokens_utf8(
        generated, ctx->vocab, true, &ctx->tok_types);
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

bool parse_quant_preset(
    const char * preset,
    enum ggml_type * enc_type,
    enum ggml_type * dec_type,
    enum ggml_type * emb_type) {
    if (!preset) {
        return false;
    }
    struct PresetSpec {
        const char * name;
        enum ggml_type enc;
        enum ggml_type dec;
        enum ggml_type emb;
    };
    static const PresetSpec kPresets[] = {
        {"q8_0",           GGML_TYPE_Q8_0,   GGML_TYPE_Q8_0,   GGML_TYPE_COUNT},
        {"hybrid_q6_k",    GGML_TYPE_Q6_K,   GGML_TYPE_Q8_0,   GGML_TYPE_COUNT},
        {"q6_k",           GGML_TYPE_Q6_K,   GGML_TYPE_Q6_K,   GGML_TYPE_COUNT},
        {"hybrid_q5_k",    GGML_TYPE_Q5_K,   GGML_TYPE_Q8_0,   GGML_TYPE_COUNT},
        {"q5_k",           GGML_TYPE_Q5_K,   GGML_TYPE_Q5_K,   GGML_TYPE_COUNT},
        {"hybrid_q4_k",    GGML_TYPE_Q4_K,   GGML_TYPE_Q8_0,   GGML_TYPE_COUNT},
        {"hybrid_q4_k_q6", GGML_TYPE_Q4_K,   GGML_TYPE_Q6_K,   GGML_TYPE_COUNT},
        {"hybrid_iq4_xs",  GGML_TYPE_IQ4_XS, GGML_TYPE_Q8_0,   GGML_TYPE_COUNT},
        {"hybrid_iq4_nl",  GGML_TYPE_IQ4_NL, GGML_TYPE_Q8_0,   GGML_TYPE_COUNT},
        {"v3_q6_k",        GGML_TYPE_Q6_K,   GGML_TYPE_Q6_K,   GGML_TYPE_Q6_K},
        {"v3_q5_k_m",      GGML_TYPE_Q5_K,   GGML_TYPE_Q5_K,   GGML_TYPE_Q6_K},
        {"v3_q4_k_m",      GGML_TYPE_Q4_K,   GGML_TYPE_Q4_K,   GGML_TYPE_Q6_K},
        {"v3_iq4_xs",      GGML_TYPE_IQ4_XS, GGML_TYPE_IQ4_XS, GGML_TYPE_Q6_K},
    };
    for (const auto & p : kPresets) {
        if (std::strcmp(preset, p.name) == 0) {
            *enc_type = p.enc;
            *dec_type = p.dec;
            *emb_type = p.emb;
            return true;
        }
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
    enum ggml_type emb_type = GGML_TYPE_COUNT;
    if (!parse_quant_preset(preset, &enc_type, &dec_type, &emb_type)) {
        set_err(
            err_buf,
            err_cap,
            std::string("Unknown preset '") + (preset ? preset : "") +
                "'. Supported: q8_0, hybrid_q6_k, q6_k, hybrid_q5_k, q5_k, hybrid_q4_k, hybrid_q4_k_q6, hybrid_iq4_xs, hybrid_iq4_nl, v3_q6_k, v3_q5_k_m, v3_q4_k_m, v3_iq4_xs");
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
            } else if (emb_type != GGML_TYPE_COUNT &&
                       (name_s == "text_emb.weight" || name_s == "final_proj.weight")) {
                target_type = emb_type;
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
    if (emb_type != GGML_TYPE_COUNT && emb_type != enc_type && emb_type != dec_type) {
        ggml_quantize_init(emb_type);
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

extern "C" int frontier_lex_selftest(
    const char * ylx_path,
    char       * err_buf,
    size_t       err_cap) {
    if (!ylx_path || !ylx_path[0]) {
        set_err(err_buf, err_cap, "Missing 3YLX path");
        return -1;
    }
    std::unique_ptr<WordLexicon> lex;
    std::string err;
    if (!WordLexicon::load(ylx_path, lex, err)) {
        set_err(err_buf, err_cap, err);
        return -1;
    }
    if (lex->entries.size() != 4 || lex->lk_bigrams.size() != 1) {
        set_err(err_buf, err_cap, "Unexpected 3YLX entry/bigram count");
        return -1;
    }

    // Build synthetic Llama-3 GPT-2 BPE vocab where Hebrew UTF-8 is split across tokens:
    // GPT-2 bytes_to_unicode maps:
    //   0xD7 -> U+00D7 (\xC3\x97), 0xA1 -> U+00A1 (\xC2\xA1), ' ' (0x20) -> U+0120 (\xC4\xA0)
    // Helper encodes UTF-8 bytes to GPT-2 BPE form inline for ASCII/0xD7/0xA1..0xAA/0x20:
    auto to_gpt2 = [](const std::string & utf8) -> std::string {
        std::vector<int> bs;
        for (int b = 33; b <= 126; ++b) bs.push_back(b);
        for (int b = 161; b <= 172; ++b) bs.push_back(b);
        for (int b = 174; b <= 255; ++b) bs.push_back(b);
        int b2u[256] = {};
        int extra = 0;
        for (int b = 0; b < 256; ++b) {
            if (std::find(bs.begin(), bs.end(), b) != bs.end()) b2u[b] = b;
            else b2u[b] = 256 + (extra++);
        }
        std::string out;
        for (unsigned char c : utf8) {
            int cp = b2u[c];
            if (cp < 0x80) out.push_back(static_cast<char>(cp));
            else {
                out.push_back(static_cast<char>(0xC0 | (cp >> 6)));
                out.push_back(static_cast<char>(0x80 | (cp & 0x3F)));
            }
        }
        return out;
    };

    // Split "סיום הש\"ס" right inside 'ס' (\xD7 | \xA1) across tokens 1 & 2!
    const std::string tok_split_head = to_gpt2(std::string(" \xD7", 2));
    const std::string tok_split_tail = to_gpt2(std::string("\xA1יום ", 8));
    const std::string tok_hashas = to_gpt2("הש\"ס");
    const std::string tok_yiddish = to_gpt2(" איך ");
    const std::string tok_morph = to_gpt2("געבאשטעלט"); // prefix גע + stem באשטעל + suffix ט -> 0 penalty!
    const std::string tok_oov = to_gpt2(" אבגדדז");       // 6-letter unknown garbage word -> -oov_pen!

    std::vector<std::string> vocab = {
        "<bos>",
        tok_split_head,
        tok_split_tail,
        tok_hashas,
        tok_yiddish,
        tok_morph,
        tok_oov,
        "<eos>",
    };
    std::vector<int32_t> tok_types(vocab.size(), 1);
    tok_types[0] = 3;
    tok_types[7] = 3;

    // 1. LK bigram sequence: " סיום הש\"ס" across split multi-byte BPE boundary
    BeamHyp h_lk;
    for (int t : {1, 2, 3}) {
        advance_beam_lexicon(h_lk, t, false, vocab, true, &tok_types, lex.get(), 0.6f, 0.4f, 0.5f);
    }
    advance_beam_lexicon(h_lk, 7, true, vocab, true, &tok_types, lex.get(), 0.6f, 0.4f, 0.5f);
    const double expected_lk = 0.4 + 0.5 * 3.5; // 2.15
    if (h_lk.lex_streak != 2 || std::abs(h_lk.lex_sum - expected_lk) > 1e-4) {
        char buf[192];
        std::snprintf(buf, sizeof(buf), "LK bigram failed: streak=%d lex_sum=%.4f expected=%.4f",
                      h_lk.lex_streak, h_lk.lex_sum, expected_lk);
        set_err(err_buf, err_cap, buf);
        return -1;
    }

    // 2. Morph-valid Yiddish (געבאשטעלט) resets LK streak cleanly and gets 0 OOV penalty
    BeamHyp h_morph;
    advance_beam_lexicon(h_morph, 5, false, vocab, true, &tok_types, lex.get(), 0.6f, 0.4f, 0.5f);
    advance_beam_lexicon(h_morph, 7, true, vocab, true, &tok_types, lex.get(), 0.6f, 0.4f, 0.5f);
    if (std::abs(h_morph.lex_sum) > 1e-5) {
        char buf[192];
        std::snprintf(buf, sizeof(buf), "Morph word should not be penalized: lex_sum=%.4f", h_morph.lex_sum);
        set_err(err_buf, err_cap, buf);
        return -1;
    }

    // 3. True OOV garbage word (אבגדדז) gets -0.6 penalty
    BeamHyp h_oov;
    advance_beam_lexicon(h_oov, 6, false, vocab, true, &tok_types, lex.get(), 0.6f, 0.4f, 0.5f);
    advance_beam_lexicon(h_oov, 7, true, vocab, true, &tok_types, lex.get(), 0.6f, 0.4f, 0.5f);
    if (std::abs(h_oov.lex_sum + 0.6) > 1e-4) {
        char buf[192];
        std::snprintf(buf, sizeof(buf), "OOV word penalty mismatch: lex_sum=%.4f expected=-0.6", h_oov.lex_sum);
        set_err(err_buf, err_cap, buf);
        return -1;
    }

    return 0;
}

extern "C" int frontier_bpe_selftest(
    const char * const * tokens,
    int n_tokens,
    const char * const * merges,
    int n_merges,
    const char * sample_utf8,
    char * out_utf8,
    size_t out_cap,
    char * err_buf,
    size_t err_cap) {
    if (!tokens || n_tokens <= 0 || !sample_utf8 || !out_utf8 || out_cap == 0) {
        set_err(err_buf, err_cap, "Invalid frontier_bpe_selftest arguments");
        return -1;
    }
    out_utf8[0] = '\0';

    std::vector<std::string> vocab;
    std::unordered_map<std::string, int32_t> tok_to_id;
    vocab.reserve(static_cast<size_t>(n_tokens));
    for (int i = 0; i < n_tokens; ++i) {
        vocab.emplace_back(tokens[i] ? tokens[i] : "");
        tok_to_id.emplace(vocab.back(), static_cast<int32_t>(i));
    }

    std::unordered_map<std::string, int> bpe_ranks;
    if (merges && n_merges > 0) {
        for (int i = 0; i < n_merges; ++i) {
            const char * ms = merges[i];
            if (!ms) continue;
            const char * sp = std::strchr(ms, ' ');
            if (!sp) continue;
            std::string key(ms, static_cast<size_t>(sp - ms));
            key.push_back('\x01');
            key += (sp + 1);
            bpe_ranks.emplace(std::move(key), i);
        }
    }

    const std::vector<int32_t> enc_i32 = encode_bpe_tokens(tok_to_id, bpe_ranks, sample_utf8);
    if (enc_i32.empty() && sample_utf8[0] != '\0') {
        set_err(err_buf, err_cap, "encode_bpe_tokens returned empty ids");
        return -1;
    }
    std::vector<int> enc_i(enc_i32.begin(), enc_i32.end());
    std::string decoded = decode_tokens_utf8(enc_i, vocab, true, nullptr);
    const size_t copy_n = std::min(decoded.size(), out_cap - 1);
    std::memcpy(out_utf8, decoded.data(), copy_n);
    out_utf8[copy_n] = '\0';
    if (decoded != sample_utf8) {
        set_err(err_buf, err_cap, "Decoded BPE text did not match sample input");
        return -1;
    }
    return 0;
}
