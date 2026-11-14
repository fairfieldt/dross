/* /dev/net/tun and the rtnetlink requests tailscaled makes of a TUN link (netd/LINKS.md), included by main.c.
   Without a netd that makes links (ONET 4), TUNSETIFF is ENODEV and only the checks before it run. */

struct rtnl_request{struct nlmsghdr h;char body[256];};
static int rtnl_seq=100;
static void rtnl_attr(struct rtnl_request *r,int type,const void *value,int length){
 struct rtattr *a=(struct rtattr*)((char*)r+NLMSG_ALIGN(r->h.nlmsg_len));
 a->rta_type=type;a->rta_len=RTA_LENGTH(length);memcpy(RTA_DATA(a),value,length);
 r->h.nlmsg_len=NLMSG_ALIGN(r->h.nlmsg_len)+RTA_ALIGN(a->rta_len);
}
static void rtnl_start(struct rtnl_request *r,int type,int flags,const void *header,int length){
 memset(r,0,sizeof *r);r->h.nlmsg_len=NLMSG_LENGTH(length);r->h.nlmsg_type=type;r->h.nlmsg_flags=NLM_F_REQUEST|flags;r->h.nlmsg_seq=++rtnl_seq;
 memcpy(NLMSG_DATA(&r->h),header,length);
}
/* Sends a request with NLM_F_ACK and returns the errno its acknowledgement carries, or -1. */
static int rtnl_ack(int s,struct rtnl_request *r){
 r->h.nlmsg_flags|=NLM_F_ACK;
 if(send(s,r,r->h.nlmsg_len,0)!=(int)r->h.nlmsg_len)return -1;
 char buffer[4096];
 for(;;){
  int n=recv(s,buffer,sizeof buffer,0);if(n<=0)return -1;
  for(struct nlmsghdr *h=(void*)buffer;NLMSG_OK(h,(unsigned)n);h=NLMSG_NEXT(h,n))
   if(h->nlmsg_seq==r->h.nlmsg_seq&&h->nlmsg_type==NLMSG_ERROR)return -*(int*)NLMSG_DATA(h);
 }
}
/* Dumps `type` and says whether a message of `want` holds `needle`, or -1 on an error. */
static int rtnl_dump_has(int s,int type,int want,const void *needle,int length){
 struct rtnl_request r;struct rtmsg header={0};rtnl_start(&r,type,NLM_F_DUMP,&header,sizeof header);
 if(send(s,&r,r.h.nlmsg_len,0)!=(int)r.h.nlmsg_len)return -1;
 char buffer[4096];int found=0;
 for(;;){
  int n=recv(s,buffer,sizeof buffer,0);if(n<=0)return -1;
  for(struct nlmsghdr *h=(void*)buffer;NLMSG_OK(h,(unsigned)n);h=NLMSG_NEXT(h,n)){
   if(h->nlmsg_type==NLMSG_ERROR)return -1;
   if(h->nlmsg_type==NLMSG_DONE)return found;
   if(h->nlmsg_type==want&&memmem(h,h->nlmsg_len,needle,length))found=1;
  }
 }
}
/* Waits up to a second for a notice of `type` on the listening socket, about `index` for links. */
static int rtnl_notice(int s,int type,int index){
 char buffer[4096];struct pollfd p={s,POLLIN,0};
 while(poll(&p,1,1000)==1){
  int n=recv(s,buffer,sizeof buffer,MSG_DONTWAIT);if(n<=0)return 0;
  for(struct nlmsghdr *h=(void*)buffer;NLMSG_OK(h,(unsigned)n);h=NLMSG_NEXT(h,n))
   if(h->nlmsg_type==type&&(index<0||((struct ifinfomsg*)NLMSG_DATA(h))->ifi_index==index))return 1;
 }
 return 0;
}
static unsigned short ip_sum(const unsigned char *b,int n){unsigned s=0;for(int i=0;i+1<n;i+=2)s+=b[i]<<8|b[i+1];while(s>>16)s=(s&0xffff)+(s>>16);return ~s&0xffff;}
/* An IPv4 header for `length` bytes of protocol `protocol` from `from` to `to`. */
static void ip_header(unsigned char *h,int protocol,int length,const unsigned char *from,const unsigned char *to){
 memset(h,0,20);h[0]=0x45;h[2]=(20+length)>>8;h[3]=(20+length)&255;h[8]=64;h[9]=protocol;memcpy(h+12,from,4);memcpy(h+16,to,4);
 unsigned short c=ip_sum(h,20);h[10]=c>>8;h[11]=c&255;
}
/* Reads one packet from the TUN file within a second. */
static int tun_read(int fd,unsigned char *buffer,int size){
 struct pollfd p={fd,POLLIN,0};
 return poll(&p,1,1000)==1&&(p.revents&POLLIN)?read(fd,buffer,size):-1;
}
static void tun_checks(void){
 pid_t child=fork();if(!child){setgid(1000);setuid(1000);_exit(open("/dev/net/tun",O_RDWR)==-1&&errno==EPERM?0:1);}
 int status=0;waitpid(child,&status,0);check("tun is root's",WIFEXITED(status)&&WEXITSTATUS(status)==0);
 /* tailscaled marks its own sockets so its policy rules route them past the TUN; without rules the mark is only kept. */
 int marked=socket(AF_INET,SOCK_DGRAM,0),mark=0x80000,mark_read=0;socklen_t mark_size=sizeof mark_read;
 check("SO_MARK is kept",setsockopt(marked,SOL_SOCKET,SO_MARK,&mark,sizeof mark)==0&&getsockopt(marked,SOL_SOCKET,SO_MARK,&mark_read,&mark_size)==0&&mark_read==mark);
 child=fork();if(!child){setgid(1000);setuid(1000);_exit(setsockopt(marked,SOL_SOCKET,SO_MARK,&mark,sizeof mark)==-1&&errno==EPERM?0:1);}
 waitpid(child,&status,0);check("SO_MARK is root's",WIFEXITED(status)&&WEXITSTATUS(status)==0);close(marked);
 int fd=open("/dev/net/tun",O_RDWR|O_CLOEXEC);check("tun opens",fd>=0);if(fd<0)return;
 struct ifreq ifr={0};unsigned char buffer[2048];
 check("tun unattached has no name",ioctl(fd,TUNGETIFF,&ifr)==-1&&errno==EBADFD);
 check("tun unattached can't be read",read(fd,buffer,sizeof buffer)==-1&&errno==EBADFD);
 struct pollfd p={fd,POLLIN|POLLOUT,0};check("tun unattached polls as an error",poll(&p,1,0)==1&&p.revents==POLLERR);
 strcpy(ifr.ifr_name,"probe%d");ifr.ifr_flags=IFF_TAP|IFF_NO_PI;check("tun refuses TAP",ioctl(fd,TUNSETIFF,&ifr)==-1&&errno==EINVAL);
 ifr.ifr_flags=IFF_TUN|IFF_NO_PI|IFF_MULTI_QUEUE;check("tun refuses multiqueue",ioctl(fd,TUNSETIFF,&ifr)==-1&&errno==EINVAL);
 strcpy(ifr.ifr_name,"Bad!");ifr.ifr_flags=IFF_TUN|IFF_NO_PI;check("tun refuses a bad name",ioctl(fd,TUNSETIFF,&ifr)==-1&&errno==EINVAL);
 /* As wireguard-go asks: a virtio-net header before each packet, with TCP's offloads and not UDP's. */
 strcpy(ifr.ifr_name,"probe%d");ifr.ifr_flags=IFF_TUN|IFF_NO_PI|IFF_VNET_HDR;
 int made=ioctl(fd,TUNSETIFF,&ifr);
 if(made==-1&&errno==ENODEV){puts("unix: tun link checks skipped: netd makes no links (ONET 4)");close(fd);return;}
 check("TUNSETIFF makes a link",made==0&&!strcmp(ifr.ifr_name,"probe0"));if(made)return;
 memset(&ifr,0,sizeof ifr);
 check("TUNGETIFF names it, with virtio headers",ioctl(fd,TUNGETIFF,&ifr)==0&&!strcmp(ifr.ifr_name,"probe0")&&ifr.ifr_flags==(IFF_TUN|IFF_NO_PI|IFF_VNET_HDR));
 /* TUN_F_USO4 and TUN_F_USO6 are 0x20 and 0x40. */
 check("TUNSETOFFLOAD refuses UDP's",ioctl(fd,TUNSETOFFLOAD,TUN_F_CSUM|TUN_F_TSO4|TUN_F_TSO6|0x20|0x40)==-1&&errno==EINVAL);
 check("TUNSETOFFLOAD takes TCP's",ioctl(fd,TUNSETOFFLOAD,TUN_F_CSUM|TUN_F_TSO4|TUN_F_TSO6)==0);
 check("a second TUNSETIFF is refused",ioctl(fd,TUNSETIFF,&ifr)==-1&&errno==EINVAL);
 int other=open("/dev/net/tun",O_RDWR);strcpy(ifr.ifr_name,"probe0");ifr.ifr_flags=IFF_TUN|IFF_NO_PI;
 check("a name in use is busy",other>=0&&ioctl(other,TUNSETIFF,&ifr)==-1&&errno==EBUSY);close(other);
 int inet=socket(AF_INET,SOCK_DGRAM|SOCK_CLOEXEC,0);memset(&ifr,0,sizeof ifr);strcpy(ifr.ifr_name,"probe0");
 check("SIOCGIFINDEX",ioctl(inet,SIOCGIFINDEX,&ifr)==0&&ifr.ifr_ifindex>=4&&ifr.ifr_ifindex<=7);int index=ifr.ifr_ifindex;
 check("SIOCGIFMTU",ioctl(inet,SIOCGIFMTU,&ifr)==0&&ifr.ifr_mtu==1280);
 ifr.ifr_mtu=1280;check("SIOCSIFMTU to the same",ioctl(inet,SIOCSIFMTU,&ifr)==0);
 check("SIOCGIFFLAGS: down, point-to-point",ioctl(inet,SIOCGIFFLAGS,&ifr)==0&&!(ifr.ifr_flags&IFF_UP)&&(ifr.ifr_flags&IFF_POINTOPOINT));
 check("SIOCGIFNAME",(ifr.ifr_ifindex=index,ioctl(inet,SIOCGIFNAME,&ifr)==0&&!strcmp(ifr.ifr_name,"probe0")));
 int listener=socket(AF_NETLINK,SOCK_RAW|SOCK_CLOEXEC,NETLINK_ROUTE);
 struct sockaddr_nl groups={.nl_family=AF_NETLINK,.nl_groups=RTMGRP_LINK|RTMGRP_IPV4_IFADDR|RTMGRP_IPV4_ROUTE|RTMGRP_IPV6_IFADDR};
 check("netlink listens for changes",listener>=0&&bind(listener,(struct sockaddr*)&groups,sizeof groups)==0);
 int s=socket(AF_NETLINK,SOCK_RAW|SOCK_CLOEXEC,NETLINK_ROUTE);
 check("tun writes wait for the link to be up",write(fd,"",0)==-1&&errno==EIO);
 fcntl(fd,F_SETFL,O_NONBLOCK);check("tun nonblocking read",read(fd,buffer,sizeof buffer)==-1&&errno==EAGAIN);
 struct rtnl_request r;struct ifinfomsg link={.ifi_index=index,.ifi_flags=IFF_UP,.ifi_change=IFF_UP};
 rtnl_start(&r,RTM_NEWLINK,0,&link,sizeof link);check("RTM_NEWLINK sets it up",rtnl_ack(s,&r)==0);
 check("its listener hears it",rtnl_notice(listener,RTM_NEWLINK,index));
 check("an empty write says up",write(fd,"",0)==-1&&errno==EINVAL);
 const unsigned char here[4]={10,77,0,1},peer[4]={10,77,0,2},far[4]={10,78,1,2},net78[4]={10,78,0,0};
 struct ifaddrmsg address={.ifa_family=AF_INET,.ifa_prefixlen=24,.ifa_index=index};
 rtnl_start(&r,RTM_NEWADDR,NLM_F_CREATE|NLM_F_REPLACE,&address,sizeof address);rtnl_attr(&r,IFA_LOCAL,here,4);rtnl_attr(&r,IFA_ADDRESS,here,4);
 check("RTM_NEWADDR",rtnl_ack(s,&r)==0);check("RTM_NEWADDR is heard",rtnl_notice(listener,RTM_NEWADDR,-1));
 check("the address is listed",rtnl_dump_has(s,RTM_GETADDR,RTM_NEWADDR,here,4)==1);
 struct rtmsg route={.rtm_family=AF_INET,.rtm_dst_len=16,.rtm_table=RT_TABLE_MAIN,.rtm_protocol=RTPROT_BOOT,.rtm_type=RTN_UNICAST};
 rtnl_start(&r,RTM_NEWROUTE,NLM_F_CREATE|NLM_F_REPLACE,&route,sizeof route);rtnl_attr(&r,RTA_DST,net78,4);rtnl_attr(&r,RTA_OIF,&index,4);
 struct rtnl_request added=r;
 check("RTM_NEWROUTE",rtnl_ack(s,&r)==0);check("RTM_NEWROUTE is heard",rtnl_notice(listener,RTM_NEWROUTE,-1));
 check("the route is listed",rtnl_dump_has(s,RTM_GETROUTE,RTM_NEWROUTE,net78,4)==1);
 struct rtmsg everything={.rtm_family=AF_INET,.rtm_table=RT_TABLE_MAIN,.rtm_type=RTN_UNICAST};
 rtnl_start(&r,RTM_NEWROUTE,NLM_F_CREATE|NLM_F_REPLACE,&everything,sizeof everything);rtnl_attr(&r,RTA_OIF,&index,4);
 check("no default route through it",rtnl_ack(s,&r)==EOPNOTSUPP);
 rtnl_start(&r,RTM_GETRULE,NLM_F_DUMP,&everything,sizeof everything);check("no policy rules",rtnl_ack(s,&r)==EOPNOTSUPP);
 /* Out: a datagram to the routed prefix comes out of the TUN file as one IPv4 packet, after a header of no GSO type. */
 int udp=socket(AF_INET,SOCK_DGRAM,0);struct sockaddr_in to={.sin_family=AF_INET,.sin_port=htons(9)};memcpy(&to.sin_addr,far,4);
 int n=sendto(udp,"tun-out",7,0,(struct sockaddr*)&to,sizeof to)==7?tun_read(fd,buffer,sizeof buffer):-1;
 unsigned char *b=buffer+10;
 check("a routed datagram leaves through the TUN",n==10+20+8+7&&buffer[1]==0&&b[0]==0x45&&b[9]==17&&!memcmp(b+16,far,4)&&!memcmp(b+28,"tun-out",7));
 /* In: a datagram written to the TUN file reaches a socket, and a ping is answered back through it. */
 struct sockaddr_in at={.sin_family=AF_INET,.sin_port=htons(4000)};int in=socket(AF_INET,SOCK_DGRAM,0);
 unsigned char frame[74]={0},*packet=frame+10;ip_header(packet,17,8+6,peer,here);
 unsigned char *u=packet+20;u[0]=5000>>8;u[1]=5000&255;u[2]=4000>>8;u[3]=4000&255;u[4]=0;u[5]=14;u[6]=u[7]=0;memcpy(u+8,"tun-in",6);
 struct sockaddr_in from;socklen_t length=sizeof from;char got[16]={0};struct pollfd ready={in,POLLIN,0};
 int ok=bind(in,(struct sockaddr*)&at,sizeof at)==0&&write(fd,frame,10+20+14)==10+20+14&&poll(&ready,1,1000)==1;
 ok&=recvfrom(in,got,sizeof got,MSG_DONTWAIT,(struct sockaddr*)&from,&length)==6&&!memcmp(got,"tun-in",6)&&!memcmp(&from.sin_addr,peer,4);
 check("a written datagram reaches a socket",ok);
 int size=echo_request(packet+20,0x7a,1,"tun-ping");ip_header(packet,1,size,peer,here);
 n=write(fd,frame,10+20+size)==10+20+size?tun_read(fd,buffer,sizeof buffer):-1;
 check("a written ping is answered through the TUN",n==10+20+size&&buffer[1]==0&&b[9]==1&&b[20]==0&&!memcmp(b+12,here,4)&&!memcmp(b+16,peer,4));
 check("tun refuses what isn't IP",write(fd,"\0\0\0\0\0\0\0\0\0\0\x50\0\0\0",14)==-1&&errno==EINVAL);
 close(udp);close(in);
 added.h.nlmsg_type=RTM_DELROUTE;added.h.nlmsg_flags=NLM_F_REQUEST;added.h.nlmsg_seq=++rtnl_seq;
 check("RTM_DELROUTE",rtnl_ack(s,&added)==0&&rtnl_dump_has(s,RTM_GETROUTE,RTM_NEWROUTE,net78,4)==0);
 rtnl_start(&r,RTM_DELADDR,0,&address,sizeof address);rtnl_attr(&r,IFA_LOCAL,here,4);
 check("RTM_DELADDR",rtnl_ack(s,&r)==0&&rtnl_dump_has(s,RTM_GETADDR,RTM_NEWADDR,here,4)==0);
 close(fd);
 check("closing it removes the link",rtnl_notice(listener,RTM_DELLINK,index));
 int gone=0;for(int i=0;i<100&&!gone;i++){memset(&ifr,0,sizeof ifr);strcpy(ifr.ifr_name,"probe0");gone=ioctl(inet,SIOCGIFINDEX,&ifr)==-1&&errno==ENODEV;if(!gone)usleep(10000);}
 check("netd forgets it",gone);
 close(inet);close(s);close(listener);
}
