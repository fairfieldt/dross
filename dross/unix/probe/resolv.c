// /proc/net/resolv.conf: netd's default DNS server as resolv.conf says it, which images link /etc/resolv.conf to.
// Here netd's server is 127.0.0.1 on port 53053, which resolv.conf can't express, so netd answers with none: the file
// is its header and no nameserver line, and never the "doesn't say" line that would mean netd didn't answer at all.
static void resolv_conf_checks(void){
 char b[512]={0};int f=open("/proc/net/resolv.conf",O_RDONLY);int n=f>=0?(int)read(f,b,sizeof b-1):-1;if(f>=0)close(f);
 check("/proc/net/resolv.conf reads",n>0&&strncmp(b,"# netd's DNS server now",23)==0);
 check("/proc/net/resolv.conf: netd answered, no server off port 53",n>0&&!strstr(b,"doesn't say")&&!strstr(b,"nameserver"));
 printf("unix: /proc/net/resolv.conf: %s",n>0?b:"(unreadable)\n");
}
