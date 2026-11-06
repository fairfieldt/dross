/* What the platform layer needs from the engine's own globals. The vendored files are unchanged. */
#include "quakedef.h"

void *oscar_quake_queue (void)
{
	return vulkan_globals.queue;
}

unsigned int oscar_quake_queue_family (void)
{
	return vulkan_globals.gfx_queue_family_index;
}

/* The engine takes this to use the queue, on any thread. */
void oscar_quake_lock_queue (void)
{
	SDL_LockMutex (vulkan_globals.queue_mutex);
}

void oscar_quake_unlock_queue (void)
{
	SDL_UnlockMutex (vulkan_globals.queue_mutex);
}

/*
 * The engine doesn't find ray queries, so it builds no acceleration structures and never traces. RADV's traversal assumes
 * buffers are in the high half of the address space and rebuilds a node's address by setting the top 16 bits, but gpud gives
 * clients only the low half. The first ray to reach an instance node loads from an address in the hole, and on the Deck its
 * waves stop for good with a memory violation: results/deck-20261105-power/quake-i. Without ray queries it played on for
 * minutes: quake-f. The cost is the engine's ray-traced shadows on dynamic lights. Remove this once gpud has a high range.
 */
#undef vkEnumerateDeviceExtensionProperties
extern VkResult VKAPI_CALL vkEnumerateDeviceExtensionProperties (VkPhysicalDevice, const char *, uint32_t *, VkExtensionProperties *);

VkResult oscar_quake_device_extensions (VkPhysicalDevice device, const char *layer, uint32_t *count, VkExtensionProperties *properties)
{
	VkResult result = vkEnumerateDeviceExtensionProperties (device, layer, count, properties);

	if (properties)
	{
		uint32_t kept = 0;
		for (uint32_t i = 0; i < *count; ++i)
			if (strcmp (properties[i].extensionName, VK_KHR_RAY_QUERY_EXTENSION_NAME) != 0)
				properties[kept++] = properties[i];
		*count = kept;
	}
	return result;
}
