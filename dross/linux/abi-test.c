/* Build and run against each target's own Linux/musl headers: the 64-bit ABIs' and i386's. */
#define _GNU_SOURCE
#include <dirent.h>
#include <errno.h>
#include <fcntl.h>
#include <netinet/in.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/epoll.h>
#include <sys/eventfd.h>
#include <sys/file.h>
#include <sys/ioctl.h>
#include <sys/mman.h>
#include <sys/random.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <sys/statfs.h>
#include <sys/syscall.h>
#include <sys/uio.h>
#include <sys/un.h>
#include <sys/utsname.h>
#include <sys/wait.h>
#include <termios.h>
#include <unistd.h>
#define AT(t,m,n) _Static_assert(offsetof(t,m)==(n),#t "." #m)
#if defined(__i386__)
/* ILP32 with 64-bit file offsets, inode numbers and times: the kernel's stat64 with musl's times after it, statfs64,
   and flock64 with the fcntl commands that take it. Sockets have no padding around their 32-bit lengths. */
_Static_assert(sizeof(long)==4,"ILP32");
_Static_assert(sizeof(struct stat)==144 && sizeof(((struct stat*)0)->st_nlink)==4 && sizeof(((struct stat*)0)->st_blksize)==4,"i386 stat");
AT(struct stat,st_dev,0);AT(struct stat,st_mode,16);AT(struct stat,st_nlink,20);AT(struct stat,st_uid,24);AT(struct stat,st_gid,28);AT(struct stat,st_rdev,32);
AT(struct stat,st_size,44);AT(struct stat,st_blksize,52);AT(struct stat,st_blocks,56);AT(struct stat,st_ino,88);
AT(struct stat,st_atim,96);AT(struct stat,st_mtim,112);AT(struct stat,st_ctim,128);
_Static_assert(sizeof(struct epoll_event)==12,"i386 epoll");AT(struct epoll_event,data,4);
_Static_assert(sizeof(struct statfs)==84,"statfs");AT(struct statfs,f_fsid,48);AT(struct statfs,f_namelen,56);AT(struct statfs,f_flags,64);
_Static_assert(sizeof(struct msghdr)==28,"msghdr");AT(struct msghdr,msg_name,0);AT(struct msghdr,msg_namelen,4);AT(struct msghdr,msg_iov,8);
AT(struct msghdr,msg_iovlen,12);AT(struct msghdr,msg_control,16);AT(struct msghdr,msg_controllen,20);AT(struct msghdr,msg_flags,24);
_Static_assert(sizeof(struct cmsghdr)==12 && CMSG_LEN(4)==16 && CMSG_SPACE(4)==16,"cmsg");AT(struct cmsghdr,cmsg_len,0);AT(struct cmsghdr,cmsg_level,4);AT(struct cmsghdr,cmsg_type,8);
_Static_assert(sizeof(struct flock)==24,"flock");AT(struct flock,l_start,4);AT(struct flock,l_len,12);AT(struct flock,l_pid,20);
_Static_assert(F_GETLK==12 && F_SETLK==13 && F_SETLKW==14 && F_OFD_GETLK==36,"fcntl");
#else
_Static_assert(sizeof(long)==8,"LP64");
#if (defined(__riscv) && __riscv_xlen == 64) || defined(__aarch64__)
_Static_assert(sizeof(struct stat)==128 && sizeof(((struct stat*)0)->st_nlink)==4 && sizeof(((struct stat*)0)->st_blksize)==4,"generic stat");
AT(struct stat,st_mode,16);AT(struct stat,st_nlink,20);AT(struct stat,st_uid,24);AT(struct stat,st_gid,28);AT(struct stat,st_rdev,32);
_Static_assert(sizeof(struct epoll_event)==16,"generic epoll");AT(struct epoll_event,data,8);
#elif defined(__x86_64__)
_Static_assert(sizeof(struct stat)==144 && sizeof(((struct stat*)0)->st_nlink)==8 && sizeof(((struct stat*)0)->st_blksize)==8,"x86 stat");
AT(struct stat,st_mode,24);AT(struct stat,st_nlink,16);AT(struct stat,st_uid,28);AT(struct stat,st_gid,32);AT(struct stat,st_rdev,40);
_Static_assert(sizeof(struct epoll_event)==12,"packed x86 epoll");AT(struct epoll_event,data,4);
#else
#error Unsupported ABI in fixture
#endif
AT(struct stat,st_dev,0);AT(struct stat,st_ino,8);AT(struct stat,st_size,48);AT(struct stat,st_blksize,56);AT(struct stat,st_blocks,64);
AT(struct stat,st_atim,72);AT(struct stat,st_mtim,88);AT(struct stat,st_ctim,104);
_Static_assert(sizeof(struct statfs)==120,"statfs");AT(struct statfs,f_fsid,56);AT(struct statfs,f_namelen,64);AT(struct statfs,f_flags,80);
_Static_assert(sizeof(struct msghdr)==56,"msghdr");AT(struct msghdr,msg_name,0);AT(struct msghdr,msg_namelen,8);AT(struct msghdr,msg_iov,16);
AT(struct msghdr,msg_iovlen,24);AT(struct msghdr,msg_control,32);AT(struct msghdr,msg_controllen,40);AT(struct msghdr,msg_flags,48);
_Static_assert(sizeof(struct cmsghdr)==16 && CMSG_LEN(4)==20 && CMSG_SPACE(4)==24,"cmsg");AT(struct cmsghdr,cmsg_len,0);AT(struct cmsghdr,cmsg_level,8);AT(struct cmsghdr,cmsg_type,12);
_Static_assert(sizeof(struct flock)==32,"flock");AT(struct flock,l_start,8);AT(struct flock,l_len,16);AT(struct flock,l_pid,24);
_Static_assert(F_GETLK==5 && F_SETLK==6 && F_SETLKW==7 && F_OFD_GETLK==36,"fcntl");
#endif
_Static_assert(sizeof(struct statx)==256,"statx");AT(struct statx,stx_mode,28);AT(struct statx,stx_ino,32);AT(struct statx,stx_size,40);
AT(struct dirent,d_ino,0);AT(struct dirent,d_off,8);AT(struct dirent,d_reclen,16);AT(struct dirent,d_type,18);AT(struct dirent,d_name,19);
_Static_assert(sizeof(struct sockaddr_in)==16 && sizeof(struct sockaddr_in6)==28 && sizeof(struct sockaddr_un)==110,"sockaddr");
AT(struct sockaddr_in,sin_addr,4);AT(struct sockaddr_in6,sin6_addr,8);AT(struct sockaddr_in6,sin6_scope_id,24);AT(struct sockaddr_un,sun_path,2);
#ifdef __aarch64__
_Static_assert(O_CLOEXEC==0x80000 && O_NONBLOCK==0x800 && O_NOFOLLOW==0x8000 && O_DIRECTORY==0x4000,"open flags");
#else
_Static_assert(O_CLOEXEC==0x80000 && O_NONBLOCK==0x800 && O_NOFOLLOW==0x20000 && O_DIRECTORY==0x10000,"open flags");
#endif
_Static_assert(MAP_SHARED==1 && MAP_PRIVATE==2 && MAP_FIXED==0x10 && MAP_ANONYMOUS==0x20,"mmap flags");
_Static_assert(TCGETS==0x5401 && TCSETS==0x5402 && FIONREAD==0x541b,"termios ioctls");
_Static_assert(TIOCGPTN==0x80045430 && TIOCSPTLCK==0x40045431 && sizeof(struct winsize)==8,"PTY ioctls");AT(struct termios,c_cc,17);
static int failures;
#define CHECK(s,c) do {if(c)printf("linux-abi: ok %s\n",s);else{printf("linux-abi: FAIL %s errno=%d line=%d\n",s,errno,__LINE__);failures++;}}while(0)
static int filled(const unsigned char*p,size_t n,unsigned char c){for(size_t i=0;i<n;i++)if(p[i]!=c)return 0;return 1;}
static int files(void){
 const char*path="/tmp/linux-abi-file";int fd=open(path,O_CREAT|O_TRUNC|O_RDWR|O_CLOEXEC,0640);
 CHECK("openat and cloexec",fd>=0 && fcntl(fd,F_GETFD)==FD_CLOEXEC);if(fd<0)return -1;
 CHECK("write seek",write(fd,"hello",5)==5 && lseek(fd,0,SEEK_SET)==0);
 char a[2],b[3];struct iovec iov[2]={{a,2},{b,3}};CHECK("readv",readv(fd,iov,2)==5 && !memcmp(a,"he",2) && !memcmp(b,"llo",3));
 struct {struct stat st;unsigned char guard[16];} box;memset(&box,0xa5,sizeof box);
 CHECK("fstat size fields boundary",fstat(fd,&box.st)==0 && filled(box.guard,16,0xa5) && box.st.st_size==5 && (box.st.st_mode&0777)==0640 && box.st.st_nlink==1 && box.st.st_blksize==4096 && box.st.st_uid==getuid());
 memset(&box,0xa5,sizeof box);
#ifdef __i386__
 /* The kernel's stat64 isn't musl's stat here: i386-test.c checks the raw call. */
 long stat_result=fstatat(AT_FDCWD,path,&box.st,0);
#elif defined(SYS_newfstatat)
 long stat_result=syscall(SYS_newfstatat,AT_FDCWD,path,&box.st,0);
#elif defined(SYS_fstatat64)
 long stat_result=syscall(SYS_fstatat64,AT_FDCWD,path,&box.st,0);
#else
 long stat_result=syscall(SYS_fstatat,AT_FDCWD,path,&box.st,0);
#endif
 CHECK("raw fstatat fields and boundary",stat_result==0 && filled(box.guard,16,0xa5) && box.st.st_size==5 && (box.st.st_mode&0777)==0640 && box.st.st_nlink==1);
 struct stat st;CHECK("fstatat inode",fstatat(AT_FDCWD,path,&st,0)==0 && st.st_ino==box.st.st_ino && st.st_dev==box.st.st_dev);
 struct {struct statx st;unsigned char guard[16];} ext;memset(&ext,0xa5,sizeof ext);
 int sx=statx(AT_FDCWD,path,0,STATX_BASIC_STATS,&ext.st);
 CHECK("statx agrees with path stat",sx==0 && filled(ext.guard,16,0xa5) && ext.st.stx_mask==STATX_BASIC_STATS && ext.st.stx_mode==st.st_mode && ext.st.stx_uid==st.st_uid && ext.st.stx_gid==st.st_gid && ext.st.stx_nlink==st.st_nlink && ext.st.stx_ino==st.st_ino && ext.st.stx_size==(uint64_t)st.st_size && ext.st.stx_blksize==(unsigned)st.st_blksize && ext.st.stx_mtime.tv_sec==st.st_mtim.tv_sec && ext.st.stx_mtime.tv_nsec==(uint32_t)st.st_mtim.tv_nsec);
 memset(&ext,0xa5,sizeof ext);sx=statx(fd,"",AT_EMPTY_PATH,STATX_BASIC_STATS,&ext.st);
 CHECK("statx descriptor metadata and boundary",sx==0 && filled(ext.guard,16,0xa5) && ext.st.stx_ino==st.st_ino && ext.st.stx_mode==st.st_mode && ext.st.stx_size==(uint64_t)st.st_size);

 unlink("/tmp/linux-abi-link");CHECK("symlinkat lstat",symlinkat(path,AT_FDCWD,"/tmp/linux-abi-link")==0 && fstatat(AT_FDCWD,"/tmp/linux-abi-link",&st,AT_SYMLINK_NOFOLLOW)==0 && S_ISLNK(st.st_mode));unlink("/tmp/linux-abi-link");
 struct statfs sf;CHECK("statfs",fstatfs(fd,&sf)==0 && sf.f_bsize==4096 && sf.f_namelen==255 && sf.f_blocks>=sf.f_bfree);
 int dir=open("/tmp",O_RDONLY|O_DIRECTORY|O_CLOEXEC),found=0,valid=1;_Alignas(uint64_t) unsigned char raw[2048];long len;
 while(dir>=0 && (len=syscall(SYS_getdents64,dir,raw,sizeof raw))>0){for(long at=0;at<len;){struct dirent*e=(struct dirent*)(raw+at);if(e->d_reclen<20 || (e->d_reclen&7) || at+e->d_reclen>len){valid=0;break;}if(!strcmp(e->d_name,"linux-abi-file"))found=e->d_ino==box.st.st_ino && e->d_type==DT_REG;at+=e->d_reclen;}if(!valid)break;}
 CHECK("getdents64 alignment type inode",dir>=0 && found && valid);if(dir>=0)close(dir);
 struct flock lock={.l_type=F_WRLCK,.l_whence=SEEK_SET,.l_start=1,.l_len=2};CHECK("fcntl lock",fcntl(fd,F_SETLK,&lock)==0);
 pid_t child=fork();if(!child){struct flock other={.l_type=F_WRLCK,.l_whence=SEEK_SET,.l_start=2,.l_len=1};int ok=fcntl(fd,F_GETLK,&other)==0 && other.l_type==F_WRLCK && other.l_start==1 && other.l_len==2 && other.l_pid==getppid();_exit(ok?0:1);}int status=-1;
 CHECK("fcntl fields and owner across fork",child>0 && waitpid(child,&status,0)==child && WIFEXITED(status) && WEXITSTATUS(status)==0);lock.l_type=F_UNLCK;fcntl(fd,F_SETLK,&lock);
 unsigned char*map=mmap(0,4096,PROT_READ|PROT_WRITE,MAP_SHARED,fd,0);CHECK("shared file mmap",map!=MAP_FAILED);if(map!=MAP_FAILED){map[0]='H';char byte=0;CHECK("mapping/read coherence",pread(fd,&byte,1,0)==1 && byte=='H');munmap(map,4096);}return fd;
}
static void epoll_checks(void){
 int q=epoll_create1(EPOLL_CLOEXEC),a=eventfd(0,EFD_CLOEXEC|EFD_NONBLOCK),b=eventfd(0,EFD_CLOEXEC|EFD_NONBLOCK);
 struct epoll_event event={.events=EPOLLIN,.data.u64=UINT64_C(0x1122334455667788)};int added=q>=0 && a>=0 && b>=0 && epoll_ctl(q,EPOLL_CTL_ADD,a,&event)==0;event.data.u64=UINT64_C(0xfedcba9876543210);added=added && epoll_ctl(q,EPOLL_CTL_ADD,b,&event)==0;CHECK("epoll ctl layout",added);
 uint64_t value=1;if(a>=0)write(a,&value,8);value=2;if(b>=0)write(b,&value,8);
 struct {struct epoll_event events[2];unsigned char guard[16];} out;memset(&out,0xa5,sizeof out);int count=q>=0?epoll_wait(q,out.events,2,1000):-1,first=0,second=0;
 for(int i=0;i<count;i++){if(out.events[i].data.u64==UINT64_C(0x1122334455667788))first=1;if(out.events[i].data.u64==UINT64_C(0xfedcba9876543210))second=1;}CHECK("epoll stride data boundary",count==2 && first && second && filled(out.guard,16,0xa5));if(q>=0)close(q);if(a>=0)close(a);if(b>=0)close(b);
}
static void rights(int file){
 int pair[2];if(socketpair(AF_UNIX,SOCK_DGRAM|SOCK_CLOEXEC,0,pair)){CHECK("socketpair",0);return;}
 char byte='F';struct iovec iov={&byte,1};union {struct cmsghdr align;unsigned char bytes[CMSG_SPACE(sizeof(int))];} control;memset(&control,0,sizeof control);
 struct msghdr msg={.msg_iov=&iov,.msg_iovlen=1,.msg_control=control.bytes,.msg_controllen=sizeof control.bytes};struct cmsghdr*c=CMSG_FIRSTHDR(&msg);c->cmsg_len=CMSG_LEN(sizeof(int));c->cmsg_level=SOL_SOCKET;c->cmsg_type=SCM_RIGHTS;memcpy(CMSG_DATA(c),&file,sizeof file);CHECK("SCM_RIGHTS send",sendmsg(pair[0],&msg,0)==1);close(file);
 byte=0;memset(control.bytes,0,sizeof control.bytes);msg.msg_controllen=sizeof control.bytes;int fd=-1;ssize_t size=recvmsg(pair[1],&msg,MSG_CMSG_CLOEXEC);c=CMSG_FIRSTHDR(&msg);if(c && c->cmsg_len==CMSG_LEN(sizeof(int)) && c->cmsg_level==SOL_SOCKET && c->cmsg_type==SCM_RIGHTS)memcpy(&fd,CMSG_DATA(c),sizeof fd);
 CHECK("SCM_RIGHTS receive and cloexec",size==1 && byte=='F' && fd>=0 && fcntl(fd,F_GETFD)==FD_CLOEXEC);char data[5];CHECK("passed fd survives sender close",fd>=0 && lseek(fd,0,SEEK_SET)==0 && read(fd,data,5)==5 && !memcmp(data,"Hello",5));if(fd>=0)close(fd);close(pair[0]);close(pair[1]);
}
static void terminal(void){
 int master=posix_openpt(O_RDWR|O_NOCTTY|O_CLOEXEC);CHECK("ptmx open",master>=0);if(master<0)return;
 unsigned id=~0u;CHECK("TIOCGPTN",ioctl(master,TIOCGPTN,&id)==0 && id<65536);CHECK("PTY unlock",grantpt(master)==0 && unlockpt(master)==0);
 char*name=ptsname(master);int slave=name?open(name,O_RDWR|O_NOCTTY):-1;struct termios attrs;CHECK("TCGETS",slave>=0 && tcgetattr(slave,&attrs)==0 && attrs.c_cc[VINTR]==3 && attrs.c_cc[VERASE]==127);
 if(slave>=0){cfmakeraw(&attrs);CHECK("TCSETS",tcsetattr(slave,TCSANOW,&attrs)==0);char byte=0;CHECK("PTY stream",write(master,"P",1)==1 && read(slave,&byte,1)==1 && byte=='P');struct winsize size={42,101,0,0},got={0};CHECK("winsize",ioctl(master,TIOCSWINSZ,&size)==0 && ioctl(slave,TIOCGWINSZ,&got)==0 && got.ws_row==42 && got.ws_col==101);close(slave);}close(master);
}
int main(void){setbuf(stdout,0);int fd=files();epoll_checks();if(fd>=0)rights(fd);terminal();unlink("/tmp/linux-abi-file");struct utsname uts;int ok=uname(&uts)==0;
#ifdef __riscv
 CHECK("uname machine",ok && !strcmp(uts.machine,"riscv64"));char cpu[1024]={0};int f=open("/proc/cpuinfo",O_RDONLY);ssize_t n=f>=0?read(f,cpu,sizeof cpu-1):-1;CHECK("proc ISA",n>0 && strstr(cpu,"rv64") && strstr(cpu,"isa"));if(f>=0)close(f);
#elif defined(__aarch64__)
 CHECK("uname machine",ok && !strcmp(uts.machine,"aarch64"));char cpu[1024]={0};int f=open("/proc/cpuinfo",O_RDONLY);ssize_t n=f>=0?read(f,cpu,sizeof cpu-1):-1;CHECK("proc features",n>0 && strstr(cpu,"asimd"));if(f>=0)close(f);
 char target[]="/tmp/linux-abi-flags";int made=open(target,O_CREAT|O_TRUNC|O_RDWR,0600);if(made>=0)close(made);
 errno=0;CHECK("O_DIRECTORY refuses a file",open(target,O_RDONLY|O_DIRECTORY)==-1 && errno==ENOTDIR);
 CHECK("symlink",symlink(target,"/tmp/linux-abi-link")==0);errno=0;CHECK("O_NOFOLLOW refuses a symlink",open("/tmp/linux-abi-link",O_RDONLY|O_NOFOLLOW)==-1 && errno==ELOOP);
 int getfl=open(target,O_RDONLY|O_NOFOLLOW);CHECK("F_GETFL reports this ABI's flags",getfl>=0 && (fcntl(getfl,F_GETFL)&O_NOFOLLOW));if(getfl>=0)close(getfl);
 CHECK("renameat",renameat(AT_FDCWD,target,AT_FDCWD,"/tmp/linux-abi-renamed")==0 && access("/tmp/linux-abi-renamed",F_OK)==0);unlink("/tmp/linux-abi-link");unlink("/tmp/linux-abi-renamed");
#elif defined(__i386__)
 /* Linux names the CPU's family there: i586 on a Pentium, i686 on what came after. */
 CHECK("uname machine",ok && strlen(uts.machine)==4 && uts.machine[0]=='i' && !strcmp(uts.machine+2,"86"));
#else
 CHECK("uname machine",ok && !strcmp(uts.machine,"x86_64"));
#endif
 /* More than the kernel gives in one call: a read or getrandom this size used to end unixd, and every Linux program with it. */
 static unsigned char entropy[1<<20];int random=open("/dev/urandom",O_RDONLY);CHECK("a 1 MiB read of /dev/urandom",random>=0 && read(random,entropy,sizeof entropy)==(ssize_t)sizeof entropy);if(random>=0)close(random);
 CHECK("a 1 MiB read of /dev/urandom isn't zeros",!filled(entropy+(1<<19),4096,0));
 CHECK("a 1 MiB getrandom",getrandom(entropy,sizeof entropy,0)==(ssize_t)sizeof entropy && !filled(entropy+(1<<19),4096,0));
 printf("linux-abi: %s failures=%d\n",failures?"FAILED":"PASSED",failures);return failures?1:0;}
