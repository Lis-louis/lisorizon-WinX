// 会話の追加分（LoRA）を学習する補助プログラム。1 回の仕事ごとに起動し、終わったら閉じる（メモリが確実に戻る）。
//
// 標準入力：1 行目に仕事の JSON（crates/core/src/training.rs の TrainingJob）。その後は、wait への返事の "go" を 1 行ずつ。
// 標準出力：知らせを 1 行ずつの JSON で書く（progress・wait・metric・sample・saved・done・error）。
// やめるときは、親がこのプログラムを終了させる。途中の控えが残るので、同じ仕事をもう一度渡すと続きから始まる。
// 学習の計算は qvac-fabric（llama.cpp の派生版）を使う。やり方は Mac 版（Trainer.swift）に合わせてある。
#include <algorithm>
#include <cmath>
#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <filesystem>
#include <fstream>
#include <iostream>
#include <iterator>
#include <memory>
#include <stdexcept>
#include <string>
#include <vector>

#include "chat.h"
#include "common.h"
#include "ggml-backend.h"
#include "ggml-opt.h"
#include "llama.h"
#include <nlohmann/json.hpp>

using nlohmann::json;
namespace fs = std::filesystem;

namespace {

void say(const json & event) { std::cout << event.dump(-1, ' ', false, json::error_handler_t::replace) << std::endl; }

/// 1 つ働いたら知らせ、親が PC を休ませて「go」を返すまで待つ。親がいなくなったら終わる
void rest() {
    say({{"event", "wait"}});
    std::string line;
    if (!std::getline(std::cin, line)) std::_Exit(3);
}

struct Failure : std::runtime_error { using std::runtime_error::runtime_error; };

std::string slurp(const fs::path & p) {
    std::ifstream f(p, std::ios::binary);
    return std::string(std::istreambuf_iterator<char>(f), {});
}
/// 書いている途中で止められても、前の中身が残るようにする
void put(const fs::path & p, const std::string & text) {
    fs::path t = p; t += ".tmp";
    { std::ofstream f(t, std::ios::binary); f << text; if (!f.flush()) throw Failure("could not write " + p.filename().string()); }
    fs::rename(t, p);
}

/// 続きから始めても同じ順番になる乱数
struct Steady {
    using result_type = uint64_t;
    uint64_t state;
    explicit Steady(uint64_t seed) : state(seed + 0x9E3779B97F4A7C15ull) {}
    static constexpr uint64_t min() { return 0; }
    static constexpr uint64_t max() { return UINT64_MAX; }
    uint64_t operator()() {
        uint64_t z = (state += 0x9E3779B97F4A7C15ull);
        z = (z ^ (z >> 30)) * 0xBF58476D1CE4E5B9ull;
        z = (z ^ (z >> 27)) * 0x94D049BB133111EBull;
        return z ^ (z >> 31);
    }
};

/// 学ぶ 1 つ分：字句の並びと、答えの始まり
struct Sample { std::vector<llama_token> ids; size_t from; };

struct Model {
    llama_model * model = nullptr;
    const llama_vocab * vocab = nullptr;
    common_chat_templates_ptr templates;
    ~Model() { templates.reset(); if (model) llama_model_free(model); }

