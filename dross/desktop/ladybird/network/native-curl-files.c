#include "native-curl-files.h"
#include <dross/native_file.h>
#include <stdint.h>
#include <stdbool.h>
#include <string.h>
#include <stdarg.h>
#include <errno.h>
#include <fcntl.h>
struct NativeStat{uint64_t inode,size,modified,accessed;uint32_t mode;};
extern int ladybird_dross_file_open(int,uint8_t const*,size_t,uint32_t,uint32_t);
extern int ladybird_dross_file_close(int);
extern intptr_t ladybird_dross_file_read(int,uint8_t*,size_t);
extern intptr_t ladybird_dross_file_write(int,uint8_t const*,size_t);
extern int64_t ladybird_dross_file_seek(int,int64_t,int);
extern int ladybird_dross_file_stat(int,struct NativeStat*);
extern int ladybird_dross_path_stat(int,uint8_t const*,size_t,int,struct NativeStat*);
extern int ladybird_dross_path_op(uint32_t,uint8_t const*,size_t,uint8_t const*,size_t);
static int code(int value){if(value<0){errno=-value;return -1;}return value;}
static ssize_t count(intptr_t value){if(value<0){errno=-value;return -1;}return value;}
int ladybird_curl_file_open(char const* path,int flags,...){if(!path){errno=EINVAL;return -1;}unsigned mode=0;unsigned native=(flags&O_ACCMODE)==O_RDONLY?1:(flags&O_ACCMODE)==O_WRONLY?2:3;
    if(flags&O_CREAT){native|=4;va_list args;va_start(args,flags);mode=va_arg(args,unsigned);va_end(args);}if(flags&O_TRUNC)native|=8;if(flags&O_EXCL)native|=16;if(flags&O_DIRECTORY)native|=256;if(flags&O_APPEND)native|=512;
    if(flags&~(O_ACCMODE|O_CREAT|O_TRUNC|O_EXCL|O_DIRECTORY|O_APPEND|O_CLOEXEC|O_LARGEFILE)){errno=EINVAL;return -1;}
    return code(ladybird_dross_file_open(-100,(uint8_t const*)path,strlen(path),native,mode));}
int ladybird_curl_file_close(int fd){return code(ladybird_dross_file_close(fd));}
ssize_t ladybird_curl_file_read(int fd,void* bytes,size_t size){return count(ladybird_dross_file_read(fd,bytes,size));}
ssize_t ladybird_curl_file_write(int fd,void const* bytes,size_t size){return count(ladybird_dross_file_write(fd,bytes,size));}
off_t ladybird_curl_file_seek(int fd,off_t offset,int whence){int64_t n=ladybird_dross_file_seek(fd,offset,whence);if(n<0){errno=-n;return -1;}return n;}
static void convert(struct NativeStat const* a,struct stat* b){memset(b,0,sizeof(*b));b->st_ino=a->inode;b->st_size=a->size;b->st_mode=a->mode;b->st_nlink=1;b->st_mtim.tv_sec=a->modified/1000000000;b->st_mtim.tv_nsec=a->modified%1000000000;b->st_atim.tv_sec=a->accessed/1000000000;b->st_atim.tv_nsec=a->accessed%1000000000;b->st_blksize=4096;b->st_blocks=(a->size+511)/512;}
int ladybird_curl_file_stat(int fd,struct stat* output){if(!output){errno=EINVAL;return -1;}struct NativeStat info;if(code(ladybird_dross_file_stat(fd,&info)))return -1;convert(&info,output);return 0;}
int ladybird_curl_path_stat(char const* path,struct stat* output){if(!path||!output){errno=EINVAL;return -1;}struct NativeStat info;if(code(ladybird_dross_path_stat(-100,(uint8_t const*)path,strlen(path),0,&info)))return -1;convert(&info,output);return 0;}
int ladybird_curl_stream_stat(FILE* stream,struct stat* output){if(!stream||!output){errno=EINVAL;return -1;}struct dross_file_info info;if(dross_file_get_info(stream,&info))return -1;memset(output,0,sizeof(*output));output->st_size=info.size;output->st_mode=(info.flags&DROSS_FILE_REGULAR)?S_IFREG:(info.flags&DROSS_FILE_DIRECTORY)?S_IFDIR:0;return 0;}
int ladybird_curl_rename(char const* a,char const* b){if(!a||!b){errno=EINVAL;return -1;}return code(ladybird_dross_path_op(3,(uint8_t const*)a,strlen(a),(uint8_t const*)b,strlen(b)));}
int ladybird_curl_unlink(char const* path){if(!path){errno=EINVAL;return -1;}return code(ladybird_dross_path_op(1,(uint8_t const*)path,strlen(path),(uint8_t const*)"",0));}

/* Path metadata is unambiguous: every caller sees only its delegated root. */
int stat(char const* path,struct stat* output){return ladybird_curl_path_stat(path,output);}
