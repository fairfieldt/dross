/* Every write-family call says it wrote at most what it was given: Go panics on more ("invalid return from write"), as
   tailscaled did when a TCP write took a read's reply from netd (results/net-dns-miss-final). Included by main.c. */

static int count_ok(ssize_t n,size_t given){return n<0||(size_t)n<=given;}
/* write, writev, send, sendto, sendmsg and sendmmsg of `n` bytes on `s`, each at most `n` or an error. */
static int write_ways(int s,const char *b,size_t n,int flags){
 struct iovec v[2]={{(void*)b,n/2},{(void*)(b+n/2),n-n/2}};
 struct msghdr m={.msg_iov=v,.msg_iovlen=2};struct mmsghdr mm={.msg_hdr=m};
 int ok=count_ok(flags?send(s,b,n,flags):write(s,b,n),n);
 ok&=count_ok(writev(s,v,2),n);
 ok&=count_ok(send(s,b,n,flags),n);
 ok&=count_ok(sendto(s,b,n,flags,0,0),n);
 ok&=count_ok(sendmsg(s,&m,flags),n);
 int sent=sendmmsg(s,&mm,1,flags);
 ok&=sent<0||(sent==1&&mm.msg_len<=n);
 return ok;
}
static void drain(int s){char b[4096];while(recv(s,b,sizeof b,MSG_DONTWAIT)>0);}
struct write_race{int c,a;_Atomic int stop,bad;};
/* The far end: sends 4140-byte runs for the near end to read, and reads what it is sent. */
static void *write_race_far(void *arg){
 struct write_race *r=arg;static char run[4140];
 while(!atomic_load(&r->stop)){if(!count_ok(send(r->a,run,sizeof run,MSG_DONTWAIT),sizeof run))atomic_store(&r->bad,1);drain(r->a);}
 return 0;
}
/* A second reader of the near end, beside its writer: each read is at most what it asked for. */
static void *write_race_reader(void *arg){
 struct write_race *r=arg;char b[4140];
 while(!atomic_load(&r->stop))if(!count_ok(recv(r->c,b,sizeof b,MSG_DONTWAIT),sizeof b))atomic_store(&r->bad,1);
 return 0;
}
static void write_count_checks(void){
 static char data[200*1024];
 struct sockaddr_in lo={.sin_family=AF_INET,.sin_port=htons(2348),.sin_addr={.s_addr=htonl(INADDR_LOOPBACK)}};
 int l=socket(AF_INET,SOCK_STREAM,0),c=socket(AF_INET,SOCK_STREAM,0);
 int good=bind(l,(struct sockaddr*)&lo,sizeof lo)==0&&listen(l,4)==0&&connect(c,(struct sockaddr*)&lo,sizeof lo)==0;
 int a=good?accept(l,0,0):-1;
 check("write-family counts: TCP",a>=0&&write_ways(c,data,155,0));
 drain(a);
 if(a>=0){fcntl(c,F_SETFL,fcntl(c,F_GETFL)|O_NONBLOCK);fcntl(a,F_SETFL,fcntl(a,F_GETFL)|O_NONBLOCK);}
 check("write-family counts: TCP, more than fits",a>=0&&write_ways(c,data,sizeof data,0));
 drain(a);
 int u=socket(AF_INET,SOCK_DGRAM,0),v=socket(AF_INET,SOCK_DGRAM,0);socklen_t length=sizeof lo;lo.sin_port=0;
 good=u>=0&&v>=0&&bind(v,(struct sockaddr*)&lo,sizeof lo)==0&&getsockname(v,(struct sockaddr*)&lo,&length)==0&&connect(u,(struct sockaddr*)&lo,sizeof lo)==0;
 check("write-family counts: UDP",good&&write_ways(u,data,155,0));
 close(u);close(v);
 int p[2];
 check("write-family counts: Unix stream",socketpair(AF_UNIX,SOCK_STREAM,0,p)==0&&write_ways(p[0],data,155,0));
 close(p[0]);close(p[1]);
 /* Writes beside reads on one TCP socket, from threads and from children killed mid-call, as Go's are: no reply of
    one may be taken for another's. A socket given up after a kill fails its calls, which is allowed here. */
 if(a>=0){
  struct write_race r={.c=c,.a=a};pthread_t far,reader;
  pthread_create(&far,0,write_race_far,&r);pthread_create(&reader,0,write_race_reader,&r);
  int ok=1;
  for(int round=0;round<20&&ok;round++){
   pid_t child=fork();
   if(!child){char b[4140];for(;;)recv(c,b,sizeof b,MSG_DONTWAIT);}
   for(int i=0;i<50;i++)ok&=count_ok(send(c,data,155,MSG_DONTWAIT),155);
   if(child>0){kill(child,SIGKILL);waitpid(child,0,0);}
  }
  atomic_store(&r.stop,1);pthread_join(far,0);pthread_join(reader,0);
  check("write-family counts: TCP writes beside reads and kills",ok&&!atomic_load(&r.bad));
 }
 if(a>=0)close(a);close(c);close(l);
}