    /// 会話のときと同じ形（考える時間なし）にする
    std::vector<llama_token> ask(const json & turns) const {
        common_chat_templates_inputs in;
        for (const auto & t : turns) {
            common_chat_msg m;
            m.role = t.at("role").get<std::string>();
            m.content = t.at("content").get<std::string>();
            in.messages.push_back(std::move(m));
        }
        in.add_generation_prompt = true;
        in.enable_thinking = false;
        return common_tokenize(vocab, common_chat_templates_apply(templates.get(), in).prompt.str(), true, true);
    }
    llama_token end() const {
        llama_token t = llama_vocab_eot(vocab);
        return t == LLAMA_TOKEN_NULL ? llama_vocab_eos(vocab) : t;
    }
    Sample sample(const json & example) const {
        json turns = example.at("messages");
        const std::string answer = turns.back().at("content").get<std::string>();
        turns.erase(turns.end() - 1);
        Sample s{ask(turns), 0};
        s.from = s.ids.size();
        for (llama_token t : common_tokenize(vocab, answer, false, false)) s.ids.push_back(t);
        s.ids.push_back(end());
        return s;
    }
};

using Context = std::unique_ptr<llama_context, decltype(&llama_free)>;

Context makeContext(const Model & m, uint32_t n, bool training) {
    llama_context_params c = llama_context_default_params();
    c.n_ctx = n;
    c.n_batch = c.n_ubatch = training ? n : 256;
    c.n_seq_max = 1;
    c.flash_attn_type = LLAMA_FLASH_ATTN_TYPE_DISABLED;
    c.training = training;
    // GPU によっては、半分の細かさの数のまま学習できない
    if (training) c.type_k = c.type_v = GGML_TYPE_F32;
    c.no_perf = true;
    Context ctx(llama_init_from_model(m.model, c), llama_free);
    if (!ctx) throw Failure("there is not enough memory for training");
    return ctx;
}

std::string answer(const Model & m, llama_context * ctx, const std::string & question) {
    std::vector<llama_token> ids = m.ask(json::array({{{"role", "user"}, {"content", question}}}));
    if (ids.size() + 121 > llama_n_ctx(ctx)) return "";
    llama_memory_clear(llama_get_memory(ctx), true);
    std::vector<llama_token> out;
    for (size_t at = 0; at < ids.size();) {
        const int n = (int) std::min<size_t>(llama_n_batch(ctx), ids.size() - at);
        if (llama_decode(ctx, llama_batch_get_one(ids.data() + at, n)) != 0) throw Failure("the model could not answer");
        at += n;
    }
    const int size = llama_vocab_n_tokens(m.vocab);
    while (out.size() < 120) {
        const float * l = llama_get_logits_ith(ctx, -1);
        llama_token t = (llama_token) (std::max_element(l, l + size) - l);
        if (llama_vocab_is_eog(m.vocab, t)) break;
        out.push_back(t);
        if (llama_decode(ctx, llama_batch_get_one(&t, 1)) != 0) throw Failure("the model could not answer");
    }
    std::string s = common_detokenize(m.vocab, out, false);
    // 長さの上限で切れたとき、文字の途中のかけらを残さない
    size_t cut = s.size();
    while (cut > 0 && s.size() - cut < 3 && ((unsigned char) s[cut - 1] & 0xC0) == 0x80) cut--;
    if (cut > 0 && (unsigned char) s[cut - 1] >= 0xC0) {
        const unsigned char h = (unsigned char) s[cut - 1];
        const size_t need = h >= 0xF0 ? 4 : h >= 0xE0 ? 3 : 2;
        if (s.size() - cut + 1 < need) s.resize(cut - 1);
    }
    const auto a = s.find_first_not_of(" \r\n\t"), b = s.find_last_not_of(" \r\n\t");
    return a == std::string::npos ? "" : s.substr(a, b - a + 1);
}

/// いまの強さ。初めに勢いを付けすぎない（少しずつ強くする）
struct Rate { float base; int64_t step; };
ggml_opt_optimizer_params rateNow(void * p) {
    const auto * r = static_cast<const Rate *>(p);
    ggml_opt_optimizer_params o = ggml_opt_get_default_optimizer_params(nullptr);
    o.adamw.alpha = r->base * std::min(1.0f, (float) (r->step + 1) / 10.0f);
    o.adamw.wd = 0.0f;
    return o;
}

// 1 回ごとの知らせの受け口には、こちらの控えを渡せないので、ここに置く
Rate rate{};
int64_t total = 0;
void afterStep(bool train, ggml_opt_context_t, ggml_opt_dataset_t, ggml_opt_result_t, int64_t, int64_t, int64_t) {
    if (train) {
        rate.step++;
        say({{"event", "progress"}, {"stage", "training"}, {"done", rate.step}, {"total", total}});
    }
    rest();
}

/// 学ぶ分と点検の分を並べた、1 区切りの材料
ggml_opt_dataset_t dataset(const std::vector<const Sample *> & rows, int64_t n, llama_token pad) {
    ggml_opt_dataset_t d = ggml_opt_dataset_init_with_masks(GGML_TYPE_I32, GGML_TYPE_I32, GGML_TYPE_I32, n, n, n, (int64_t) rows.size(), 1);
    auto * data = (int32_t *) ggml_opt_dataset_data(d)->data;
    auto * label = (int32_t *) ggml_opt_dataset_labels(d)->data;
    auto * mask = (int32_t *) ggml_opt_dataset_masks(d)->data;
    for (const Sample * s : rows) {
        const int64_t size = (int64_t) s->ids.size();
        for (int64_t i = 0; i < n; i++) {
            data[i] = i < size ? s->ids[i] : pad;
            label[i] = i + 1 < size ? s->ids[i + 1] : pad;
            // 答えの部分だけを学ばせる
            mask[i] = i + 1 < size && i + 1 >= (int64_t) s->from ? 1 : 0;
        }
        data += n; label += n; mask += n;
    }
    return d;
}

double meanLoss(ggml_opt_result_t r) {
    double l = NAN, u = 0;
    ggml_opt_result_loss(r, &l, &u);
    return l;
}

void run(const json & job) {
    const int64_t steps = job.at("steps");
    const int rank = job.at("rank");
    const size_t limit = job.at("maxTokens");
    const uint64_t seed = job.value("seed", 7);
    const std::vector<std::string> questions = job.value("questions", std::vector<std::string>{});
    const fs::path folder = fs::u8path(job.at("output").get<std::string>()), progress = folder / "progress";
    total = steps;
    say({{"event", "progress"}, {"stage", "loading"}, {"done", 0}, {"total", steps}});

    llama_backend_init();
    Model m;
    llama_model_params mp = llama_model_default_params();
    mp.n_gpu_layers = 999;
    // 学習では重みをそのまま読む（並べ替えた形・ファイルに重ねた形では、逆向きの計算ができない）
    mp.load_mode = LLAMA_LOAD_MODE_NONE;
    mp.use_extra_bufts = false;
    mp.training = true;
    m.model = llama_model_load_from_file(job.at("model").get<std::string>().c_str(), mp);
    if (!m.model) throw Failure("the base model could not be loaded");
    m.vocab = llama_model_get_vocab(m.model);
    m.templates = common_chat_templates_init(m.model, "");
    if (!m.templates) throw Failure("this kind of model cannot be trained");

    auto read = [&](const char * key) {
        std::vector<Sample> out;
        std::ifstream f(fs::u8path(job.at(key).get<std::string>()), std::ios::binary);
        for (std::string line; std::getline(f, line);) {
            if (line.find_first_not_of(" \r\t") == std::string::npos) continue;
            Sample s = m.sample(json::parse(line));
            if (s.ids.size() <= limit && s.ids.size() > s.from) out.push_back(std::move(s));
        }
        return out;
    };
    const std::vector<Sample> data = read("train"), held = read("check");
    if (data.empty()) throw Failure("every example is longer than the limit of " + std::to_string(limit) + " tokens");
    fs::create_directories(progress);

    // 前の答えは控えておく（続きから始めたときも、同じものを使う）
    std::vector<std::string> before;
    const fs::path beforeFile = progress / "before.json", stateFile = progress / "state.json", best = progress / "best.gguf";
    if (fs::exists(beforeFile)) { try { before = json::parse(slurp(beforeFile)).get<std::vector<std::string>>(); } catch (const json::exception &) { before.clear(); } }
    if (before.size() != questions.size()) {
        before.clear();
        Context c = makeContext(m, 1024, false);
        for (const auto & q : questions) { before.push_back(answer(m, c.get(), q)); rest(); }
        put(beforeFile, json(before).dump(-1, ' ', false, json::error_handler_t::replace));
    }

    // 計算の長さは、いちばん長い例に合わせる（短い材料なら、速く、少ないメモリで済む）
    size_t longest = 0;
    for (const auto * v : {&data, &held}) for (const Sample & s : *v) longest = std::max(longest, s.ids.size());
    const uint32_t n = (uint32_t) (longest + 63) / 64 * 64;

    json state = {{"step", 0}, {"best", nullptr}, {"bestStep", 0}, {"first", nullptr}, {"bad", 0}, {"slot", 0}};
    if (fs::exists(stateFile)) { try { state = json::parse(slurp(stateFile)); } catch (const json::exception &) {} }
    auto saved = [&](int slot) { return progress / ("current" + std::to_string(slot)); };
    const bool going = state["step"].get<int64_t>() > 0 && fs::exists(saved(state["slot"]) / "optimizer.gguf");
    if (!going) state = {{"step", 0}, {"best", nullptr}, {"bestStep", 0}, {"first", nullptr}, {"bad", 0}, {"slot", 0}};

    {
        Context ctx = makeContext(m, n, true);
        llama_adapter_lora * adapter = nullptr;
        if (going) {
            adapter = llama_adapter_lora_init(m.model, (saved(state["slot"]) / "model.gguf").string().c_str());
            float one = 1.0f;
            if (!adapter || llama_set_adapters_lora(ctx.get(), &adapter, 1, &one) < 0) throw Failure("the unfinished training could not be read");
        } else {
            llama_lora_training_params lp{};
            lp.target_modules = LLAMA_LORA_TARGET_ATTN_Q | LLAMA_LORA_TARGET_ATTN_K | LLAMA_LORA_TARGET_ATTN_V | LLAMA_LORA_TARGET_ATTN_O;
            lp.rank = rank;
            lp.alpha = (float) rank * 2;
            lp.init_std = 0.02f;
            lp.seed = (uint32_t) seed;
            adapter = llama_lora_training_init(ctx.get(), m.model, &lp);
            if (!adapter) throw Failure("this kind of model cannot be trained");
        }
        rate = {job.at("rate").get<float>(), state["step"].get<int64_t>()};
        const std::string optimizer = (saved(state["slot"]) / "optimizer.gguf").string();
        llama_opt_params op = llama_opt_default_params();
        op.param_filter = llama_opt_param_filter_lora;
        op.get_opt_pars = rateNow;
        op.get_opt_pars_ud = &rate;
        op.checkpoint_path = going ? optimizer.c_str() : nullptr;
        op.load_optimizer_state = going;
        op.assistant_loss_only = true;
        llama_opt_init(ctx.get(), m.model, op);

        ggml_opt_result_t learned = ggml_opt_result_init(), checked = ggml_opt_result_init();
        const llama_token pad = m.end();
        /// 1 区切り学び、学習に使っていない例で点検する
        auto round = [&](const std::vector<const Sample *> & pick) {
            std::vector<const Sample *> rows = pick;
            for (const Sample & s : held) rows.push_back(&s);
            ggml_opt_result_reset(learned);
            ggml_opt_result_reset(checked);
            if (rows.empty()) return;
            ggml_opt_dataset_t d = dataset(rows, n, pad);
            llama_opt_epoch(ctx.get(), d, learned, checked, (int64_t) pick.size(), afterStep, afterStep);
            ggml_opt_dataset_free(d);
        };
        auto keep = [&](const fs::path & to) {
            fs::path t = to; t += ".tmp";
            if (!llama_lora_save_adapter(adapter, t.string().c_str(), m.model)) throw Failure("the result could not be saved");
            fs::rename(t, to);
        };

        if (state["first"].is_null() && !held.empty()) {
            round({});
            state["first"] = state["best"] = meanLoss(checked);
        }
        const int64_t every = std::max<int64_t>(10, std::min<int64_t>(50, steps / 8));
        while (rate.step < steps && state["bad"].get<int>() < 3) {
            std::vector<const Sample *> pick;
            for (int64_t i = rate.step; i < std::min(steps, (rate.step / every + 1) * every); i++) {
                std::vector<size_t> order(data.size());
                for (size_t k = 0; k < order.size(); k++) order[k] = k;
                Steady random(seed + (uint64_t) i / data.size());
                for (size_t k = order.size() - 1; k > 0; k--) std::swap(order[k], order[random() % (k + 1)]);
                pick.push_back(&data[order[(size_t) i % data.size()]]);
            }
            const int64_t want = rate.step + (int64_t) pick.size();
            round(pick);
            const double loss = meanLoss(learned);
            if (rate.step != want) throw Failure("the training calculation stopped partway");
            if (!std::isfinite(loss)) throw Failure("training became unstable; choose a lighter strength");
            json check = nullptr;
            if (!held.empty()) check = meanLoss(checked);
            say({{"event", "metric"}, {"step", rate.step}, {"loss", loss}, {"check", check}});
            // 学習に使っていない例で良くなったときだけ、できたものとして残す。悪くなり続けたら、覚えすぎなので止める
            if (check.is_null() || check.get<double>() < state["best"].get<double>()) {
                state["best"] = check; state["bestStep"] = rate.step; state["bad"] = 0;
                keep(best);
            } else {
                state["bad"] = state["bad"].get<int>() + 1;
            }
            // 控えは 2 つを交互に使う（書いている途中で止められても、1 つは必ず使える）
            const int slot = 1 - state["slot"].get<int>();
            fs::remove_all(saved(slot));
            fs::create_directories(saved(slot));
            if (!llama_lora_save_checkpoint(adapter, saved(slot).string().c_str(), m.model, ctx.get())) throw Failure("the progress could not be saved");
            state["slot"] = slot; state["step"] = rate.step;
            put(stateFile, state.dump());
        }
        ggml_opt_result_free(learned);
        ggml_opt_result_free(checked);
        llama_opt_cleanup(ctx.get());
    }
    if (!fs::exists(best)) throw Failure("training did not improve the answers; add more examples or choose another strength");

    if (!questions.empty()) {
        Context c = makeContext(m, 1024, false);
        llama_adapter_lora * a = llama_adapter_lora_init(m.model, best.string().c_str());
        float one = 1.0f;
        if (!a || llama_set_adapters_lora(c.get(), &a, 1, &one) < 0) throw Failure("the result could not be read back");
        for (size_t i = 0; i < questions.size(); i++) {
            say({{"event", "sample"}, {"question", questions[i]}, {"before", before[i]}, {"after", answer(m, c.get(), questions[i])}});
            rest();
        }
    }
    const fs::path out = folder / "adapter.gguf";
    fs::rename(best, out);
    say({{"event", "metric"}, {"step", state["bestStep"]}, {"loss", state["first"].is_null() ? json(0) : state["first"]}, {"check", state["best"]}});
    std::error_code ignored;
    fs::remove_all(progress, ignored);
    say({{"event", "saved"}, {"path", out.u8string()}, {"seed", seed}});
}

}  // namespace

int main() {
    std::string line;
    if (!std::getline(std::cin, line)) return 2;
    try {
        run(json::parse(line));
        say({{"event", "done"}});
        std::cout.flush();
        std::_Exit(0);
    } catch (const std::exception & e) {
        say({{"event", "error"}, {"message", e.what()}});
        std::cout.flush();
        std::_Exit(1);
    }
}
