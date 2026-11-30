#pragma once

#include <cstdint>

struct whisper_context;
struct ggml_backend;

struct MonWhisperDevice {
    uint32_t vendor = 0, device = 0, driver = 0, driver_version = 0;
    uint8_t uuid[16]{}, driver_uuid[16]{};
    uint64_t registry = 0;
    char os_build[64]{};
    uint64_t available_bytes = 0;
};

bool mon_whisper_device(whisper_context * context, MonWhisperDevice & info);
bool mon_whisper_vulkan_device(ggml_backend * backend, MonWhisperDevice & info);
bool mon_whisper_metal_device(ggml_backend * backend, MonWhisperDevice & info);
