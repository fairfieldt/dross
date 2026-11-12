#!/usr/bin/env python3
"""Compile and execute the native RTC helper against real libfdt/J413 DTB and injected transport.

No device is opened. Injected counter/offset values test arithmetic and topology/error handling,
not physical clock accuracy, SMC firmware or SPMI execution.
"""
import argparse
import hashlib
import json
from pathlib import Path
import subprocess
from m1n1_rtc import RTC_C, SMC_C, FINISH_C

ROOT=Path(__file__).resolve().parents[3]


def main():
    p=argparse.ArgumentParser(description=__doc__);p.add_argument('--tools',type=Path,required=True);p.add_argument('--work',type=Path,required=True);p.add_argument('--evidence',type=Path,required=True);a=p.parse_args()
    work=a.work.resolve();tools=a.tools.resolve()
    if not work.is_relative_to(ROOT/'target') or work.exists() or not tools.is_relative_to(ROOT/'dross/target'):raise ValueError('owned paths required')
    work.mkdir(parents=True);a.evidence.mkdir(parents=True,exist_ok=False)
    (work/'smc.h').write_text('typedef struct smc_dev {int unused;} smc_dev_t;\nsmc_dev_t *smc_init(void);\nint smc_finish_dross_rtc(smc_dev_t*);\nint smc_read_dross_rtc(smc_dev_t*,u8[6]);\n')
    (work/'spmi.h').write_text('typedef struct spmi_dev {int unused;} spmi_dev_t;\nspmi_dev_t *spmi_init(const char*);\nvoid spmi_shutdown(spmi_dev_t*);\nint spmi_ext_read_long(spmi_dev_t*,u8,u16,u8*,size_t);\n')
    prefix=r'''
#include <stdint.h>
#include <stddef.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <assert.h>
#include "libfdt.h"
typedef uint8_t u8;typedef uint16_t u16;typedef unsigned long u64;
static void *dt;static void *adt;static int chip_id=0x8112;
#define T8112 0x8112
static const char *adt_get_name(void *tree,int node){(void)tree;return node==0?"other":"nub-spmi1";}
static int adt_path_offset(void *tree,const char *path){(void)tree;assert(!strcmp(path,"/arm-io"));return 0;}
static int adt_path_offset_trace(void *tree,const char *path,int *trace){(void)tree;*trace=!strcmp(path,"/arm-io/nub-spmi1");return 0;}
static int adt_get_reg(void *tree,int *trace,const char *name,int index,u64 *base,void *size){(void)tree;(void)size;assert(!strcmp(name,"reg")&&!index);*base=*trace?0x23d714000:0;return 0;}
#define ADT_FOREACH_CHILD(tree,child) for(child=0;child<2;child++)
'''
    suffix=r'''
static int reads,fail_smc,change_offset;static u8 counter[6],offset[6];
static smc_dev_t smc;static spmi_dev_t spmi;
smc_dev_t *smc_init(void){return &smc;}
int smc_finish_dross_rtc(smc_dev_t *p){assert(p==&smc);return 0;}
int smc_read_dross_rtc(smc_dev_t *p,u8 out[6]){assert(p==&smc);memcpy(out,counter,6);return fail_smc;}
spmi_dev_t *spmi_init(const char *path){assert(!strcmp(path,"/arm-io/nub-spmi1"));return &spmi;}
void spmi_shutdown(spmi_dev_t *p){assert(p==&spmi);}
int spmi_ext_read_long(spmi_dev_t *p,u8 slave,u16 reg,u8 *out,size_t size){assert(p==&spmi&&slave==0xe&&reg==0xf900&&size==6);memcpy(out,offset,6);if(change_offset&&reads)out[0]^=1;reads++;return 0;}
static void le48(u8 out[6],u64 n){for(int i=0;i<6;i++)out[i]=n>>(i*8);}
static unsigned char original[65536],buffer[196608];
static void reset(void){assert(!fdt_open_into(original,buffer,sizeof(buffer)));dt=buffer;reads=fail_smc=change_offset=0;}
int main(int argc,char **argv){
    assert(argc==2);FILE *f=fopen(argv[1],"rb");assert(f);size_t n=fread(original,1,sizeof(original),f);fclose(f);assert(n>40&&!fdt_check_header(original));
    u64 epoch;u8 ctr[6],off[6];
    le48(ctr,1700000000ULL*32768-1024);le48(off,1024);assert(!dross_rtc_seconds(ctr,off,&epoch)&&epoch==1700000000);
    memset(ctr,0,6);memset(off,0,6);assert(dross_rtc_seconds(ctr,off,&epoch));
    le48(ctr,1ULL<<47);assert(dross_rtc_seconds(ctr,off,&epoch));
    le48(ctr,(1ULL<<48)-32768);le48(off,65536);assert(!dross_rtc_seconds(ctr,off,&epoch)&&epoch==1);
    le48(counter,1700000000ULL*32768-1024);le48(offset,1024);
    reset();assert(!dt_set_dross_rtc());int chosen=fdt_path_offset(dt,"/chosen"),len;const fdt64_t *value=fdt_getprop(dt,chosen,"dross,boot-epoch",&len);assert(value&&len==8&&fdt64_to_cpu(*value)==1700000000);assert(reads==2);
    assert(!strcmp(fdt_getprop(dt,chosen,"dross,boot-epoch-source",NULL),"smc-clkm-pmic-offset"));
    reset();fail_smc=1;assert(dt_set_dross_rtc());assert(!fdt_getprop(dt,fdt_path_offset(dt,"/chosen"),"dross,boot-epoch",NULL));
    reset();change_offset=1;assert(dt_set_dross_rtc());
    reset();int rtc=fdt_node_offset_by_compatible(dt,-1,"apple,smc-rtc");const fdt32_t *cell=fdt_getprop(dt,rtc,"nvmem-cells",&len);int node=fdt_node_offset_by_phandle(dt,fdt32_to_cpu(*cell));fdt32_t bad[2]={cpu_to_fdt32(0xf900),cpu_to_fdt32(7)};assert(!fdt_setprop(dt,node,"reg",bad,sizeof(bad)));assert(dt_set_dross_rtc()&&reads==0);
    reset();assert(!fdt_setprop_u64(dt,fdt_path_offset(dt,"/chosen"),"dross,boot-epoch",123));assert(!dt_set_dross_rtc()&&reads==0);
    puts("native RTC: real J413 FDT topology, fresh counter+offset, sign/wrap, unavailable/changed offset and explicit proxy epoch PASS");return 0;
}
'''
    source=tools/'vendor/m1n1/src/libfdt'
    harness=work/'rtc.c';harness.write_text(prefix+RTC_C+suffix)
    binary=work/'rtc'
    command=['cc','-include','stdlib.h','-std=gnu11','-Wall','-Wextra','-Werror','-I'+str(source),'-I'+str(work),str(harness),*[str(p) for p in sorted(source.glob('*.c'))],'-o',str(binary)]
    # Real pinned libfdt may contain warnings outside the new helper; retain all diagnostics.
    with (a.evidence/'compile.log').open('wb') as log:subprocess.run(command,stdout=log,stderr=subprocess.STDOUT,check=True)
    result=subprocess.run([binary,tools/'t8112-j413.dtb'],capture_output=True,text=True)
    (a.evidence/'rtc.log').write_text(result.stdout+result.stderr);result.check_returncode()
    # Execute the actual fixed-key SMC helper separately with exact reply shapes.
    smc_harness=r'''
#include <stdint.h>
#include <string.h>
#include <assert.h>
typedef uint8_t u8;typedef unsigned long u64;
#define SMC_MSG_TYPE 255ULL
#define SMC_WRITE_KEY_SIZE (255ULL<<16)
#define SMC_WRITE_KEY_KEY (0xffffffffULL<<32)
#define SMC_RESULT_SIZE (65535ULL<<16)
#define FIELD_PREP(mask,value) (((u64)(value)<<__builtin_ctzll(mask))&(mask))
#define FIELD_GET(mask,value) (((value)&(mask))>>__builtin_ctzll(mask))
#define SMC_READ_KEY 0x10
struct smc_dev {u8 msgid;u64 ret[16];void *shmem;};typedef struct smc_dev smc_dev_t;
static int status;static u64 reply;
static int smc_cmd(smc_dev_t *s,u64 message){assert(message==0x434c4b4d00060010ULL);s->ret[s->msgid++&15]=reply;return status;}
'''+SMC_C+r'''
int main(void){u8 bytes[6]={1,2,3,4,5,6},out[6];smc_dev_t s={.msgid=15,.shmem=bytes};reply=6ULL<<16;assert(!smc_read_dross_rtc(&s,out)&&!memcmp(bytes,out,6));reply=5ULL<<16;assert(smc_read_dross_rtc(&s,out));reply=6ULL<<16;status=1;assert(smc_read_dross_rtc(&s,out));return 0;}
'''
    (work/'smc.c').write_text(smc_harness)
    subprocess.run(['cc','-Wall','-Wextra','-Werror',work/'smc.c','-o',work/'smc'],check=True)
    subprocess.run([work/'smc'],check=True)
    (a.evidence/'manifest.json').write_text(json.dumps(dict(helper_sha256=hashlib.sha256(RTC_C.encode()).hexdigest(),dtb_sha256=hashlib.sha256((tools/'t8112-j413.dtb').read_bytes()).hexdigest(),checks=['real FDT/native RTC function','fixed CLKM SMC helper exact command/length/failure'],scope='Injected CPU checks; no hardware clock accuracy or transport qualification'),indent=2)+'\n')

if __name__=='__main__':main()
