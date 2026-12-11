#include "whisper-device.hpp"

bool mon_whisper_vulkan_device(ggml_backend * backend, MonWhisperDevice & info) {
    if (!ggml_backend_is_vk(backend)) return false;
    auto * context = static_cast<ggml_backend_vk_context *>(backend->context);
    const auto physical = context->device->physical_device;
    vk::PhysicalDeviceIDProperties id;
    vk::PhysicalDeviceDriverProperties driver;
    vk::PhysicalDeviceProperties2 properties;
    properties.pNext = &id;
    id.pNext = &driver;
    physical.getProperties2(&properties);
    info.vendor = properties.properties.vendorID;
    info.device = properties.properties.deviceID;
    info.driver = static_cast<uint32_t>(driver.driverID);
    info.driver_version = properties.properties.driverVersion;
    std::copy_n(id.deviceUUID.begin(), sizeof(info.uuid), info.uuid);
    std::copy_n(id.driverUUID.begin(), sizeof(info.driver_uuid), info.driver_uuid);

    const auto extensions = physical.enumerateDeviceExtensionProperties();
    if (std::any_of(extensions.begin(), extensions.end(), [](const auto & extension) {
        return strcmp(extension.extensionName, VK_EXT_MEMORY_BUDGET_EXTENSION_NAME) == 0;
    })) {
        vk::PhysicalDeviceMemoryBudgetPropertiesEXT budget;
        vk::PhysicalDeviceMemoryProperties2 memory;
        memory.pNext = &budget;
        physical.getMemoryProperties2(&memory);
        for (uint32_t i = 0; i < memory.memoryProperties.memoryHeapCount; ++i) {
            if ((memory.memoryProperties.memoryHeaps[i].flags & vk::MemoryHeapFlagBits::eDeviceLocal)
                && budget.heapBudget[i] > budget.heapUsage[i]) {
                info.available_bytes += budget.heapBudget[i] - budget.heapUsage[i];
            }
        }
    }
    return true;
}

// What the registry of the Vulkan backend offers; see tools/mon_inference_runtime.py.
void * mon_vulkan_proc_address(ggml_backend_reg_t, const char * name) {
    return strcmp(name, "mon_whisper_vulkan_device") == 0
        ? reinterpret_cast<void *>(&mon_whisper_vulkan_device) : nullptr;
}
