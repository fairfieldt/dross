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
