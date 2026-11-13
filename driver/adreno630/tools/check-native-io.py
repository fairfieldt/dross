#!/usr/bin/env python3
"""Test private C stream parsing and explicit authority denials; no GPU."""
import argparse,subprocess
from pathlib import Path
p=argparse.ArgumentParser(description=__doc__);p.add_argument('--target',type=Path,required=True);a=p.parse_args();out=a.target.resolve()
if 'target'not in out.parts:raise ValueError('task-owned target required')
out.mkdir(parents=True,exist_ok=True);source=Path(__file__).resolve().parents[1]/'mesa/denied_io.c'
test=r'''
#include <assert.h>
#include <errno.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/types.h>
#include <sys/mman.h>
extern char *dross_gpu_fgets(char*,int,FILE*);
extern ssize_t dross_gpu_getline(char**,size_t*,FILE*);
extern int dross_gpu_open(const char*,int,...);
extern int dross_gpu_ioctl(int,int,...);
extern void *dross_gpu_mmap(void*,size_t,int,int,int,off_t);
int main(void){
 FILE *f=tmpfile();assert(f);unsigned char input[]={'a','b','\n',0,'z','\n'};
 assert(fwrite(input,1,sizeof(input),f)==sizeof(input));rewind(f);
 char small[4];assert(dross_gpu_fgets(small,2,f)==small&&!strcmp(small,"a"));
 assert(dross_gpu_fgets(small,4,f)==small&&!strcmp(small,"b\n"));
 char *line=NULL;size_t capacity=0;assert(dross_gpu_getline(&line,&capacity,f)==3);
 assert(line[0]==0&&line[1]=='z'&&line[2]=='\n'&&line[3]==0);
 assert(dross_gpu_getline(&line,&capacity,f)==-1&&feof(f));fclose(f);
 f=tmpfile();assert(f);for(unsigned i=0;i<10000;i++)fputc('Q',f);fputc('\n',f);rewind(f);
 assert(dross_gpu_getline(&line,&capacity,f)==10001);assert(capacity>10001);
 for(unsigned i=0;i<10000;i++)assert(line[i]=='Q');assert(line[10000]=='\n'&&line[10001]==0);
 free(line);fclose(f);
 assert(!dross_gpu_fgets(NULL,0,NULL)&&errno==EINVAL);
 assert(dross_gpu_open("/dev/dri/renderD128",0)==-1&&errno==EACCES);
 assert(dross_gpu_ioctl(0,0,NULL)==-1&&errno==ENOTTY);
 assert(dross_gpu_mmap(NULL,4096,0,0,0,0)==MAP_FAILED&&errno==EACCES);
 puts("PASS: actual fgets/getline streams, embeddedNUL, resizing, EOF and capability denials; no GPU");
}
'''
(out/'test.c').write_text(test)
subprocess.run(['cc','-std=gnu11','-D_GNU_SOURCE','-Wall','-Wextra',source,out/'test.c','-o',out/'test'],check=True)
subprocess.run([out/'test'],check=True)
