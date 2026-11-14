/* Mesa's file functions in a native GPU program or driver module, which has no
 * filesystem of its own (native-agx, native-gl). Compiled with symbols.map, so
 * the names Mesa's archives use for its private namespace are the ones defined. */
#include <dirent.h>
#include <errno.h>
#include <fcntl.h>
#include <pwd.h>
#include <stdio.h>
#include <sys/file.h>
#include <sys/stat.h>
#include <sys/types.h>
#include <unistd.h>
#include <utime.h>

/* No ambient filesystem or auxiliary executable authority accompanies the GPU. */
int unlink(const char *path) { (void)path; errno = EACCES; return -1; }
FILE *fopen(const char *path, const char *mode) { (void)path; (void)mode; errno = EACCES; return NULL; }
DIR *opendir(const char *path) { (void)path; errno = EACCES; return NULL; }
int closedir(DIR *directory) { (void)directory; errno = EBADF; return -1; }
