#!/usr/bin/env python3
"""Compare both fixed capture formats with the OnePlus R11 command structs; host only.

Usage: check-capture-stream.py /path/to/pinned/apr_audio-v2.h /path/to/build
"""
import hashlib
import os
from pathlib import Path
import re
import subprocess
import sys

header, out = (Path(arg).resolve() for arg in sys.argv[1:])
source = header.read_bytes()
if hashlib.sha256(source).hexdigest() != 'e85fdd49947608f1279f849ed34c68dad49620044aa6f48ae88c9f6b45f5ef2e':
    sys.exit('not the include/dsp/apr_audio-v2.h pinned in PROVENANCE.json')
f = source.decode()
def struct(name):
    return re.search(r'^struct ' + name + r'\s*\{.*?\}\s*__packed;', f, re.M | re.S)[0]
code = '''#include <stdint.h>
#include <stdio.h>
typedef uint32_t u32; typedef uint16_t u16;
#define __packed __attribute__((packed))
struct apr_hdr { uint8_t unused[20]; };
'''
for name in ['asm_stream_cmd_set_encdec_param', 'asm_enc_cfg_blk_param_v2', 'asm_stream_cmd_open_read_v3',
             'asm_multi_channel_pcm_enc_cfg_v2', 'asm_data_cmd_read_v2']:
    code += struct(name) + '\n'
for name in ['ASM_STREAM_POSTPROCOPO_ID_NONE', 'ASM_MEDIA_FMT_MULTI_CHANNEL_PCM_V2', 'ASM_PARAM_ID_ENCDEC_ENC_CFG_BLK_V2', 'PCM_CHANNEL_FC']:
    code += re.search(r'^#define\s+' + name + r'\s+(?:\\\s*)?(?:0x[0-9a-fA-F]+|\d+)\b', f, re.M)[0]+'\n'
code += '''
#define BODY(a) fwrite((const char*)&a + sizeof(a.hdr), sizeof(a)-sizeof(a.hdr),1,stdout)
int main(void) {
  struct asm_stream_cmd_open_read_v3 o = {.preprocopo_id=ASM_STREAM_POSTPROCOPO_ID_NONE,
    .enc_cfg_id=ASM_MEDIA_FMT_MULTI_CHANNEL_PCM_V2, .bits_per_sample=16};
  BODY(o);
  for(int i=0; i<2; i++) {
    unsigned rate=i==0 ? 48000 : 16000;
    struct asm_multi_channel_pcm_enc_cfg_v2 e = {.num_channels=1,.bits_per_sample=16,
      .sample_rate=rate,.is_signed=1,.channel_mapping={PCM_CHANNEL_FC}};
    e.encdec.param_id=ASM_PARAM_ID_ENCDEC_ENC_CFG_BLK_V2;
    e.encdec.param_size=sizeof(e)-sizeof(e.hdr)-sizeof(e.encdec);
    e.encblk.enc_cfg_blk_size=e.encdec.param_size-sizeof(e.encblk);
    BODY(e);
    struct asm_data_cmd_read_v2 r = {.buf_addr_lsw=0x10000, .buf_addr_msw=(0x1821 & 0xf), .mem_map_handle=7,
      .buf_size=rate/50*2,.seq_id=1}; BODY(r);
  }
  return ferror(stdout)!=0;
}
'''
out.mkdir(parents=True, exist_ok=True)
(out/'oracle.c').write_text(code)
subprocess.run(['cc', '-std=c11', '-Werror', out/'oracle.c', '-o', out/'oracle'], check=True)
expected = subprocess.check_output([out/'oracle'])
actual = subprocess.check_output(['cargo', 'run', '--quiet', '--locked', '-p', 'qcom-audio', '--features', 'capture-wire',
                                  '--example', 'capture_wire'], cwd=Path(__file__).resolve().parents[2],
                                  env=dict(os.environ, CARGO_TARGET_DIR=str(out/'cargo')))
if actual != expected:
    sys.exit('capture stream payloads differ from R11')
print(f'PASS: OPEN_READ and encoder / bounded READ for both sources ({len(actual)} payload bytes)')
