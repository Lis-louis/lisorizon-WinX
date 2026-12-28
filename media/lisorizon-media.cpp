// 画像と動画を作る補助プログラム。1 回の仕事ごとに起動し、終わったら閉じる（メモリが確実に戻る）。
//
// 標準入力：1 行目に仕事の JSON。その後は、wait への返事の "go"（次のステップへ）を 1 行ずつ。
// 標準出力：知らせを 1 行ずつの JSON で書く（progress・wait・saved・done・error）。
// 1 ステップごとに wait を出して go を待つ。親が Mac / PC を休ませるため。
// やめるときは、親がこのプログラムを終了させる。親がいなくなった（標準入力が閉じた）ときは、すぐに終わる。
#include <condition_variable>
#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <filesystem>
#include <fstream>
#include <iostream>
#include <mutex>
#include <string>
#include <thread>
#include <vector>

#include "json.hpp"
#include "stable-diffusion.h"
#define STB_IMAGE_IMPLEMENTATION
#define STB_IMAGE_STATIC
#include "stb_image.h"
#define STB_IMAGE_WRITE_IMPLEMENTATION
#define STB_IMAGE_WRITE_STATIC
#include "stb_image_write.h"

using nlohmann::json;

namespace {

std::mutex outLock;
void say(const json& event) {
    std::lock_guard<std::mutex> hold(outLock);
    std::cout << event.dump(-1, ' ', false, json::error_handler_t::replace) << std::endl;
}

struct Control {
    std::mutex lock;
    std::condition_variable changed;
    int permits = 0;
};
Control control;

void readCommands() {
    std::string line;
    while (std::getline(std::cin, line)) {
        std::lock_guard<std::mutex> hold(control.lock);
        if (line == "go") control.permits++;
        control.changed.notify_all();
    }
    std::_Exit(3);
}

void onProgress(const sd_generation_progress_t* p, void*) {
    const std::string stage = p->stage ? p->stage : "";
    say({{"event", "progress"}, {"stage", stage}, {"done", p->completed}, {"total", p->total}});
    if (stage != "sampling") return;
    std::unique_lock<std::mutex> hold(control.lock);
    control.permits = 0;
    say({{"event", "wait"}});
    control.changed.wait(hold, [] { return control.permits > 0; });
}

void onLog(enum sd_log_level_t level, const char* text, void*) {
    if (level >= SD_LOG_INFO) std::fputs(text, stderr);
}

struct Failure {
    std::string message;
};

void check(sd_status_t status, const std::string& what) {
    if (status == SD_STATUS_OK) return;
    const char* detail = sd_get_last_error();
    throw Failure{what + ": " + (detail ? detail : "")};
}

std::filesystem::path utf8(const std::string& s) { return std::filesystem::u8path(s); }

// PNG に「AI で作った」印（XMP の DigitalSourceType）を入れる
void put32(std::string& s, uint32_t v) {
    for (int i = 24; i >= 0; i -= 8) s.push_back(static_cast<char>(v >> i & 0xff));
}
std::string mark() {
    std::string body = "iTXtXML:com.adobe.xmp";
    body.append(5, '\0');
    body +=
        "<x:xmpmeta xmlns:x=\"adobe:ns:meta/\"><rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\">"
        "<rdf:Description rdf:about=\"\" xmlns:Iptc4xmpExt=\"http://iptc.org/std/Iptc4xmpExt/2008-02-29/\" "
        "Iptc4xmpExt:DigitalSourceType=\"http://cv.iptc.org/newscodes/digitalsourcetype/trainedAlgorithmicMedia\"/>"
        "</rdf:RDF></x:xmpmeta>";
    uint32_t crc = 0xffffffffu;
    for (unsigned char c : body) {
        crc ^= c;
        for (int k = 0; k < 8; k++) crc = crc & 1 ? 0xedb88320u ^ crc >> 1 : crc >> 1;
    }
    std::string chunk;
    put32(chunk, static_cast<uint32_t>(body.size() - 4));
    chunk += body;
    put32(chunk, crc ^ 0xffffffffu);
    return chunk;
}

void savePNG(const std::filesystem::path& path, const sd_tensor_t* image) {
    if (sd_tensor_rank(image) != 3 || sd_tensor_type(image) != SD_TENSOR_U8) throw Failure{"unexpected image format"};
    const int c = static_cast<int>(sd_tensor_dim(image, 0)), w = static_cast<int>(sd_tensor_dim(image, 1)), h = static_cast<int>(sd_tensor_dim(image, 2));
    int size             = 0;
    unsigned char* bytes = stbi_write_png_to_mem(static_cast<const unsigned char*>(sd_tensor_data(image)), w * c, w, h, c, &size, nullptr);
    if (!bytes) throw Failure{"could not encode the image"};
    std::string png(reinterpret_cast<char*>(bytes), size);
    STBIW_FREE(bytes);
    png.insert(33, mark());  // 印は IHDR（署名 8 + 25 バイト）のすぐ後ろ
    std::ofstream out(path, std::ios::binary);
    out.write(png.data(), static_cast<std::streamsize>(png.size()));
    out.close();
    if (!out) throw Failure{"could not save the image"};
}

sd_tensor_t* loadImage(const std::filesystem::path& path) {
    std::ifstream in(path, std::ios::binary);
    std::string data((std::istreambuf_iterator<char>(in)), std::istreambuf_iterator<char>());
    int w = 0, h = 0, c = 0;
    const auto* raw = reinterpret_cast<const unsigned char*>(data.data());
    if (!stbi_info_from_memory(raw, static_cast<int>(data.size()), &w, &h, &c) || w <= 0 || h <= 0 || int64_t(w) * h > 64'000'000) {
        throw Failure{"could not read the source image"};
    }
    unsigned char* pixels = stbi_load_from_memory(raw, static_cast<int>(data.size()), &w, &h, &c, 3);
    if (!pixels) throw Failure{"could not read the source image"};
    const int64_t shape[] = {3, w, h};
    sd_tensor_t* t        = sd_tensor_create(SD_TENSOR_U8, 3, shape, pixels, size_t(w) * h * 3);
    stbi_image_free(pixels);
    if (!t) throw Failure{"could not read the source image"};
    return t;
}

// 動画は、コマを順に並べた RGB のまま書き出す。MP4 にするのは親（OS の部品を使う）
void saveFrames(const std::filesystem::path& path, const sd_tensor_t* t, int fps, int64_t seed) {
    if (!t || sd_tensor_rank(t) != 4 || sd_tensor_type(t) != SD_TENSOR_U8 || sd_tensor_dim(t, 0) != 3) throw Failure{"unexpected video format"};
    const int64_t w = sd_tensor_dim(t, 1), h = sd_tensor_dim(t, 2), n = sd_tensor_dim(t, 3);
    std::ofstream out(path, std::ios::binary);
    out.write(static_cast<const char*>(sd_tensor_data(t)), static_cast<std::streamsize>(w * h * n * 3));
    out.close();
    if (!out) throw Failure{"could not save the video"};
    say({{"event", "saved"}, {"path", path.u8string()}, {"seed", seed}, {"width", w}, {"height", h}, {"frames", n}, {"fps", fps}});
}

void makeVideo(sd_ctx_t* ctx, const json& job) {
    const int64_t seed  = job.at("seed").get<int64_t>();
    const int fps       = job.at("fps").get<int>();
    sd_vid_gen_opt_t* o = sd_vid_gen_opt_create();
    check(sd_opt_set_string(o, "prompt", job.at("prompt").get<std::string>().c_str()), "prompt");
    check(sd_opt_set_string(o, "negative_prompt", job.value("negative", std::string()).c_str()), "negative_prompt");
    check(sd_opt_set_int(o, "width", job.at("width").get<int>()), "width");
    check(sd_opt_set_int(o, "height", job.at("height").get<int>()), "height");
    check(sd_opt_set_int(o, "video_frames", job.at("frames").get<int>()), "frames");
    check(sd_opt_set_int(o, "fps", fps), "fps");
    check(sd_opt_set_int(o, "seed", seed), "seed");
    check(sd_opt_set_int(o, "sample.steps", job.at("steps").get<int>()), "steps");
    check(sd_opt_set_string(o, "sample.method", job.value("method", std::string("euler")).c_str()), "method");
    // 少ない回数で作るように学んだモデルは、決まった刻みを使う
    if (const auto sigmas = job.value("sigmas", std::vector<float>()); !sigmas.empty()) check(sd_opt_set_floats(o, "sample.sigmas", sigmas.data(), sigmas.size()), "sigmas");
    // 元の画像から始める動画
    if (job.contains("source")) {
        sd_tensor_t* t = loadImage(utf8(job["source"].get<std::string>()));
        check(sd_opt_set_tensor(o, "init_image", t), "source");
        sd_tensor_free(t);
    }
    if (job.contains("flow_shift")) check(sd_opt_set_float(o, "sample.flow_shift", job["flow_shift"].get<double>()), "flow_shift");
    check(sd_opt_set_float(o, "sample.guidance.txt_cfg", job.at("cfg").get<double>()), "cfg");
    // 仕上げを小さく分ける。分けないと、832x480・33 コマで 24 GB 使った
    if (const int tile = job.value("tile", 256); tile > 0) {
        check(sd_opt_set_bool(o, "vae_tiling.enabled", true), "tiling");
        check(sd_opt_set_int(o, "vae_tiling.tile_size_w", tile), "tiling");
        check(sd_opt_set_int(o, "vae_tiling.tile_size_h", tile), "tiling");
        check(sd_opt_set_bool(o, "vae_tiling.temporal_tiling", job.value("temporal", true)), "tiling");
    }
    sd_result_t* result = nullptr;
    check(sd_generate_video(ctx, o, &result), "could not make the video");
    const sd_video_t* video = sd_result_get_video(result);
    if (!video) throw Failure{"no video was made"};
    saveFrames(utf8(job.at("folder").get<std::string>()) / utf8(job.at("name").get<std::string>() + ".rgb"), video->data, fps, seed);
}

void run(const json& job) {
    sd_ctx_opt_t* model = sd_ctx_opt_create();
    for (const auto& [key, path] : job.at("model").items()) check(sd_opt_set_string(model, key.c_str(), path.get<std::string>().c_str()), key);
    check(sd_opt_set_bool(model, "diffusion_flash_attn", job.value("flash", true)), "diffusion_flash_attn");
    // 使い終わった部品（文を読む部品など）をすぐ降ろし、最大のメモリを小さくする
    check(sd_opt_set_bool(model, "run_once", true), "run_once");
    sd_ctx_t* ctx = nullptr;
    check(sd_ctx_create(model, &ctx), "could not prepare the model");
    sd_opt_free(model);
    check(sd_ctx_set_progress_callback(ctx, onProgress, nullptr, nullptr), "progress");

    if (job.contains("frames")) return makeVideo(ctx, job);

    const int count    = job.value("count", 1);
    const int64_t seed = job.at("seed").get<int64_t>();
    const auto folder  = utf8(job.at("folder").get<std::string>());
    const auto name    = job.at("name").get<std::string>();
    for (int i = 0; i < count; i++) {
        sd_img_gen_opt_t* o = sd_img_gen_opt_create();
        check(sd_opt_set_string(o, "prompt", job.at("prompt").get<std::string>().c_str()), "prompt");
        check(sd_opt_set_int(o, "width", job.at("width").get<int>()), "width");
        check(sd_opt_set_int(o, "height", job.at("height").get<int>()), "height");
        check(sd_opt_set_int(o, "seed", seed + i), "seed");
        check(sd_opt_set_int(o, "sample.steps", job.value("steps", 4)), "steps");
        check(sd_opt_set_float(o, "sample.guidance.txt_cfg", job.value("cfg", 1.0)), "cfg");
        // 学習した絵柄（LoRA）。強さは 1 が学習したまま
        if (const auto styles = job.value("styles", json::array()); !styles.empty()) {
            std::vector<std::string> paths;
            for (const auto& x : styles) paths.push_back(x.at("path").get<std::string>());
            std::vector<sd_lora_t> loras;
            for (size_t k = 0; k < paths.size(); k++) loras.push_back({false, styles[k].value("scale", 1.0f), paths[k].c_str()});
            check(sd_opt_set_loras(o, "loras", loras.data(), loras.size()), "styles");
        }
        if (job.contains("source")) {
            sd_tensor_t* t = loadImage(utf8(job["source"].get<std::string>()));
            check(sd_opt_set_tensors(o, "ref_images", &t, 1), "source");
            sd_tensor_free(t);
        }
        sd_result_t* result = nullptr;
        check(sd_generate_image(ctx, o, &result), "could not make the image");
        const sd_tensor_t* image = sd_result_get_image(result, 0);
        if (!image) throw Failure{"no image was made"};
        const auto path = folder / utf8(name + (count > 1 ? "-" + std::to_string(i + 1) : "") + ".png");
        savePNG(path, image);
        say({{"event", "saved"}, {"path", path.u8string()}, {"seed", seed + i}});
        sd_result_free(result);
        sd_opt_free(o);
    }
}

}  // namespace

int main() {
    std::string line;
    if (!std::getline(std::cin, line)) return 2;
    sd_set_log_callback(onLog, nullptr, false);
    int code = 0;
    try {
        const json job = json::parse(line);
        std::thread(readCommands).detach();
        run(job);
        say({{"event", "done"}});
    } catch (const Failure& f) {
        say({{"event", "error"}, {"message", f.message}});
        code = 1;
    } catch (const std::exception& e) {
        say({{"event", "error"}, {"message", e.what()}});
        code = 1;
    }
    // すべてを fflush(nullptr) で書き出すと、標準入力を待っているスレッドと取り合って固まる
    std::fflush(stdout);
    std::fflush(stderr);
    // 片付けは OS に任せる（後始末で止まることを防ぐ）
    std::_Exit(code);
}
