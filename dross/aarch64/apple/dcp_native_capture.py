#!/usr/bin/env python3
"""Root-executable passive BootArgs/ADT capture; hardware use requires Root review.

Only the supervisor emits public JSON. Worker imports, transport diagnostics,
exceptions, addresses and raw metadata stay inside the new private directory.
"""
import argparse
import contextlib
import hashlib
import json
import math
import os
from pathlib import Path
import re
import signal
import struct
import subprocess
import sys
import time
import traceback

import dcp_handoff as handoff

M1N1 = 'cf37927d6bf47c502136e7d2c9e61f946b0b8745'
BUILD = '8c195ff8442e1b897d0630699094394117a5cecdba125f2ac3da3feb713033b3'
CHUNK = 65536
MAX_READS = 67  # Header + two BootArgs + two maximum-size ADTs in 64 KiB chunks.
MAX_BYTES = 2 + 2 * 1152 + 2 * handoff.MAX_TREE


def private_file(path):
    fd = os.open(path, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
    return os.fdopen(fd, 'wb', buffering=0)


def private_json(path, value):
    with private_file(path) as file:
        file.write((json.dumps(value, indent=2) + '\n').encode())


def bounded_file(path, cap):
    path = Path(path)
    handoff.require(path.is_file(), 'expected-regular-file')
    with path.open('rb') as file:
        raw = file.read(cap + 1)
    handoff.require(len(raw) <= cap, 'file-too-large')
    return raw


def verify_sources(config, directory):
    tools = Path(config['tools'])
    source = tools / 'vendor/m1n1'
    manifest_raw = bounded_file(tools / 'host-tools.json', 65536)
    manifest = json.loads(manifest_raw)
    handoff.require(manifest['m1n1_revision'] == M1N1 and manifest['m1n1_sha256'] == BUILD,
                    'hosttools-pin-mismatch')
    # Hash the actual installed binary, not only the manifest's assertion.
    binary = bounded_file(source / 'build/m1n1.bin', 16 << 20)
    handoff.require(hashlib.sha256(binary).hexdigest() == BUILD, 'binary-pin-mismatch')
    pins = json.loads(Path(__file__).with_name('dcp-handoff-sources.json').read_text())
    source_hashes = {}
    for relative, expected in pins['m1n1'].items():
        raw = bounded_file(source / relative, 4 << 20)
        digest = hashlib.sha256(raw).hexdigest()
        handoff.require(digest == expected, 'source-pin-mismatch')
        source_hashes[relative] = digest
    receipt = bounded_file(config['session_receipt'], 65536)
    # Keep the caller's receipt verbatim, without trusting it as a runtime API.
    with private_file(directory / 'caller-session-receipt.bin') as file:
        file.write(receipt)
    private_json(directory / 'identity.json', {
        'm1n1_source': M1N1, 'installed_build_sha256': BUILD,
        'hosttools_manifest_sha256': hashlib.sha256(manifest_raw).hexdigest(),
        'source_hashes': source_hashes,
        'caller_session_receipt_sha256': hashlib.sha256(receipt).hexdigest(),
        'caller_source_identity': config['source_identity'],
        'runtime_identity': 'Root-supplied chainload provenance; no independent runtime build attestation',
        'collector_sha256': hashlib.sha256(Path(__file__).read_bytes()).hexdigest(),
        'hook_sha256': hashlib.sha256(Path(handoff.__file__).read_bytes()).hexdigest(),
    })
    return source


class CallTimeout(BaseException):
    pass


class TimedCalls:
    def __init__(self, deadline, clock=time.monotonic):
        self.deadline, self.clock = deadline, clock

    def invoke(self, function):
        remaining = self.deadline - self.clock()
        handoff.require(remaining > 0, 'whole-deadline')
        started = self.clock()
        previous = signal.getsignal(signal.SIGALRM)
        def expired(_signum, _frame):
            raise CallTimeout('transport-call-deadline')
        signal.signal(signal.SIGALRM, expired)
        signal.setitimer(signal.ITIMER_REAL, min(3.0, remaining))
        try:
            value = function()
            handoff.require(self.clock() - started <= 3.0 and self.clock() < self.deadline,
                            'transport-or-whole-deadline')
            return value
        finally:
            signal.setitimer(signal.ITIMER_REAL, 0)
            signal.signal(signal.SIGALRM, previous)


class NativeTransport:
    def __init__(self, source, port):
        # Transport imports run in the worker with both OS streams private.
        # No setup, ProxyUtils, DCP/ASC helpers or serial scan.
        sys.path.insert(0, str(source / 'proxyclient'))
        import m1n1.proxy as module
        handoff.require(Path(module.__file__).resolve() ==
                        (source / 'proxyclient/m1n1/proxy.py').resolve(), 'wrong-proxy-import')
        os.environ['M1N1TIMEOUT'] = '3'
        os.environ.pop('M1N1WAIT', None)
        self.interface = module.UartInterface(port, debug=False)
        self.interface.debug = False
        self.interface.tty_enable = False
        self.interface.dev.timeout = 3
        self.interface.dev.write_timeout = 3
        self.proxy = module.M1N1Proxy(self.interface, debug=False)

    def transport_nop(self):
        # Synchronize fresh host framing with persistent target transport state.
        # This is REQ_NOP feature negotiation, distinct from proxy P_NOP.
        return self.interface.nop()

    def nop(self):
        return self.proxy.nop()

    def get_chipid(self):
        return self.proxy.get_chipid()

    def get_bootargs(self):
        return self.proxy.get_bootargs()

    def readmem(self, address, size):
        return self.interface.readmem(address, size)

    def close(self):
        self.interface.dev.close()


def capture(config, directory, factory=NativeTransport, verifier=verify_sources, clock=time.monotonic,
            *, capture_hook=None, receipt_hook=None):
    """Shared bounded read schedule; protocol hooks cannot widen the admitted reads.

    Hooks are private Python injection seams, never selected by CLI arguments.
    Defaults retain the DCP parser and receipt.
    """
    handoff.require(math.isfinite(config['deadline_seconds']) and 0 < config['deadline_seconds'] <= 60,
                    'invalid-deadline')
    timer = TimedCalls(clock() + config['deadline_seconds'], clock)
    ranges = handoff.ram_ranges(config['normal_ram'])
    source = verifier(config, directory)
    timer.invoke(lambda: None)  # Refuse to open a port if source checks used the deadline.
    transport = timer.invoke(lambda: factory(source, config['port']))
    reads, total, logical = 0, 0, 0
    expected = []
    with private_file(directory / 'operations.jsonl') as journal:
        def event(value):
            journal.write((json.dumps(value) + '\n').encode())
        def read_object(address, size, name):
            nonlocal reads, total
            handoff.require(handoff.inside(address, size, ranges) and size <= handoff.MAX_TREE,
                            'read-outside-approved-ram')
            parts = []
            event({'read': name, 'address': address, 'requested_bytes': size})
            # Each available chunk is written before parsing; a parse failure
            # cannot discard the raw header/BootArgs/ADT already received.
            with private_file(directory / name) as file:
                for offset in range(0, size, CHUNK):
                    n = min(CHUNK, size - offset)
                    handoff.require(reads < MAX_READS and total + n <= MAX_BYTES, 'read-budget')
                    reads += 1
                    total += n
                    event({'chunk': reads, 'address': address + offset, 'requested_bytes': n})
                    value = timer.invoke(lambda: transport.readmem(address + offset, n))
                    handoff.require(isinstance(value, (bytes,bytearray)) and len(value) <= n,
                                    'invalid-read-return')
                    file.write(value)
                    event({'chunk': reads, 'received_bytes': len(value)})
                    handoff.require(len(value) == n, 'short-read')
                    parts.append(bytes(value))
            return b''.join(parts)
        try:
            event({'transport_operation': 'feature-nop'})
            timer.invoke(transport.transport_nop)
            for name in ['nop','get_chipid','get_bootargs']:
                event({'metadata_operation': name})
                value = timer.invoke(getattr(transport, name))
                if name == 'get_chipid':
                    handoff.require(type(value) is int and value == 0x8112, 'wrong-chip')
                if name == 'get_bootargs':
                    handoff.require(type(value) is int, 'invalid-bootargs-address')
                    address = value
            # Never call get_bootargs_rev(): it dereferences a returned pointer
            # using read8 before our normal-RAM check. Read the checked header.
            header = read_object(address, 2, 'revision-header.bin')
            revision, = struct.unpack('<H', header)
            handoff.require(revision in handoff.BOOT_SIZES, 'unknown-boot-revision')
            expected.append((address, handoff.BOOT_SIZES[revision], 'bootargs.bin'))
            def reader(base, size):
                nonlocal logical
                handoff.require(logical < 4 and logical < len(expected), 'unexpected-logical-read')
                wanted_base, wanted_size, name = expected[logical]
                handoff.require((base,size) == (wanted_base,wanted_size), 'unexpected-logical-read')
                raw = read_object(base,size,name)
                logical += 1
                if logical == 1:
                    metadata = handoff.boot_metadata(raw,revision,ranges)
                    adt_base,adt_size = metadata['adt']
                    expected.extend([(adt_base,adt_size,'adt.bin'),
                                     (address,size,'bootargs-repeat.bin'),
                                     (adt_base,adt_size,'adt-repeat.bin')])
                return raw
            hook = capture_hook or handoff.capture_normal_ram
            result = hook(reader,address,revision,config['normal_ram'])
            handoff.require(logical == 4, 'incomplete-logical-reads')
            private_json(directory / 'descriptor.json', {
                'descriptor': result['descriptor'], 'reads': reads, 'bytes_requested': total,
                'runtime_identity': 'Root-supplied provenance only',
                'raw_files': {p.name: {'bytes': p.stat().st_size,
                                      'sha256': hashlib.sha256(p.read_bytes()).hexdigest()}
                              for p in directory.glob('*.bin')},
            })
            return (receipt_hook or handoff.receipt)(result['descriptor'])
        finally:
            # This closes only the host serial object, never a firmware endpoint.
            # The independent supervisor also bounds a stuck close operation.
            with contextlib.suppress(BaseException):
                timer.invoke(transport.close)


def worker_main(config_path, factory=NativeTransport, verifier=verify_sources):
    """Worker stdout/stderr are inherited private descriptors before imports."""
    try:
        config = json.loads(bounded_file(config_path,65536))
        directory = Path(config_path).parent
        result = capture(config,directory,factory,verifier)
        private_json(directory / 'result.json',result)
        return 0
    except BaseException:
        traceback.print_exc()  # Parent routes both OS streams to transport.log, 0600.
        return 1


def public_receipt(status, result=None):
    value = {'schema':1,'capture':status,'ownership_open':False,
             'runtime_attestation':'caller-supplied-provenance-only'}
    if status == 'complete' and isinstance(result,dict):
        for key in ['adt_internal_dcp_present','adt_os_13_5_exact','fdt_supplied',
                    'fdt_internal_dcp_present','fdt_resources_resolved']:
            handoff.require(type(result.get(key)) is bool,'invalid-worker-receipt')
            value[key] = result[key]
        # This adapter has no FDT address/read mode, regardless of worker strings.
        handoff.require(not value['fdt_supplied'] and not value['fdt_internal_dcp_present'] and
                        not value['fdt_resources_resolved'], 'unexpected-fdt-receipt')
    return value


def supervise(config, directory, command_factory=None, *,
              worker_module='dcp_native_capture', receipt_hook=None):
    """Independent process deadline includes source checks/imports/port open/close."""
    handoff.require(math.isfinite(config['deadline_seconds']) and 0 < config['deadline_seconds'] <= 60,
                    'invalid-deadline')
    handoff.require(worker_module in ['dcp_native_capture', 'ans_native_capture'], 'invalid-worker-module')
    receipt = receipt_hook or public_receipt
    directory = Path(directory)
    directory.mkdir(mode=0o700)
    os.chmod(directory,0o700)
    config_path = directory / 'worker.json'
    private_json(config_path,config)
    if command_factory is None:
        code = ('import sys;sys.path.insert(0,' + repr(str(Path(__file__).resolve().parent)) + ');'
                'import ' + worker_module + ' as m;sys.exit(m.worker_main(sys.argv[1]))')
        command = [sys.executable,'-I','-B','-u','-c',code,str(config_path)]
    else:
        command = command_factory(config_path)  # Tests only; never exposed as a CLI option.
    status = 'rejected'
    with private_file(directory / 'transport.log') as log:
        child = subprocess.Popen(command,stdout=log,stderr=log,start_new_session=True)
        try:
            returncode = child.wait(timeout=config['deadline_seconds'])
            if returncode == 0:
                result = json.loads(bounded_file(directory / 'result.json',4096))
                return receipt('complete',result)
        except subprocess.TimeoutExpired:
            status = 'timed-out'
        finally:
            # Also reap on interruption/result-parse failure. Kill only this
            # adapter's worker group, never a target process or firmware.
            if child.poll() is None:
                with contextlib.suppress(ProcessLookupError):os.killpg(child.pid,signal.SIGKILL)
                child.wait()
    return receipt(status)


def parse_ram(value):
    try:
        parts = tuple(int(v,0) for v in value.split(':'))
        if len(parts) != 2:raise ValueError()
        handoff.extent(*parts)
        return parts
    except ValueError:
        raise argparse.ArgumentTypeError('use BASE:BYTES for a reviewed normal-RAM range') from None


def main(argv=None):
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--tools',type=Path,required=True)
    parser.add_argument('--port',required=True,help='exact fresh installed proxy port; no scan')
    parser.add_argument('--normal-ram',type=parse_ram,action='append',required=True)
    parser.add_argument('--source-identity',required=True,help='Root source commit, 40 hex characters')
    parser.add_argument('--session-receipt',type=Path,required=True,help='private Root chainload provenance file')
    parser.add_argument('--private-out',type=Path,required=True,help='new directory below a trusted private parent')
    parser.add_argument('--deadline-seconds',type=float,default=20)
    args=parser.parse_args(argv)
    try:
        handoff.require(math.isfinite(args.deadline_seconds) and 0 < args.deadline_seconds <= 60,
                        'invalid-deadline')
        handoff.require(re.fullmatch('[0-9a-f]{40}',args.source_identity) is not None, 'source-identity')
        handoff.require(args.port.startswith('/dev/') and ':' not in args.port and '\n' not in args.port,
                        'invalid-port')
        handoff.ram_ranges(args.normal_ram)
        config={'tools':str(args.tools.resolve()),'port':args.port,'normal_ram':args.normal_ram,
                'source_identity':args.source_identity,'session_receipt':str(args.session_receipt.resolve()),
                'deadline_seconds':args.deadline_seconds}
        result=supervise(config,args.private_out)
    except KeyboardInterrupt:
        result=public_receipt('interrupted')
    except Exception:
        # Never echo a transport exception, command, private path or metadata.
        result=public_receipt('rejected')
    print(json.dumps(result,sort_keys=True))
    return 0 if result['capture']=='complete' else 1


if __name__=='__main__':raise SystemExit(main())
