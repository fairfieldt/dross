/* CPU-only static dispatch/link fixture. This is not a bootable application. */
#include <stdint.h>
#include <vulkan/vulkan_core.h>

VKAPI_ATTR PFN_vkVoidFunction VKAPI_CALL
hk_GetInstanceProcAddr(VkInstance instance, const char *name);
VKAPI_ATTR VkResult VKAPI_CALL
hk_CreateInstance(const VkInstanceCreateInfo *info,
                  const VkAllocationCallbacks *allocator, VkInstance *instance);
VKAPI_ATTR VkResult VKAPI_CALL
hk_EnumerateInstanceLayerProperties(uint32_t *count, VkLayerProperties *properties);
VKAPI_ATTR VkResult VKAPI_CALL
hk_EnumerateInstanceVersion(uint32_t *version);
VKAPI_ATTR PFN_vkVoidFunction VKAPI_CALL
vk_common_GetDeviceProcAddr(VkDevice device, const char *name);

int dross_asahi_link_carrier(void);

int
dross_asahi_link_carrier(void)
{
    uint32_t version = 0;
    if (hk_EnumerateInstanceVersion(&version) != VK_SUCCESS ||
        version < VK_API_VERSION_1_1)
        return 1;

    PFN_vkVoidFunction create = hk_GetInstanceProcAddr(VK_NULL_HANDLE, "vkCreateInstance");
    PFN_vkVoidFunction layers = hk_GetInstanceProcAddr(
        VK_NULL_HANDLE, "vkEnumerateInstanceLayerProperties");
    if (create != (PFN_vkVoidFunction)hk_CreateInstance ||
        layers != (PFN_vkVoidFunction)hk_EnumerateInstanceLayerProperties)
        return 2;

    uint32_t count = 1;
    VkLayerProperties property;
    if (hk_EnumerateInstanceLayerProperties(&count, &property) != VK_SUCCESS || count)
        return 3;
    count = 1;
    if (hk_EnumerateInstanceLayerProperties(&count, NULL) != VK_SUCCESS || count)
        return 4;

    /* Preserve the reference to the actual common device dispatcher in the ELF. */
    PFN_vkGetDeviceProcAddr volatile device_dispatch = vk_common_GetDeviceProcAddr;
    return device_dispatch ? 0 : 5;
}
