/* SPDX-License-Identifier: MIT
 * CPU-only link fixture. No native startup/owner contract; never boot this. */
#include <stdint.h>
#include <vulkan/vulkan_core.h>
VKAPI_ATTR PFN_vkVoidFunction VKAPI_CALL
tu_GetInstanceProcAddr(VkInstance instance, const char *name);
VKAPI_ATTR VkResult VKAPI_CALL
tu_CreateInstance(const VkInstanceCreateInfo *,const VkAllocationCallbacks *,VkInstance *);
VKAPI_ATTR VkResult VKAPI_CALL
tu_EnumerateInstanceVersion(uint32_t *);
VKAPI_ATTR VkResult VKAPI_CALL
tu_EnumerateInstanceLayerProperties(uint32_t *,VkLayerProperties *);
extern "C" int dross_turnip_link_carrier(void);
int dross_turnip_link_carrier(void) {
 uint32_t version=0,count=1;
 if(tu_EnumerateInstanceVersion(&version)!=VK_SUCCESS||version<VK_API_VERSION_1_1)return 1;
 if(tu_GetInstanceProcAddr(VK_NULL_HANDLE,"vkCreateInstance")!=(PFN_vkVoidFunction)tu_CreateInstance)return 2;
 if(tu_GetInstanceProcAddr(VK_NULL_HANDLE,"vkEnumerateInstanceLayerProperties")!=(PFN_vkVoidFunction)tu_EnumerateInstanceLayerProperties)return 3;
 if(tu_EnumerateInstanceLayerProperties(&count,NULL)!=VK_SUCCESS||count)return 4;
 return 0;
}
