/* CPU-only fixture using actual Mesa packing helpers. Never submits GPU work. */
#include "asahi/lib/agx_usc.h"
#include "libagx_shaders.h"
#include <errno.h>
#include <inttypes.h>
#include <stdio.h>
#include <stdlib.h>

static int save(const char *directory, const char *name, const void *data, size_t size)
{
    char path[4096];
    int count=snprintf(path,sizeof(path),"%s/%s",directory,name);
    if (count<0 || (size_t)count>=sizeof(path)) return -1;
    FILE *f=fopen(path,"wb"); if (!f) return -1;
    int ok=fwrite(data,1,size,f)==size;
    return fclose(f)==0 && ok ? 0 : -1;
}
static uint64_t number(const char *text)
{
    errno=0; char *end; uint64_t value=strtoull(text,&end,0);
    if (errno || !*text || *end) { fputs("invalid integer\n",stderr); exit(2); }
    return value;
}
static void hex(const void *data,size_t size)
{ const uint8_t *p=data; for(size_t i=0;i<size;++i) printf("%02x",p[i]); }

int main(int argc,char **argv)
{
    if (argc!=11) {
        fprintf(stderr,"usage: %s blob.bin output-directory USC-base shader-VA pipeline-VA args-VA output-VA CDM-VA value g14g\n",argv[0]);
        return 2;
    }
    uint64_t base=number(argv[3]),shader=number(argv[4]),pipeline=number(argv[5]);
    uint64_t args_address=number(argv[6]),output=number(argv[7]),cdm_address=number(argv[8]);
    uint64_t value=number(argv[9]);
    /* The final token explicitly selects the proven no-atomics G14G recipe. */
    if (strcmp(argv[10],"g14g") || value>UINT32_MAX || shader<base || pipeline<base
        || shader-base>UINT32_MAX-128 || pipeline-base>UINT32_MAX-1024
        || (shader&127) || (pipeline&63) || (args_address&7) || (output&3)
        || (cdm_address&3) || output>UINT64_MAX-128 || cdm_address>UINT64_MAX-1024) return 2;
    static_assert(sizeof(struct agx_precompiled_kernel_info)==44);
    static_assert(sizeof(struct libagx_fill_args)==12);
    uint8_t blob[80]; FILE *f=fopen(argv[1],"rb");
    if (!f) return 2;
    int size_ok=fread(blob,1,sizeof(blob),f)==sizeof(blob) && fgetc(f)==EOF;
    fclose(f); if (!size_ok) return 2;
    struct agx_precompiled_kernel_info info; memcpy(&info,blob,sizeof(info));
    if (info.preamble_offset || info.main_offset || info.main_size!=36 || info.binary_size!=36
        || info.rodata.offset || info.rodata.base_uniform || info.rodata.size_16
        || info.nr_gprs!=4 || info.nr_preamble_gprs || info.push_count!=6
        || info.workgroup_size[0]!=32 || info.workgroup_size[1]!=1 || info.workgroup_size[2]!=1
        || info.local_size || info.imageblock_stride || info.uses_txf) return 2;
    const uint32_t endian=1; if (*(const uint8_t *)&endian!=1) return 2;
    struct libagx_fill_args args={.address=output,.value=(uint32_t)value};

    /* agx_bg_eot.c::agx_get_precompiled_locked, with no rodata/sampler/preamble. */
    struct agx_shader s={0};
    s.workgroup=agx_workgroup(32,1,1);
    agx_pack(&s.launch,CDM_LAUNCH_WORD_0,cfg) {
        cfg.texture_state_register_count=8;
        cfg.sampler_state_register_count=1;
        cfg.uniform_register_count=info.push_count;
        cfg.preshader_register_count=info.nr_preamble_gprs;
    }
    struct agx_usc_builder b=agx_usc_builder(s.usc.data,sizeof(s.usc.data));
    agx_usc_immediates(&b,&info.rodata,shader);
    agx_usc_shared(&b,info.local_size,info.imageblock_stride,0);
    agx_usc_pack(&b,SHADER,cfg) { cfg.code=shader-base+info.main_offset; cfg.unk_2=3; }
    agx_usc_pack(&b,REGISTERS,cfg) { cfg.register_count=info.nr_gprs; cfg.spill_size=0; }
    agx_usc_pack(&b,NO_PRESHADER,cfg) ;
    s.usc.size=b.head-s.usc.data;
    uint32_t usc[256]={0};
    agx_usc_words_precomp(usc,&s,args_address,sizeof(args));
    size_t usc_size=AGX_USC_UNIFORM_LENGTH+s.usc.size;

    /* hk_cmd_dispatch.c launch+barrier, then hk_cmd_buffer.c stream end. */
    uint32_t cdm[256]={0};
    uint32_t *end=agx_cdm_launch(cdm,AGX_CHIP_G14G,agx_1d(32),s.workgroup,s.launch,(uint32_t)(pipeline-base));
    end=agx_cdm_barrier(end,AGX_CHIP_G14G);
    end=agx_cdm_terminate(end);
    size_t cdm_size=(uint8_t *)end-(uint8_t *)cdm;
    if (save(argv[2],"shader.bin",blob+sizeof(info),info.binary_size)
        || save(argv[2],"args.bin",&args,sizeof(args)) || save(argv[2],"usc.bin",usc,usc_size)
        || save(argv[2],"cdm.bin",cdm,cdm_size)) return 2;
    printf("{\"shader_bytes\":%u,\"args_bytes\":%zu,\"usc_bytes\":%zu,\"cdm_bytes\":%zu,"
           "\"cdm_start\":\"0x%"PRIx64"\",\"cdm_end_exclusive\":\"0x%"PRIx64"\","
           "\"output_bytes\":128,\"output_words\":32,\"pattern\":\"0x%08x\",\"usc_hex\":\"",
           info.binary_size,sizeof(args),usc_size,cdm_size,cdm_address,cdm_address+cdm_size,(uint32_t)value);
    hex(usc,usc_size); printf("\",\"cdm_hex\":\""); hex(cdm,cdm_size); puts("\"}");
    return 0;
}
