#include "whisper-device.hpp"
#include <objc/message.h>
#include <sys/sysctl.h>

bool mon_whisper_metal_device(ggml_backend * backend, MonWhisperDevice & info) {
    if (!ggml_backend_is_metal(backend)) return false;
    auto * device = ggml_backend_get_device(backend);
    const auto metal = static_cast<ggml_metal_device_t>(device->context);
    const auto object = static_cast<id>(ggml_metal_device_get_obj(metal));
    if (!object) return false;
    const auto registry_id = reinterpret_cast<uint64_t (*)(id, SEL)>(objc_msgSend);
    info.registry = registry_id(object, sel_registerName("registryID"));
    size_t size = sizeof(info.os_build);
    if (sysctlbyname("kern.osversion", info.os_build, &size, nullptr, 0) != 0) return false;
    ggml_backend_dev_props props{};
    ggml_backend_dev_get_props(device, &props);
    info.available_bytes = props.memory_free;
    return info.registry != 0;
}
