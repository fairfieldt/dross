#!/usr/bin/env python3
"""Extract the pinned fill kernel and pack USC/CDM using real Mesa C headers.

CPU-only reusable fixture for the owner's first deterministic compute job. It
does not allocate/map GPU memory, initialize firmware, or submit anything.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import shlex
import struct
import subprocess

HERE = Path(__file__).resolve().parent


def sha(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--mesa-root', type=Path, required=True)
    parser.add_argument('--generated', type=Path, required=True)
    parser.add_argument('--out', type=Path, required=True)
    for name in ['usc-base', 'shader-va', 'pipeline-va', 'args-va', 'output-buffer-va', 'cdm-va', 'value']:
        parser.add_argument('--' + name, required=True, type=lambda s: int(s, 0))
    args = parser.parse_args()
    root, generated, out = args.mesa_root.resolve(), args.generated.resolve(), args.out.resolve()
    if 'target' not in generated.parts or 'target' in out.parts or generated.is_relative_to(root):
        parser.error('use a separate disposable target prefix and new persistent evidence')
    generated.mkdir(parents=True, exist_ok=True)
    out.mkdir(parents=True, exist_ok=False)
    source = root / 'source/mesa-26.1.6'
    build = root / 'build-asahi'
    shaders = build / 'src/asahi/lib/libagx_shaders.c'
    match = re.search(r'static const uint32_t libagx_fill_0_g13g\[20\] = \{([^}]+)\};', shaders.read_text())
    if not match:
        raise ValueError('pinned fill kernel is absent')
    words = [int(s,16) for s in re.findall(r'0x[0-9a-fA-F]+', match[1])]
    if len(words) != 20:
        raise ValueError('changed precompiled fill blob')
    blob = generated / 'kernel-blob.bin'
    blob.write_bytes(struct.pack('<20I', *words))
    entry = next(e for e in json.loads((root / 'host-build/compile_commands.json').read_text())
                 if e['file'].endswith('/agx_compile.c'))
    command, skip = [], False
    for value in entry.get('arguments') or shlex.split(entry['command']):
        if skip:
            skip = False
        elif value in ['-o', '-MF', '-MQ', '-MT']:
            skip = True
        elif value not in ['-c','-MD','-MMD','-DNDEBUG'] and not value.endswith('/agx_compile.c'):
            command.append(value)
    # Both header include spellings must resolve to the same physical file;
    # mixing host/target generated copies defeats their pragma-once identity.
    host_pack = root / 'host-build/src/asahi/genxml/agx_pack.h'
    if sha(host_pack) != sha(build / 'src/asahi/genxml/agx_pack.h'):
        raise ValueError('host/target packing headers differ')
    command += ['-I' + str(source / 'src/asahi/lib'),
                '-I' + str(root / 'host-build/src/asahi/genxml'), '-I' + str(build / 'src/asahi/lib')]
    executable = generated / 'fill-pack'
    command += [str(HERE / 'fill-pack.c'), '-o', str(executable)]
    env = dict(os.environ, PYTHONDONTWRITEBYTECODE='1')
    (out / 'compile-command.json').write_text(json.dumps(command, indent=2)+'\n')
    with (out / 'compile.log').open('w') as stream:
        result = subprocess.run(command, cwd=entry['directory'], env=env, stdout=stream, stderr=subprocess.STDOUT)
    if result.returncode:
        raise SystemExit(result.returncode)
    output_va = args.output_buffer_va + 16
    values = [args.usc_base,args.shader_va,args.pipeline_va,args.args_va,output_va,args.cdm_va,args.value]
    invocation = [str(executable),str(blob),str(generated),*[hex(v) for v in values],'g14g']
    (out / 'pack-command.json').write_text(json.dumps(invocation, indent=2)+'\n')
    result = subprocess.run(invocation, capture_output=True, text=True)
    (out / 'pack.log').write_text(result.stdout+result.stderr)
    if result.returncode:
        raise SystemExit(result.returncode)
    record = json.loads(result.stdout)
    record.update(hardware_operations=0, hardware_validated=False,
        source_sha256={str(p):sha(p) for p in [HERE/'fill-pack.c',HERE/'fill-pack.py',
            source/'src/asahi/libagx/copy.cl',source/'src/asahi/compiler/agx_compile.h',
            source/'src/asahi/lib/agx_bg_eot.c',source/'src/asahi/lib/agx_usc.h',
            source/'src/asahi/libagx/libagx_dgc.h',source/'src/asahi/lib/agx_device.h',
            source/'src/asahi/vulkan/hk_cmd_dispatch.c',source/'src/asahi/vulkan/hk_cmd_buffer.c',
            source/'src/asahi/vulkan/hk_queue.c',build/'src/asahi/genxml/agx_pack.h',host_pack,shaders]},
        artifacts={name:{'path':str(generated/name),'sha256':sha(generated/name)}
                   for name in ['shader.bin','args.bin','usc.bin','cdm.bin']},
        layout=dict(zip(['usc_base','shader_va','pipeline_va','args_va','output_va','cdm_va','value'],map(hex,values))))
    if record['artifacts']['shader.bin']['sha256'] != '814b780409fcb6383f0dc1b57337ec9578f0f00cd206d30295ec16d3e33067f5':
        raise ValueError('the pinned first-job shader ISA differs')
    source_hashes = {}
    for name, digest in record['source_sha256'].items():
        path = Path(name)
        if path.is_relative_to(source): label = 'mesa/' + str(path.relative_to(source))
        elif path.is_relative_to(build): label = 'generated-target/' + str(path.relative_to(build))
        elif path.is_relative_to(root/'host-build'): label = 'generated-host/' + str(path.relative_to(root/'host-build'))
        else: label = 'tools/' + path.name
        source_hashes[label] = digest
    source_identity = hashlib.sha256(json.dumps(source_hashes,sort_keys=True,separators=(',',':')).encode()).digest()
    payload = bytearray(256)
    struct.pack_into('<8sIIIIIIQQQQQQ',payload,0,b'AGXFILL1',256,0,args.value,32,16,0x6b,
        args.usc_base,args.output_buffer_va,160,output_va,int(record['cdm_end_exclusive'],16),0)
    sections = []
    for index,(name,address) in enumerate([('shader.bin',args.shader_va),('usc.bin',args.pipeline_va),
                                          ('args.bin',args.args_va),('cdm.bin',args.cdm_va)]):
        payload.extend(bytes((-len(payload))%16))
        data = (generated/name).read_bytes(); offset = len(payload)
        struct.pack_into('<QIIIIQ',payload,80+index*32,address,16384,offset,len(data),index+1,0)
        payload.extend(data)
        sections.append({'kind':index+1,'name':name,'gpu_va':hex(address),'allocation_bytes':16384,
                         'offset':offset,'length':len(data),'sha256':sha(generated/name)})
    payload.extend(bytes((-len(payload))%16))
    struct.pack_into('<I',payload,12,len(payload)); payload[208:240]=source_identity
    if len(payload)!=400 or any(s['offset']<256 or s['offset']+s['length']>len(payload) for s in sections):
        raise ValueError('invalid bounded module layout')
    module = generated/'agx-fill.payload'; module.write_bytes(payload)
    record.update(module={'path':str(module),'sha256':sha(module),'header_bytes':256,
                          'total_bytes':len(payload),'magic':'AGXFILL1','sections':sections},
                  source_identity_sha256=source_identity.hex(),canonical_source_hashes=source_hashes,
                  guarded_output={'buffer_va':hex(args.output_buffer_va),'buffer_bytes':160,
                                  'shader_output_va':hex(output_va),'guard_bytes':16,'initial_byte':0x6b})
    (out / 'result.json').write_text(json.dumps(record,indent=2)+'\n')
    print(json.dumps(record,indent=2))


if __name__ == '__main__':
    main()
