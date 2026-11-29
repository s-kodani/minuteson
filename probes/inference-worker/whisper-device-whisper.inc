#include "whisper-device.hpp"

bool mon_whisper_device(whisper_context * context, MonWhisperDevice & info) {
    if (!context || !context->state || context->state->backends.empty()) return false;
    // whisper_backend_init puts its successfully initialized GPU first.
    auto * backend = context->state->backends.front();
#if defined(GGML_USE_VULKAN)
    if (mon_whisper_vulkan_device(backend, info)) return true;
#endif
#if defined(GGML_USE_METAL)
    if (mon_whisper_metal_device(backend, info)) return true;
#endif
    (void) backend;
    (void) info;
    return false;
}
