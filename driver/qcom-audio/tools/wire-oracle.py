#!/usr/bin/env python3
"""Compare emitted Rust bytes against original R11 packed C definitions.

Run with --reference PATH/reference/r11 --build TASK_TARGET_DIR. The source
commit/hash manifest lives in primary results/.../audio/r11-reference.json.
No hardware is accessed. Generated C and binaries remain in --build.
"""
import argparse,pathlib,re,subprocess,json,hashlib
p=argparse.ArgumentParser();p.add_argument('--reference',type=pathlib.Path,required=True);p.add_argument('--build',type=pathlib.Path,required=True);a=p.parse_args()
root=pathlib.Path(__file__).resolve().parents[3]
a.build.mkdir(parents=True,exist_ok=True)
if (a.reference/'include/ipc/apr.h').exists():
 h=(a.reference/'include/ipc/apr.h').read_text();f=(a.reference/'include/dsp/apr_audio-v2.h').read_text()
else:
 h=(a.reference/'include/linux/soc/qcom/apr.h').read_text();f=(a.reference/'sound/soc/qcom/qdsp6/q6afe.c').read_text()
def definition(text,name):
 m=re.search(r'(?m)^struct '+re.escape(name)+r'\s*\{.*?\}\s*(?:__packed)?;',text,re.S)
 if not m:raise RuntimeError(name+' absent')
 return m[0]
names=['afe_port_cmd_set_param_v2','afe_port_param_data_v2','afe_param_id_i2s_cfg']
src='''#include <stdint.h>
#include <stdio.h>
#include <stddef.h>
typedef uint16_t u16; typedef uint32_t u32;
#define __packed __attribute__((packed))
'''+definition(h,'apr_hdr')+'\n'+'\n'.join(definition(f,n) for n in names)+'''
struct packet { struct apr_hdr hdr; struct afe_port_cmd_set_param_v2 param;
struct afe_port_param_data_v2 pdata; struct afe_param_id_i2s_cfg i2s; } __packed;
_Static_assert(sizeof(struct apr_hdr)==20,"APR header");
_Static_assert(sizeof(struct afe_port_cmd_set_param_v2)==16,"SET_PARAM");
_Static_assert(sizeof(struct afe_port_param_data_v2)==12,"parameter header");
_Static_assert(sizeof(struct afe_param_id_i2s_cfg)==20,"I2S config");
_Static_assert(sizeof(struct packet)==68,"packet");
_Static_assert(offsetof(struct packet,i2s.sample_rate)==60,"sample rate");
int main(void) {
struct packet p={0};
p.hdr.hdr_field=0x250;p.hdr.pkt_size=sizeof(p);p.hdr.src_svc=4;p.hdr.src_domain=5;
p.hdr.dest_svc=4;p.hdr.dest_domain=4;p.hdr.token=1;p.hdr.opcode=0x100ef;
p.param.port_id=0x1006;p.param.payload_size=32;
p.pdata.module_id=0x1020c;p.pdata.param_id=0x1020d;p.pdata.param_size=20;
p.i2s.i2s_cfg_minor_version=1;p.i2s.bit_width=16;p.i2s.channel_mode=2;
p.i2s.mono_stereo=1;p.i2s.ws_src=1;p.i2s.sample_rate=48000;
for(size_t i=0;i<sizeof(p);i++) printf("%02x",((unsigned char*)&p)[i]);puts("");return 0;
}
'''
c=a.build/'wire.c';binary=a.build/'wire-c';c.write_text(src)
subprocess.run(['cc','-std=c11','-Wall','-Wextra','-Werror',str(c),'-o',str(binary)],check=True)
cbytes=subprocess.check_output([str(binary)]).strip().decode()
rust=subprocess.check_output(['cargo','run','--quiet','--manifest-path',str(root/'driver/Cargo.toml'),'-p','qcom-audio','--example','wire_dump','--target-dir',str(a.build/'cargo')]).strip().decode()
if cbytes!=rust:raise RuntimeError('C/Rust bytes mismatch: '+cbytes+' vs '+rust)
print(json.dumps(dict(result='PASS',bytes=len(bytes.fromhex(rust)),packet=rust,definition_sha256=hashlib.sha256(src.encode()).hexdigest()),indent=2))
