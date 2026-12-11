#include "whisper-device.hpp"

bool mon_whisper_device(whisper_context * context, MonWhisperDevice & info) {
    if (!context || !context->state || context->state->backends.empty()) return false;
    // whisper_backend_init puts its successfully initialized GPU first.
    auto * backend = context->state->backends.front();
    // The Vulkan backend can be a DLL of its own, so ask its registry.
    if (auto * device = ggml_backend_get_device(backend)) {
        using Accessor = bool (*)(ggml_backend *, MonWhisperDevice &);
        const auto vulkan = reinterpret_cast<Accessor>(ggml_backend_reg_get_proc_address(
            ggml_backend_dev_backend_reg(device), "mon_whisper_vulkan_device"));
        if (vulkan && vulkan(backend, info)) return true;
    }
#if defined(GGML_USE_METAL)
    if (mon_whisper_metal_device(backend, info)) return true;
#endif
    (void) info;
    return false;
}
