#!/usr/bin/env python3
"""Compile pinned original R11 APR headers/constants for the fixed CORE query."""
import argparse
import hashlib
import json
from pathlib import Path
import re
import subprocess
p = argparse.ArgumentParser(description=__doc__)
p.add_argument('--reference', type=Path, required=True)
p.add_argument('--out', type=Path, required=True)
a = p.parse_args()
root = Path(__file__).resolve().parents[3]
out = a.out.resolve()
out.mkdir(parents=True, exist_ok=True)
pins = json.loads((root / 'driver/qcom-audio/PROVENANCE.json').read_text())['r11']['files']
for name in ['include/ipc/apr.h', 'include/dsp/q6core.h']:
    pin = next(i for i in pins if i['path'] == name)
    b = (a.reference / name).read_bytes()
    assert len(b) == pin['bytes'] and hashlib.sha256(b).hexdigest() == pin['sha256']
apr = (a.reference / 'include/ipc/apr.h').read_text()
core = (a.reference / 'include/dsp/q6core.h').read_text()
definition = re.search(r'(?m)^struct apr_hdr\s*\{.*?\}\s*(?:__packed)?;', apr, re.S)[0]
names = ['APR_HDR_LEN', 'APR_HDR_FIELD', 'APR_HDR_SIZE', 'APR_PKT_VER', 'APR_MSG_TYPE_CMD_RSP', 'APR_MSG_TYPE_SEQ_CMD', 'APR_DOMAIN_ADSP', 'APR_DOMAIN_APPS', 'APR_SVC_ADSP_CORE', 'AVCS_CMD_ADSP_EVENT_GET_STATE', 'AVCS_CMDRSP_ADSP_EVENT_GET_STATE']
macros = ''
for name in names:
    lines = iter((apr + '\n' + core).splitlines())
    for line in lines:
        if re.match(r'#define\s+' + name + r'\b', line):
            macros += line + '\n'
            while line.rstrip().endswith('\\'):
                line = next(lines)
                macros += line + '\n'
            break
    else:
        raise ValueError(name)
code = '#include <stdint.h>\n#include <stdio.h>\n#define __packed __attribute__((packed))\n' + definition + '\n' + macros + r'''
_Static_assert(sizeof(struct apr_hdr)==20,"original APR20-byte header");
struct response {struct apr_hdr header;uint32_t state;} __packed;
int main(int argc,char **argv) {
 if(argc!=3)return 2;struct apr_hdr h={0};
 h.hdr_field=APR_HDR_FIELD(APR_MSG_TYPE_SEQ_CMD,APR_HDR_LEN(APR_HDR_SIZE),APR_PKT_VER);
 h.pkt_size=APR_HDR_SIZE;h.src_svc=APR_SVC_ADSP_CORE;h.dest_svc=APR_SVC_ADSP_CORE;
 h.src_domain=APR_DOMAIN_APPS;h.dest_domain=APR_DOMAIN_ADSP;h.token=7;h.opcode=AVCS_CMD_ADSP_EVENT_GET_STATE;
 FILE *f=fopen(argv[1],"wb");fwrite(&h,1,sizeof(h),f);fclose(f);
 struct response r={.header=h,.state=0xdeadbeef};
 r.header.hdr_field=APR_HDR_FIELD(APR_MSG_TYPE_CMD_RSP,APR_HDR_LEN(APR_HDR_SIZE),APR_PKT_VER);
 r.header.pkt_size=sizeof(r);r.header.src_domain=APR_DOMAIN_ADSP;r.header.dest_domain=APR_DOMAIN_APPS;
 r.header.opcode=AVCS_CMDRSP_ADSP_EVENT_GET_STATE;
 f=fopen(argv[2],"wb");fwrite(&r,1,sizeof(r),f);fclose(f);return 0;
}
'''
(out / 'core-wire.c').write_text(code)
subprocess.run(['cc', '-std=c11', '-O2', str(out / 'core-wire.c'), '-o', str(out / 'core-wire')], check=True)
subprocess.run([str(out / 'core-wire'), str(out / 'c-request.bin'), str(out / 'c-response.bin')], check=True)
subprocess.run(['cargo', 'run', '--quiet', '--manifest-path', str(root / 'driver/Cargo.toml'), '-p', 'qcom-audio', '--example', 'core_wire', '--target-dir', str(out / 'cargo'), '--', str(out / 'rust-request.bin'), str(out / 'c-response.bin')], check=True)
b = (out / 'rust-request.bin').read_bytes()
assert b == (out / 'c-request.bin').read_bytes()
record = {'pass': True, 'request_bytes': len(b), 'request_hex': b.hex(), 'original_C_header_macros_sha256': hashlib.sha256(code.encode()).hexdigest(), 'raw_C_response_AVCS': 'deadbeef', 'readiness_claimed': False, 'hardware_operations': 0, 'scope': 'published original R11 APR header/macros/layout and typed request/response codec; no ADSP firmware execution or transport proof'}
(out / 'comparison.json').write_text(json.dumps(record, indent=2) + '\n')
print(json.dumps(record, indent=2))
