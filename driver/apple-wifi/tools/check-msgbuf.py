#!/usr/bin/env python3
"""Compile pinned structs/macros and unmodified commonring arithmetic bodies.

No kernel, firmware, hardware, or DMA executor is linked. All generated sources
and executables remain below --output; persist only resulting vectors/receipts.
"""
import argparse, hashlib, importlib.util, json, pathlib, re, subprocess, sys
HERE = pathlib.Path(__file__).resolve().parent

def function(text, name):
    # These functions have no declaration in commonring.c; retain their exact
    # return type, signature and body rather than rewriting the algorithm.
    at = text.index(name + '(')
    start = text.rfind('\n\n', 0, at) + 2
    opening = text.index('{', at)
    depth, end = 1, opening + 1
    while depth:
        depth += (text[end] == '{') - (text[end] == '}')
        end += 1
    return text[start:end]

def main():
    p = argparse.ArgumentParser()
    p.add_argument('--reference', required=True, type=pathlib.Path)
    p.add_argument('--output', required=True, type=pathlib.Path)
    a = p.parse_args()
    if sys.byteorder != 'little': raise ValueError('C wire fixture requires little endian host')
    a.output.mkdir(parents=True, exist_ok=True)
    manifest = json.loads((HERE.parent / 'UPSTREAM.json').read_text())
    source, hashes = {}, {}
    for path, item in manifest['files'].items():
        name = pathlib.PurePosixPath(path).name
        if name not in ['pcie.c', 'msgbuf.c', 'msgbuf.h', 'commonring.c', 'commonring.h']: continue
        data = (a.reference / name).read_bytes()
        digest = hashlib.sha256(data).hexdigest()
        if digest != item['sha256'] or len(data) != item['bytes']: raise ValueError('source identity ' + name)
        source[name], hashes[name] = data.decode(), digest
    spec = importlib.util.spec_from_file_location('check_source', HERE / 'check-source.py')
    layout = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(layout)
    prelude = '''#include <stdint.h>
#include <stddef.h>
#include <stdbool.h>
typedef uint8_t u8; typedef uint16_t u16; typedef uint32_t u32;
typedef uint16_t __le16; typedef uint32_t __le32;
typedef int spinlock_t; typedef int atomic_t;
#define min_t(T, a, b) ((T)(a) < (T)(b) ? (T)(a) : (T)(b))
'''
    macros = re.findall(r'^#define\s+(BRCMF_(?:SHARED_\w+_OFFSET|RING_(?:MEM_SZ|MAX_ITEM_OFFSET|LEN_ITEMS_OFFSET)|[HD]2[HD]_MSGRING_\w+))\b', source['pcie.c'] + '\n' + source['msgbuf.h'], re.M)
    for name in ['MSGBUF_TYPE_EVENT_BUF_POST', 'MSGBUF_TYPE_IOCTLRESP_BUF_POST', 'MSGBUF_TYPE_WL_EVENT', 'MSGBUF_TYPE_IOCTL_CMPLT', 'NR_RX_PKTIDS', 'BRCMF_MSGBUF_MAX_CTL_PKT_SIZE']:
        prelude += layout.macro(source['msgbuf.c'], name) + '\n'
    for name in macros:
        file = 'pcie.c' if re.search(r'^#define\s+'+name+r'\b', source['pcie.c'], re.M) else 'msgbuf.h'
        prelude += layout.macro(source[file], name) + '\n'
    for file, names in {'msgbuf.h': ['msgbuf_buf_addr'], 'pcie.c': ['brcmf_pcie_dhi_ringinfo'],
                        'msgbuf.c': ['msgbuf_common_hdr', 'msgbuf_completion_hdr', 'msgbuf_rx_ioctl_resp_or_event', 'msgbuf_rx_event', 'msgbuf_ioctl_resp_hdr'],
                        'commonring.h': ['brcmf_commonring']}.items():
        prelude += '\n'.join(layout.definition(source[file], n) for n in names) + '\n'
    bodies = ['brcmf_commonring_reserve_for_write_multiple', 'brcmf_commonring_get_read_ptr']
    prelude += '\n'.join(function(source['commonring.c'], n) for n in bodies)
    (a.output / 'upstream-msgbuf.h').write_text(prelude)
    exe = (a.output / 'msgbuf-fixture').resolve()
    command = ['cc', '-std=gnu11', '-Wall', '-Wextra', '-Werror', '-I'+str(a.output), str(HERE/'msgbuf_fixture.c'), '-o', str(exe)]
    subprocess.run(command, check=True)
    vectors = subprocess.check_output([str(exe)])
    (a.output / 'msgbuf-vectors.txt').write_bytes(vectors)
    receipt = {'revision': manifest['revision'], 'source_sha256': hashes, 'commands': [command, [str(exe)]],
               'unmodified_functions': bodies, 'vector_sha256': hashlib.sha256(vectors).hexdigest(), 'vector_lines': len(vectors.splitlines())}
    (a.output / 'receipt.json').write_text(json.dumps(receipt, indent=2)+'\n')
    print(json.dumps(receipt))
if __name__ == '__main__': main()
