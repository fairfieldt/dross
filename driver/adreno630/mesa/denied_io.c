/* SPDX-License-Identifier: MIT
 * No ambient Unix file/device authority accompanies the native CP owner.
 * These private namespace calls report their actual lack of that authority;
 * GPU BOs, commands and fences use tu_native_owner.h exclusively.
 */
#include <dirent.h>
#include <errno.h>
#include <limits.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/mman.h>
#include <sys/stat.h>
#include <sys/types.h>
#include <unistd.h>
_Static_assert(sizeof(size_t)==sizeof(ssize_t), "native stream size ABI");

int dross_gpu_open(const char *p, int flags, ...) { (void)p; (void)flags; errno=EACCES; return -1; }
int dross_gpu_close(int fd) { (void)fd; errno=EBADF; return -1; }
int dross_gpu_access(const char *p,int mode) { (void)p; (void)mode; errno=EACCES; return -1; }
int dross_gpu_stat(const char *p,struct stat *out) { (void)p; (void)out; errno=EACCES; return -1; }
int dross_gpu_fstat(int fd,struct stat *out) { (void)fd; (void)out; errno=EBADF; return -1; }
int dross_gpu_ftruncate(int fd,off_t bytes) { (void)fd; (void)bytes; errno=EBADF; return -1; }
off_t dross_gpu_lseek(int fd,off_t at,int origin) { (void)fd; (void)at; (void)origin; errno=EBADF; return -1; }
ssize_t dross_gpu_read(int fd,void *out,size_t bytes) { (void)fd; (void)out; (void)bytes; errno=EBADF; return -1; }
ssize_t dross_gpu_write(int fd,const void *in,size_t bytes) { (void)fd; (void)in; (void)bytes; errno=EBADF; return -1; }
int dross_gpu_ioctl(int fd,int request,...) { (void)fd; (void)request; errno=ENOTTY; return -1; }
void *dross_gpu_mmap(void *hint,size_t bytes,int prot,int flags,int fd,off_t offset) {
   (void)hint; (void)bytes; (void)prot; (void)flags; (void)fd; (void)offset;
   errno=EACCES; return MAP_FAILED;
}
int dross_gpu_munmap(void *at,size_t bytes) { (void)at; (void)bytes; errno=EINVAL; return -1; }
int dross_gpu_unlink(const char *p) { (void)p; errno=EACCES; return -1; }
FILE *dross_gpu_fopen(const char *p,const char *mode) { (void)p; (void)mode; errno=EACCES; return NULL; }
DIR *dross_gpu_opendir(const char *p) { (void)p; errno=EACCES; return NULL; }
int dross_gpu_closedir(DIR *d) { (void)d; errno=EBADF; return -1; }
struct dirent *dross_gpu_readdir(DIR *d) { (void)d; errno=EBADF; return NULL; }
int dross_gpu_fileno(FILE *f) { (void)f; errno=ENOTSUP; return -1; }
int dross_gpu_isatty(int fd) { (void)fd; errno=ENOTTY; return 0; }
/* Real native C stream parsing; no fabricated descriptor or file contents. */
char *dross_gpu_fgets(char *out,int bytes,FILE *f) {
   if (!out || bytes<=0 || !f) {errno=EINVAL; return NULL;}
   size_t count=0;
   while (count<(size_t)bytes-1) {
      unsigned char next;
      if (fread(&next,1,1,f)!=1) {
         if (ferror(f) || !count) return NULL;
         break;
      }
      out[count++]=next;
      if (next=='\n') break;
   }
   out[count]=0;
   return out;
}
ssize_t dross_gpu_getline(char **out,size_t *bytes,FILE *f) {
   if (!out || !bytes || !f) {errno=EINVAL; return -1;}
   if (!*out) *bytes=0;
   size_t count=0;
   for (;;) {
      if (count==*bytes || count+1==*bytes) {
         if (*bytes>(SIZE_MAX>>2)) {errno=EOVERFLOW; return -1;}
         size_t capacity=*bytes?*bytes*2:128;
         char *next=realloc(*out,capacity);
         if (!next) {errno=ENOMEM; return -1;}
         *out=next;*bytes=capacity;
      }
      unsigned char next;
      if (fread(&next,1,1,f)!=1) {
         if (!count || ferror(f)) return -1;
         break;
      }
      (*out)[count++]=next;
      if (next=='\n') break;
   }
   (*out)[count]=0;
   return (ssize_t)count;
}
