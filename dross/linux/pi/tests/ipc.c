#define _GNU_SOURCE
#include <assert.h>
#include <errno.h>
#include <stddef.h>
#include <stdio.h>
#include <string.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <sys/un.h>
#include <sys/wait.h>
#include <unistd.h>
static int sock(void) { int fd=socket(AF_UNIX,SOCK_STREAM|SOCK_CLOEXEC,0);assert(fd>=0);return fd; }
static void peer(int fd) {
 struct ucred c={0};socklen_t n=sizeof(c);
 assert(getsockopt(fd,SOL_SOCKET,SO_PEERCRED,&c,&n)==0 && n==sizeof(c));
 assert(c.pid==getpid() && c.uid==geteuid() && c.gid==getegid());
}
int main(void) {
 umask(0077);assert(mkdir("/tmp/pi-ipc",0700)==0);
 struct sockaddr_un a={.sun_family=AF_UNIX};strcpy(a.sun_path,"/tmp/pi-ipc/daemon.sock");
 socklen_t n=offsetof(struct sockaddr_un,sun_path)+strlen(a.sun_path)+1;
 int server=sock();assert(bind(server,(void*)&a,n)==0);
 struct stat st;assert(lstat(a.sun_path,&st)==0 && S_ISSOCK(st.st_mode));assert((st.st_mode&0777)==0700);
 assert(chmod(a.sun_path,0600)==0);assert(stat(a.sun_path,&st)==0 && (st.st_mode&0777)==0600);
 int other=sock();assert(bind(other,(void*)&a,n)==-1 && errno==EADDRINUSE);close(other);
 assert(listen(server,4)==0);int client=sock();assert(connect(client,(void*)&a,n)==0);int accepted=accept(server,0,0);assert(accepted>=0);peer(client);peer(accepted);
 assert(chmod("/tmp/pi-ipc",0711)==0);
 pid_t child=fork();assert(child>=0);
 if(!child){assert(setgid(65534)==0);assert(setuid(65534)==0);int denied=sock();assert(connect(denied,(void*)&a,n)==-1 && errno==EACCES);_exit(0);}
 int status;assert(waitpid(child,&status,0)==child && status==0);
 assert(unlink(a.sun_path)==0);other=sock();assert(connect(other,(void*)&a,n)==-1 && errno==ENOENT);close(other);
 int replacement=sock();assert(bind(replacement,(void*)&a,n)==0);assert(listen(replacement,2)==0);close(server);
 other=sock();assert(connect(other,(void*)&a,n)==0);int fresh=accept(replacement,0,0);assert(fresh>=0);peer(fresh);
 close(fresh);close(other);close(replacement);close(accepted);close(client);assert(unlink(a.sun_path)==0);assert(rmdir("/tmp/pi-ipc")==0);
 int pair[2];assert(socketpair(AF_UNIX,SOCK_STREAM,0,pair)==0);peer(pair[0]);peer(pair[1]);close(pair[0]);close(pair[1]);
 puts("DROSS-UNIX-IPC PASS inode, mode, peer credentials, denied access, unlink and rebind");return 0;
}
