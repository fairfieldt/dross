#include <stddef.h>
#include <sys/stat.h>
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
_Static_assert(sizeof(struct stat)==128,"native stat storage");
_Static_assert(_Alignof(struct stat)==8,"native stat alignment");
_Static_assert(offsetof(struct stat,st_rdev)==32,"native stat device identity");
_Static_assert(sizeof(((struct stat *)0)->st_rdev)==8,"native dev_t");
