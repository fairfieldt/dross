#!/usr/bin/env python3
"""Passive ANS ADT capture through the shared bounded/private transport boundary.

No prepared-FDT address mode: ADT bootargs are not a prepared-FDT pointer.
No MMIO, mailbox consume/ACK, payload scans, prepare, boot or SSD commands.
"""
import argparse
import hashlib
import json
import math
from pathlib import Path
import re
import struct
import traceback

import dcp_native_capture as common

handoff = common.handoff
NORMAL_RAM = [(0x800000000, 24 << 30)]


def capture_adt(reader, address, revision, normal_ram):
    # The shared adapter admits exactly this BootArgs/ADT/repeat read schedule.
    handoff.require(normal_ram == NORMAL_RAM, 'ans-ram-envelope')
    raw_boot = reader(address, handoff.BOOT_SIZES[revision])
    boot = handoff.boot_metadata(raw_boot, revision, handoff.ram_ranges(normal_ram))
    raw_adt = reader(*boot['adt'])
    handoff.require(reader(address, len(raw_boot)) == raw_boot, 'bootargs-changed')
    handoff.require(reader(*boot['adt']) == raw_adt, 'adt-changed')
    nodes = handoff.parse_adt(raw_adt)
    handoff.require(nodes['/'].get('model') == b'Mac14,2\0' and
                    nodes['/'].get('target-type') == b'J413\0', 'board-mismatch')
    # Private observations only. ADT reg addresses are parent-space, not physical grants.
    selected = {}
    for path in ['/arm-io/ans', '/arm-io/sart-ans']:
        if path not in nodes:
            continue
        properties = nodes[path]
        regs = properties.get('reg', b'')
        handoff.require(len(regs) % 16 == 0 and len(regs) <= 32 * 16, 'ans-reg-layout')
        selected[path] = {
            'parent_space_registers': [list(r) for r in struct.iter_unpack('<QQ', regs)],
            'nvme_secure_bar_present': 'nvme-secure-bar' in properties,
        }
    descriptor = {'schema': 1, 'kind': 'ans-adt-observation', 'ownership_open': False,
                  'adt_ans_present': '/arm-io/ans' in nodes,
                  'adt_sart_present': '/arm-io/sart-ans' in nodes,
                  'fdt_supplied': False, 'fdt_stage': 'not-captured',
                  'boot': boot, 'selected_adt_nodes': selected,
                  'collector_sha256': hashlib.sha256(Path(__file__).read_bytes()).hexdigest()}
    return {'descriptor': descriptor}


def receipt(descriptor):
    result = {'schema': 1, 'ownership_open': False, 'fdt_supplied': False,
              'fdt_stage': 'not-captured'}
    for name in ['adt_ans_present', 'adt_sart_present']:
        handoff.require(type(descriptor.get(name)) is bool, 'invalid-ans-receipt')
        result[name] = descriptor[name]
    handoff.require(descriptor.get('ownership_open') is False and
                    descriptor.get('fdt_supplied') is False, 'unexpected-authority-or-fdt')
    return result


def public_receipt(status, result=None):
    value = {'schema': 1, 'capture': status, 'ownership_open': False,
             'runtime_attestation': 'caller-supplied-provenance-only',
             'fdt_supplied': False, 'fdt_stage': 'not-captured'}
    if status == 'complete':
        value.update(receipt(result))
    return value


def capture(config, directory, factory=common.NativeTransport, verifier=common.verify_sources,
            clock=common.time.monotonic):
    # Reject config before even source verification or serial construction.
    handoff.require(config['normal_ram'] == NORMAL_RAM, 'ans-ram-envelope')
    handoff.require(not any(key in config for key in
                            ['prepared_fdt_address', 'final_fdt_address']), 'no-fdt-address-mode')
    return common.capture(config, directory, factory, verifier, clock,
                          capture_hook=capture_adt, receipt_hook=receipt)


def worker_main(config_path, factory=common.NativeTransport, verifier=common.verify_sources):
    try:
        config = json.loads(common.bounded_file(config_path, 65536))
        # JSON arrays become lists; common RAM checker and the ANS envelope agree.
        config['normal_ram'] = [tuple(r) for r in config['normal_ram']]
        directory = Path(config_path).parent
        result = capture(config, directory, factory, verifier)
        common.private_json(directory / 'result.json', result)
        return 0
    except BaseException:
        traceback.print_exc()  # Both OS streams are private before worker imports.
        return 1


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--tools', type=Path, required=True)
    parser.add_argument('--port', required=True, help='exact reviewed installed proxy port; no scan')
    parser.add_argument('--source-identity', required=True, help='Root commit, 40 hex characters')
    parser.add_argument('--session-receipt', type=Path, required=True,
                        help='private Root provenance for this same proxy/boot session')
    parser.add_argument('--private-out', type=Path, required=True,
                        help='new directory under a trusted private parent')
    parser.add_argument('--deadline-seconds', type=float, default=20)
    args = parser.parse_args(argv)
    try:
        handoff.require(math.isfinite(args.deadline_seconds) and
                        0 < args.deadline_seconds <= 60, 'invalid-deadline')
        handoff.require(re.fullmatch('[0-9a-f]{40}', args.source_identity) is not None,
                        'source-identity')
        handoff.require(args.port.startswith('/dev/') and ':' not in args.port and
                        '\n' not in args.port, 'invalid-port')
        config = {'tools': str(args.tools.resolve()), 'port': args.port,
                  'normal_ram': NORMAL_RAM, 'source_identity': args.source_identity,
                  'session_receipt': str(args.session_receipt.resolve()),
                  'deadline_seconds': args.deadline_seconds}
        result = common.supervise(config, args.private_out,
                                  worker_module='ans_native_capture', receipt_hook=public_receipt)
    except KeyboardInterrupt:
        result = public_receipt('interrupted')
    except Exception:
        result = public_receipt('rejected')
    print(json.dumps(result, sort_keys=True))
    return 0 if result['capture'] == 'complete' else 1


if __name__ == '__main__':
    raise SystemExit(main())
