#!/usr/bin/env python3
"""Compare the normalized NVRAM codec with unmodified pinned C parser bodies.

Host-only qualification. The private MAC and packed blob never enter logs.
Generated source, executables and Cargo caches stay under the task's target/.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import random
import subprocess
import sys
import time

ROOT = Path(__file__).resolve().parents[3]
CRATE = ROOT / 'driver/apple-wifi'
SOURCE_NAME = 'drivers/net/wireless/broadcom/brcm80211/brcmfmac/firmware.c'


def sha(data):
    return hashlib.sha256(data).hexdigest()


def bounded(path, maximum):
    if path.stat().st_size > maximum:
        raise ValueError('input length exceeds bound: ' + str(path))
    with path.open('rb') as stream:
        data = stream.read(maximum + 1)
    if len(data) > maximum:
        raise ValueError('input grew beyond bound: ' + str(path))
    return data


C_SHIM = r'''
#include <assert.h>
#include <errno.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#if __BYTE_ORDER__ != __ORDER_LITTLE_ENDIAN__
#error Fixture requires a little-endian host.
#endif
typedef uint8_t u8; typedef uint16_t u16; typedef uint32_t u32, __le32;
#define GFP_KERNEL 0
#define ETH_ALEN 6
#define kzalloc(n, flags) calloc(1, (n))
#define kfree(p) free(p)
#define brcmf_dbg(...) ((void)0)
#define WARN_ON(x) assert(!(x))
#define roundup(n, a) (((n) + (a) - 1) & ~((a) - 1))
#define cpu_to_le32(x) (x)
struct device { u8 mac[6]; };
static int eth_platform_get_mac_address(struct device *dev, u8 *mac) {
    memcpy(mac, dev->mac, 6); return 0;
}
/* Substitute only Linux's %pM formatting helper, not any parser/packer body. */
static int scnprintf(char *out, size_t cap, const char *format, const u8 *mac) {
    assert(strcmp(format, "macaddr=%pM") == 0);
    int n = snprintf(out, cap, "macaddr=%02x:%02x:%02x:%02x:%02x:%02x",
        mac[0], mac[1], mac[2], mac[3], mac[4], mac[5]);
    return n < (int)cap ? n : (int)cap - 1;
}
'''

C_MAIN = r'''
int main(void) {
    u8 header[10];
    if (fread(header, 1, sizeof(header), stdin) != sizeof(header)) return 2;
    u32 len = (u32)header[6] | (u32)header[7]<<8 | (u32)header[8]<<16 | (u32)header[9]<<24;
    if (len > 64000) return 2;
    u8 *data = calloc(1, len + 1);
    if (!data || fread(data, 1, len, stdin) != len || getchar() != EOF) return 2;
    struct device dev; memcpy(dev.mac, header, 6);
    u32 packed_len = 0;
    void *packed = brcmf_fw_nvram_strip(data, len, &packed_len, 0, 1, &dev);
    if (!packed) { free(data); return 2; }
    bool ok = fwrite(packed, 1, packed_len, stdout) == packed_len;
    free(packed); free(data); return ok ? 0 : 3;
}
'''

RUST_MAIN = r'''
use std::io::{Read, Write};
fn main() {
    let mut data = Vec::new();
    std::io::stdin().take(64011).read_to_end(&mut data).unwrap();
    if data.len() < 10 { std::process::exit(2); }
    let size = u32::from_le_bytes(data[6..10].try_into().unwrap()) as usize;
    if size > 64000 || data.len() != size + 10 { std::process::exit(2); }
    let mac = data[..6].try_into().unwrap();
    match apple_wifi::nvram::pack_normalized(&data[10..], mac) {
        Ok(packed) => std::io::stdout().write_all(&packed).unwrap(),
        Err(_) => std::process::exit(2),
    }
}
'''


def main():
    p = argparse.ArgumentParser(description=__doc__)
    for name in ['reference', 'template', 'mac-file', 'work', 'evidence']:
        p.add_argument('--' + name, type=Path, required=True)
    a = p.parse_args()
    work, evidence = a.work.resolve(), a.evidence.resolve()
    if work.exists() or not work.is_relative_to(ROOT / 'target'):
        p.error('--work must be NEW under this checkout target/')
    if evidence.exists() or 'results' not in evidence.parts or 'target' in evidence.parts:
        p.error('--evidence must be NEW persistent results/')
    if sys.byteorder != 'little':
        p.error('C fixture requires a little-endian host')
    os.umask(0o077)
    upstream = json.loads((CRATE / 'UPSTREAM.json').read_text())['files'][SOURCE_NAME]
    source = bounded(a.reference, upstream['bytes'])
    if len(source) != upstream['bytes'] or sha(source) != upstream['sha256']:
        p.error('reference does not match the pinned source')
    template = bounded(a.template, 64000)
    mac = bounded(a.mac_file, 6)
    if len(mac) != 6:
        p.error('MAC file must contain exactly six bytes')
    inputs = [f for f in CRATE.rglob('*') if f.is_file() and
              not any(x in {'target', '__pycache__', '.git'} for x in f.relative_to(CRATE).parts)]
    inputs += list((ROOT / 'dross/user/wifi-control/src').rglob('*.rs'))
    inputs += [ROOT / 'dross/user/wifi-control/Cargo.toml', a.reference.resolve(),
               a.template.resolve(), a.mac_file.resolve()]
    before = {str(f): sha(f.read_bytes()) for f in inputs}
    work.mkdir(parents=True)
    evidence.mkdir(parents=True)
    commands, vectors, rejections = [], [], []
    passed = False
    started = time.monotonic()

    def run(name, command):
        begin = time.monotonic()
        with (evidence / (name + '.log')).open('w') as log:
            result = subprocess.run(list(map(str, command)), cwd=ROOT, stdout=log,
                                    stderr=subprocess.STDOUT, timeout=60)
        commands.append({'name': name, 'argv': list(map(str, command)),
                         'status': result.returncode, 'seconds': time.monotonic() - begin})
        if result.returncode:
            raise RuntimeError(name + ' failed; see persistent log')

    def invoke(exe, text, address):
        packet = address + len(text).to_bytes(4, 'little') + text
        return subprocess.run([str(exe)], input=packet, stdout=subprocess.PIPE,
                              stderr=subprocess.PIPE, timeout=5)

    try:
        # Keep the real complete parser, multi-device helpers, defaults, MAC
        # insertion, alignment and token bodies unchanged. Only headers are
        # replaced with host shims; the accepted Rust grammar excludes multi.
        prefix = source.decode().split('void brcmf_fw_nvram_free', 1)[0]
        prefix = '\n'.join(s for s in prefix.splitlines() if not s.startswith('#include'))
        cfile = work / 'upstream-nvram.c'
        cfile.write_text(C_SHIM + prefix + C_MAIN)
        rustfile = work / 'nvram-main.rs'
        rustfile.write_text(RUST_MAIN)
        cexe, rustexe = work / 'source-packer', work / 'rust-packer'
        run('compile-c', ['cc', '-std=gnu11', '-O2', '-Wno-pointer-sign', cfile, '-o', cexe])
        run('unit-tests', ['cargo', 'test', '--offline', '--locked', '--manifest-path',
                          CRATE / 'Cargo.toml', '--target-dir', work / 'cargo'])
        run('build-library', ['cargo', 'build', '--offline', '--locked', '--manifest-path',
                             CRATE / 'Cargo.toml', '--target-dir', work / 'cargo'])
        run('compile-rust', ['rustc', '--edition=2024', rustfile, '--extern',
                            'apple_wifi=' + str(work / 'cargo/debug/libapple_wifi.rlib'),
                            '-L', 'dependency=' + str(work / 'cargo/debug/deps'), '-o', rustexe])
        run('check-aarch64', ['cargo', 'check', '--offline', '--locked', '--manifest-path',
                             CRATE / 'Cargo.toml', '--target', 'aarch64-unknown-none',
                             '--target-dir', work / 'cargo'])
        synthetic_mac = bytes([2, 0x12, 0x34, 0x56, 0x78, 0x9a])
        cases = [('actual_admitted_template_and_private_loader_mac', template, mac),
                 ('default_boardrev', b'x=1\n', synthetic_mac),
                 ('ordered_duplicates', b'boardrev=7\nx=1\nx=2\n', synthetic_mac),
                 ('replace_two_macs', b'x=1\nmacaddr=a\nmacaddr=b\n', synthetic_mac),
                 ('empty_value_and_spaces', b'boardrev=3\nx=\ny=two words\n\n', synthetic_mac)]
        cases += [('padding_' + str(n), b'x=' + b'a' * n + b'\n', synthetic_mac) for n in range(4)]
        cases += [('largest_accepted_entry', b'x=' + b'a' * 63996 + b'\n', synthetic_mac)]
        rng = random.Random(4387)
        for n in range(64):
            text = b''
            for i in range(rng.randrange(1, 35)):
                key = ('k' + str(rng.randrange(8))).encode()
                value = bytes(rng.choice(b' abCD0123+-=') for _ in range(rng.randrange(25)))
                text += key + b'=' + value + b'\n'
            cases.append(('seeded_' + str(n), text, synthetic_mac))
        for name, text, address in cases:
            c, rust = invoke(cexe, text, address), invoke(rustexe, text, address)
            equal = c.returncode == 0 and rust.returncode == 0 and c.stdout == rust.stdout
            vectors.append({'name': name, 'equal': equal, 'input_bytes': len(text),
                            'input_sha256': sha(text), 'bytes': len(rust.stdout),
                            'sha256': sha(rust.stdout), 'C_status': c.returncode,
                            'Rust_status': rust.returncode})
            if not equal:
                raise RuntimeError('C/Rust mismatch: ' + name)
        bad = [('empty', b'', synthetic_mac), ('incomplete', b'x=1', synthetic_mac),
               ('NUL', b'x=1\0\n', synthetic_mac), ('CR', b'x=1\r\n', synthetic_mac),
               ('comment', b'x=1#comment\n', synthetic_mac), ('invalid_key', b'x y=1\n', synthetic_mac),
               ('empty_key', b'=1\n', synthetic_mac), ('no_equals', b'x\n', synthetic_mac),
               ('non_ascii', b'x=\xff\n', synthetic_mac), ('multi_v1', b'devpath0=pcie/0/1/\n', synthetic_mac),
               ('multi_v2', b'pcie/0/1/x=1\n', synthetic_mac), ('RAW1', b'RAW1=blob\n', synthetic_mac),
               ('mac_prefix', b'macaddress=1\n', synthetic_mac), ('boardrev_prefix', b'boardrevision=1\n', synthetic_mac),
               ('mac_only', b'macaddr=1\n', synthetic_mac), ('zero_mac', b'x=1\n', bytes(6)),
               ('multicast_mac', b'x=1\n', bytes([1, 2, 3, 4, 5, 6])),
               ('broadcast_mac', b'x=1\n', bytes([255] * 6)),
               ('payload_limit', b'x=' + b'a' * 63997 + b'\n', synthetic_mac)]
        for name, text, address in bad:
            rust = invoke(rustexe, text, address)
            rejected = rust.returncode == 2 and not rust.stdout
            rejections.append({'name': name, 'rejected_without_output': rejected})
            if not rejected:
                raise RuntimeError('strict rejection failed: ' + name)
        passed = True
    finally:
        changes = [name for name, digest in before.items() if sha(Path(name).read_bytes()) != digest]
        report = {'passed': passed and not changes, 'scope': 'Host C/Rust byte equivalence for admitted normalized input grammar, including actual private loader MAC; no firmware load, DMA, calibration upload, signature or regulatory/RF admission.',
                  'upstream': upstream, 'unmodified_C_prefix_sha256': sha(prefix.encode()) if 'prefix' in locals() else None,
                  'source_before': before, 'source_changes': changes, 'commands': commands,
                  'vectors': vectors, 'strict_rejections': rejections,
                  'private_contents_logged': False, 'elapsed_seconds': time.monotonic() - started,
                  'cleanup': 'Generated work has no runtime consumer; delete it after source/evidence review. Preserve every primary log.'}
        (evidence / 'acceptance.json').write_text(json.dumps(report, indent=2) + '\n')
    if not passed or changes:
        raise RuntimeError('qualification failed or input changed')
    print(json.dumps({'passed': True, 'C_Rust_equal': len(vectors), 'strict_rejections': len(rejections),
                      'actual_packed_bytes': vectors[0]['bytes']}))


if __name__ == '__main__':
    main()
