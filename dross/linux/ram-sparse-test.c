/* The same source exercises the supported RAM filesystem limit on both ABIs. */
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <stdio.h>
#include <sys/stat.h>
#include <unistd.h>
int main(void) {
    const char *path="/tmp/ram-sparse-limit";
    int fd=open(path,O_CREAT|O_TRUNC|O_RDWR,0600);
    if(fd<0) return 1;
    if(lseek(fd,(off_t)1<<31,SEEK_SET)!=((off_t)1<<31)) return 2;
    errno=0;
    ssize_t count=write(fd,"tail",4);
    int error=errno;
    struct stat st;
    if(fstat(fd,&st)) return 3;
    printf("ram-sparse: 2GiB tail write=%ld errno=%d size=%lld\n",(long)count,error,(long long)st.st_size);
    if(count!=-1 || error!=ENOSPC || st.st_size!=0) return 4;
    if(lseek(fd,0,SEEK_SET)!=0 || write(fd,"ok",2)!=2 || fstat(fd,&st) || st.st_size!=2) return 5;
    close(fd);unlink(path);
    puts("ram-sparse: all checks passed");
    return 0;
}
