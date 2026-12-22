// The few functions that the program needs of whisper.cpp. No structure of it crosses over to Rust, so a new
// version cannot move one under us, and no exception does.
#include "ggml-backend.h"
#include "whisper.h"

#include <cstddef>
#include <cstdint>
#include <string>
#include <vector>

namespace {
struct Engine {
    whisper_context * model = nullptr;
    whisper_vad_context * detector = nullptr;
    ~Engine() {
        if (detector) whisper_vad_free(detector);
        if (model) whisper_free(model);
    }
};

void silent(ggml_log_level, const char *, void *) {}

// The most likely of English, Hindi and Sanskrit. Hindi is often taken for Urdu, which is the same when spoken, so
// Urdu counts for Hindi and is never written in its own script. Sanskrit has to be more likely than both.
const char * of_three(whisper_context * model, const float * sound, int count, int threads) {
    // 5.12 s (256 encoder frames) is enough to tell English, Hindi and Sanskrit apart, and avoids encoding a full
    // 30 s window (1500 frames) before transcription runs.
    constexpr int LANG_CTX = 256;
    constexpr int LANG_SAMPLES = LANG_CTX * 320; // 256 * 20 ms at 16 kHz = 5.12 s
    const int used = count < LANG_SAMPLES ? count : LANG_SAMPLES;
    if (whisper_pcm_to_mel(model, sound, used, threads) != 0) return nullptr;
    // Set state->exp_n_audio_ctx = LANG_CTX without modifying vendored whisper.cpp or encoding yet:
    // n_samples == 0 keeps the mel buffer above, language = "en" skips auto-detect, and encoder_begin_callback
    // returns false immediately after exp_n_audio_ctx is assigned (returning 0).
    auto set_ctx = whisper_full_default_params(WHISPER_SAMPLING_GREEDY);
    set_ctx.n_threads = threads;
    set_ctx.no_context = true;
    set_ctx.no_timestamps = true;
    set_ctx.print_progress = set_ctx.print_realtime = set_ctx.print_timestamps = set_ctx.print_special = false;
    set_ctx.language = "en";
    set_ctx.audio_ctx = LANG_CTX;
    set_ctx.encoder_begin_callback = [](whisper_context *, whisper_state *, void *) { return false; };
    if (whisper_full(model, set_ctx, nullptr, 0) != 0) return nullptr;

    std::vector<float> likely(whisper_lang_max_id() + 1);
    if (whisper_lang_auto_detect(model, 0, threads, likely.data()) < 0) return nullptr;
    const float english = likely[whisper_lang_id("en")];
    const float hindi = likely[whisper_lang_id("hi")] + likely[whisper_lang_id("ur")];
    const float sanskrit = likely[whisper_lang_id("sa")];
    if (sanskrit > hindi && sanskrit > english) return "sa";
    return hindi > english ? "hi" : "en";
}
} // namespace

extern "C" {

typedef bool (*karya_stop)(void * user);
typedef void (*karya_text)(void * user, const char * text, size_t length);

void karya_engine_free(void * engine) { delete static_cast<Engine *>(engine); }

// Null when one of the files cannot be used.
void * karya_engine_load(const char * model, const char * detector, bool gpu) {
    try {
        whisper_log_set(silent, nullptr);
        auto * engine = new Engine;
        auto how = whisper_context_default_params();
        how.use_gpu = gpu;
        how.flash_attn = true;
        engine->model = whisper_init_from_file_with_params(model, how);
        auto vad = whisper_vad_default_context_params();
        vad.n_threads = 1;
        vad.use_gpu = false;
        if (engine->model) engine->detector = whisper_vad_init_from_file_with_params(detector, vad);
        if (engine->detector) return engine;
        delete engine;
    } catch (...) {
    }
    return nullptr;
}

// A new dictation: the detector forgets what it heard before.
void karya_engine_begin(void * engine) {
    try {
        whisper_vad_reset_state(static_cast<Engine *>(engine)->detector);
    } catch (...) {
    }
}

// How likely there is speech in these samples; below 0 when it failed.
float karya_engine_speech(void * engine, const float * sound, int count) {
    try {
        auto * detector = static_cast<Engine *>(engine)->detector;
        if (!whisper_vad_detect_speech_no_reset(detector, sound, count)) return -1;
        const int steps = whisper_vad_n_probs(detector);
        const float * likely = whisper_vad_probs(detector);
        float most = -1;
        for (int i = 0; i < steps; i++) most = likely[i] > most ? likely[i] : most;
        return most;
    } catch (...) {
        return -1;
    }
}

// The most likely of English, Hindi and Sanskrit in these samples, found without any prompt: 0 English, 1 Hindi,
// 2 Sanskrit, -1 failed.
int karya_engine_language(void * engine, const float * sound, int count, int threads) {
    try {
        const char * language = of_three(static_cast<Engine *>(engine)->model, sound, count, threads);
        return language ? (language[0] == 'h' ? 1 : language[0] == 's' ? 2 : 0) : -1;
    } catch (...) {
        return -1;
    }
}

// language: "en", "hi" or "sa", which the program found before without the words, or "auto" for any. steps: how much of the sound's 30 s the engine looks at,
// in 20 ms, or 0 for all of it. once: no second try when it is not sure. 0: done, 1: stopped, 2: failed, 3: there is
// more in it than the engine writes at once.
int karya_engine_text(void * engine, const float * sound, int count, const char * language, const char * words, int threads, int steps, bool once, karya_stop stop, karya_text text, void * user) {
    struct Call {
        karya_stop stop;
        void * user;
    } call = { stop, user };
    try {
        auto * model = static_cast<Engine *>(engine)->model;
        if (stop(user)) return 1;
        if (!language) return 2;
        auto how = whisper_full_default_params(WHISPER_SAMPLING_GREEDY);
        how.n_threads = threads;
        how.translate = false;
        how.no_context = true;
        how.no_timestamps = true;
        how.single_segment = true;
        how.print_progress = how.print_realtime = how.print_timestamps = how.print_special = false;
        how.suppress_nst = true;
        how.language = language;
        how.initial_prompt = words;
        how.audio_ctx = steps;
        if (once) how.temperature_inc = 0;
        how.abort_callback = [](void * c) { return static_cast<Call *>(c)->stop(static_cast<Call *>(c)->user); };
        how.abort_callback_user_data = &call;
        how.encoder_begin_callback = [](whisper_context *, whisper_state *, void * c) { return !static_cast<Call *>(c)->stop(static_cast<Call *>(c)->user); };
        how.encoder_begin_callback_user_data = &call;
        const int failed = whisper_full(model, how, sound, count);
        if (stop(user)) return 1;
        if (failed) return 2;
        std::string all;
        int tokens = 0;
        for (int i = 0; i < whisper_full_n_segments(model); i++) {
            all += whisper_full_get_segment_text(model, i);
            tokens += whisper_full_n_tokens(model, i);
        }
        // It ends at half of its text's length, less a few. Then words are missing, or it repeated itself.
        if (once && tokens >= whisper_n_text_ctx(model) / 2 - 12) return 3;
        text(user, all.data(), all.size());
        return 0;
    } catch (...) {
        return 2;
    }
}

} // extern "C"
