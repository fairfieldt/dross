#include <stddef.h>
#include <xf86drm.h>
_Static_assert(sizeof(drmDevice)==32,"drmDevice");
_Static_assert(offsetof(drmDevice,available_nodes)==8,"nodes");
_Static_assert(offsetof(drmDevice,bustype)==12,"bus type");
_Static_assert(offsetof(drmDevice,businfo)==16,"bus info");
_Static_assert(offsetof(drmDevice,deviceinfo)==24,"device info");
_Static_assert(sizeof(drmVersion)==56,"drmVersion");
_Static_assert(offsetof(drmVersion,name)==16,"name");
_Static_assert(offsetof(drmVersion,date)==32,"date");
_Static_assert(offsetof(drmVersion,desc)==48,"description");
_Static_assert(DRM_NODE_RENDER==2,"render node");
