"""Prepare unchanged id source + attributed portability patches in build output."""
from pathlib import Path
import shutil,subprocess,sys
root=Path(__file__).resolve().parent
out=Path(sys.argv[1])
if out.exists():shutil.rmtree(out)
shutil.copytree(root/'vendor/WinQuake',out)
# Apply ordinary fixes before the three remaining 64-bit string fixes.
patches=sorted((root/'patches').glob('*.patch'),key=lambda p:('64bit' in p.name,p.name))
for patch in patches:
 with patch.open('rb') as source:subprocess.run(['patch','-p0','--batch'],cwd=out,stdin=source,check=True)
def replace(file,old,new):
 p=out/file;s=p.read_text()
 if old not in s:raise ValueError(f'{file}: missing port anchor {old!r}')
 p.write_text(s.replace(old,new))
# Allocate the legacy temporary QuakeC string beside the permanent startup hunk,
# before host_hunklevel, so map changes cannot reclaim it.
replace('pr_cmds.c','static char *PF_TempStringBuffer (void)','char *PF_TempStringBuffer (void)')
replace('pr_edict.c','void PR_Init (void)\n{','void PR_Init (void)\n{\n\textern char *PF_TempStringBuffer (void);\n\tPF_TempStringBuffer ();')
# Use standard POSIX declarations and an explicit bind address. Local singleplayer
# defaults to loopback; -ip can name a machine's tailnet address for remote play.
replace('net_udp.c','extern int gethostname (char *, int);\nextern int close (int);','#include <unistd.h>\n#include <arpa/inet.h>')
replace('net_udp.c','static unsigned long myAddr;','static unsigned long myAddr;\nstatic in_addr_t bindAddr;')
replace('net_udp.c','\tgethostname(buff, MAXHOSTNAMELEN);\n\tlocal = gethostbyname(buff);\n\tmyAddr = *(int *)local->h_addr_list[0];','''\tgethostname(buff, MAXHOSTNAMELEN);
    {
        int argument = COM_CheckParm("-ip");
        const char *address = argument && argument + 1 < com_argc ? com_argv[argument + 1] : "127.0.0.1";
        bindAddr = inet_addr(address);
        if (bindAddr == INADDR_NONE) Sys_Error("invalid -ip address");
        myAddr = bindAddr;
    }''')
replace('net_udp.c','address.sin_addr.s_addr = INADDR_ANY;','address.sin_addr.s_addr = bindAddr;')
# Keep the real engine main loop, with native lifecycle hooks and line-buffered logs.
replace('sys_linux.c','#include "quakedef.h"','#include "quakedef.h"\nextern void oscar_server_prepare(void);\nextern int oscar_server_stop_requested(void);\nextern int oscar_server_take_restart(void);\nextern void oscar_server_ready(int,const char *);')
replace('sys_linux.c','int main (int c, char **v)','int oscar_quake_server_main (int c, char **v)')
replace('sys_linux.c','\tmemset(&parms, 0, sizeof(parms));','\toscar_server_prepare();\n\tmemset(&parms, 0, sizeof(parms));')
replace('sys_linux.c','\tparms.memsize = 8*1024*1024;','\tparms.memsize = 64*1024*1024;')
replace('sys_linux.c','    while (1)\n    {','''    while (1)
    {
        if (oscar_server_stop_requested()) { Host_Shutdown(); return 0; }
        if (oscar_server_take_restart()) Cbuf_AddText("map start\\n");''')
replace('sys_linux.c','        Host_Frame (time);','        Host_Frame (time);\n        if (sv.active) oscar_server_ready(net_hostport, sv.name);')
# Sleep 1 ms between dedicated tick checks. Five's whole-client rates improved
# from 4.01–4.09 to 7.58–7.84 frames/s; GPU clocks were not sampled.
# results/continuing-work-20261107/five-server-wait-20261108/RESULT.md
replace('sys_linux.c', '\t\t\t\tusleep(1);', '\t\t\t\tusleep(1000);')
# A new-game ACK must follow the actual map command, not merely a frame call
# which Host_FilterTime can skip. This hook runs on the engine thread after
# SV_SpawnServer succeeded; the request state excludes initial map startup.
replace('host_cmd.c', '\tif (!sv.active)\n\t\treturn;\n\t\n\tif (cls.state != ca_dedicated)', '''\tif (!sv.active)
\t\treturn;
    {
        extern int oscar_server_complete_restart(void);
        extern void oscar_server_restarted(void);
        if (!strcmp(name,"start") && oscar_server_complete_restart()) oscar_server_restarted();
    }
\tif (cls.state != ca_dedicated)''')
# A null keyboard is deliberate; this executable is a dedicated server only.
with (out/'sys_linux.c').open('a') as stream:stream.write('\nvoid Sys_SendKeyEvents(void) {}\n')

# Keep release binaries reproducible; the pinned source revision is in provenance.
replace('host.c','Con_Printf ("Exe: "__TIME__" "__DATE__"\\n");','Con_Printf ("Original Quake dedicated server\\n");')
for path in out.glob('*.c'):
    source = path.read_text()
    path.write_text(source.replace('__DATE__', '"pinned source"').replace('__TIME__', '""'))
# Report the failing POSIX operation instead of losing errno behind the generic
# UDP_Init error. These diagnostics only execute on socket setup failure.
replace('net_udp.c', '\tif ((newsocket = socket (PF_INET, SOCK_DGRAM, IPPROTO_UDP)) == -1)\n\t\treturn -1;', '\tif ((newsocket = socket (PF_INET, SOCK_DGRAM, IPPROTO_UDP)) == -1) { perror("Quake UDP socket"); return -1; }')
replace('net_udp.c', '\tif (ioctl (newsocket, FIONBIO, (char *)&_true) == -1)\n\t\tgoto ErrorReturn;', '\tif (ioctl (newsocket, FIONBIO, (char *)&_true) == -1) { perror("Quake UDP nonblocking"); goto ErrorReturn; }')
replace('net_udp.c', '\tif( bind (newsocket, (void *)&address, sizeof(address)) == -1)\n\t\tgoto ErrorReturn;', '\tif( bind (newsocket, (void *)&address, sizeof(address)) == -1) { perror("Quake UDP bind"); goto ErrorReturn; }')
# Netstack3 publishes socket readability directly. Poll is sufficient for the
# original engine's boolean readiness question; no byte-count ioctl is needed.
replace('net_udp.c', '#include <sys/ioctl.h>', '#include <sys/ioctl.h>\n#include <poll.h>')
replace('net_udp.c', '''\tunsigned long\tavailable;

\tif (net_acceptsocket == -1)
\t\treturn -1;

\tif (ioctl (net_acceptsocket, FIONREAD, &available) == -1)
\t\tSys_Error ("UDP: ioctlsocket (FIONREAD) failed\\n");
\tif (available)
\t\treturn net_acceptsocket;
\treturn -1;''', '''    struct pollfd descriptor = {net_acceptsocket, POLLIN, 0};
    int result;
    if (net_acceptsocket == -1) return -1;
    result = poll(&descriptor, 1, 0);
    if (result < 0) {
        if (errno == EINTR) return -1;
        perror("Quake UDP readiness poll");
        Sys_Error("UDP readiness poll failed\\n");
    }
    return result > 0 && (descriptor.revents & POLLIN) ? net_acceptsocket : -1;''')
