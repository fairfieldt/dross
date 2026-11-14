/* getsockopt(TCP_INFO) as iperf3 uses it, over loopback, included by main.c. musl's struct tcp_info ends at
   tcpi_snd_wnd, the 232 bytes unixd fills. */
#include <netinet/tcp.h>
_Static_assert(sizeof(struct tcp_info)==232,"musl's struct tcp_info is the 232 bytes through tcpi_snd_wnd");

static int tcp_info_of(int s,struct tcp_info *info,socklen_t *length){
 memset(info,0,sizeof *info);*length=sizeof *info;return getsockopt(s,IPPROTO_TCP,TCP_INFO,info,length);
}
static void tcp_info_checks(void){
 int l=socket(AF_INET,SOCK_STREAM,0),c=socket(AF_INET,SOCK_STREAM,0);
 struct sockaddr_in lo={.sin_family=AF_INET,.sin_port=htons(2348),.sin_addr={.s_addr=htonl(INADDR_LOOPBACK)}};
 struct tcp_info info;socklen_t length;
 check("TCP_INFO before connect is TCP_CLOSE",tcp_info_of(c,&info,&length)==0&&length==sizeof info&&info.tcpi_state==7);
 int good=bind(l,(struct sockaddr*)&lo,sizeof lo)==0&&listen(l,4)==0;
 check("TCP_INFO on a listener is TCP_LISTEN",good&&tcp_info_of(l,&info,&length)==0&&info.tcpi_state==10);
 good&=connect(c,(struct sockaddr*)&lo,sizeof lo)==0;
 int a=good?accept(l,0,0):-1;
 static char data[16384],got[sizeof data];
 for(size_t i=0;i<sizeof data;i++)data[i]=(char)(i*7);
 size_t sent=0,read_back=0;
 while(a>=0&&sent<sizeof data){ssize_t n=write(c,data+sent,sizeof data-sent);if(n<=0)break;sent+=n;}
 while(a>=0&&read_back<sent){ssize_t n=read(a,got+read_back,sent-read_back);if(n<=0)break;read_back+=n;}
 check("TCP_INFO setup: data over loopback",a>=0&&read_back==sizeof data&&!memcmp(data,got,sizeof data));
 /* Acked once an RTT sample exists; give it a second. */
 int ok=0;
 for(int i=0;i<100;i++){ok=tcp_info_of(c,&info,&length)==0;if(!ok||info.tcpi_rtt>0)break;usleep(10000);}
 printf("unix: TCP_INFO loopback: state %u ca_state %u rtt %u us rttvar %u us rto %u us snd_mss %u rcv_mss %u snd_cwnd %u"
        " ssthresh %u total_retrans %u segs_out %u segs_in %u length %u\n",info.tcpi_state,info.tcpi_ca_state,
        info.tcpi_rtt,info.tcpi_rttvar,info.tcpi_rto,info.tcpi_snd_mss,info.tcpi_rcv_mss,info.tcpi_snd_cwnd,
        info.tcpi_snd_ssthresh,info.tcpi_total_retrans,info.tcpi_segs_out,info.tcpi_segs_in,(unsigned)length);
 check("TCP_INFO length is the whole struct",ok&&length==sizeof info);
 check("TCP_INFO state is TCP_ESTABLISHED",ok&&info.tcpi_state==1);
 check("TCP_INFO snd_mss and rcv_mss",ok&&info.tcpi_snd_mss>0&&info.tcpi_rcv_mss>0);
 check("TCP_INFO rtt after the data is acked",ok&&info.tcpi_rtt>0&&info.tcpi_rto>=info.tcpi_rtt);
 check("TCP_INFO cwnd in segments",ok&&info.tcpi_snd_cwnd>0&&info.tcpi_snd_cwnd<100000);
 check("TCP_INFO segment counts",ok&&info.tcpi_segs_out>=2&&info.tcpi_segs_in>=2);
 check("TCP_INFO on the accepted end",a>=0&&tcp_info_of(a,&info,&length)==0&&info.tcpi_state==1&&info.tcpi_segs_in>=2);
 /* A short length gets the start of the struct and says how much. */
 unsigned char raw[sizeof(struct tcp_info)+8];memset(raw,0xa5,sizeof raw);length=6;
 ok=getsockopt(c,IPPROTO_TCP,TCP_INFO,raw,&length)==0&&length==6&&raw[0]==1;
 for(size_t i=6;i<sizeof raw;i++)ok&=raw[i]==0xa5;
 check("TCP_INFO short length is a truncated copy",ok);
 memset(raw,0xa5,sizeof raw);length=sizeof raw;
 check("TCP_INFO longer length gets 232",getsockopt(c,IPPROTO_TCP,TCP_INFO,raw,&length)==0&&length==232&&raw[232]==0xa5);
 length=(socklen_t)-1;
 check("TCP_INFO negative length is EINVAL",getsockopt(c,IPPROTO_TCP,TCP_INFO,raw,&length)==-1&&errno==EINVAL);
 int u=socket(AF_INET,SOCK_DGRAM,0);
 check("TCP_INFO on UDP is ENOPROTOOPT",u>=0&&tcp_info_of(u,&info,&length)==-1&&errno==ENOPROTOOPT);
 if(u>=0)close(u);if(a>=0)close(a);close(c);close(l);
}
