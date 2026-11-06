/* Repeated short-lived mappings must reuse virtual space on the 2GiB RV ABI. */
#define _GNU_SOURCE
#include <errno.h>
#include <stdio.h>
#include <sys/mman.h>
#include <sys/sysinfo.h>
#include <unistd.h>
int main(void){
 const size_t size=16*1024*1024;struct sysinfo info;
 alarm(60);
 for(unsigned i=0;i<256;i++){
  unsigned char *p=mmap(NULL,size,PROT_READ|PROT_WRITE,MAP_PRIVATE|MAP_ANONYMOUS,-1,0);
  if(p==MAP_FAILED){int error=errno;sysinfo(&info);printf("vm-reuse: FAIL iteration=%u errno=%d freeram=%llu\n",i,error,(unsigned long long)info.freeram*info.mem_unit);return 1;}
  p[0]=1;p[size-1]=2;
  if(munmap(p,size))return 2;
 }
 alarm(0);puts("vm-reuse: 256 map/unmap cycles passed");return 0;
}
