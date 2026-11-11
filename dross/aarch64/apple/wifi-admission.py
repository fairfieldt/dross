#!/usr/bin/env python3
"""Check offline J413 firmware coverage; never load firmware or enable radio/DMA."""
import argparse
import hashlib
import json
from pathlib import Path, PurePosixPath
import re
import struct
import subprocess
import zlib

INSTALLER = 'e93743d52178b3e26e428fa05174ef549abf30cb'
WIFI_SOURCE_SHA256 = 'd687bae98ad8aca35a607c04578ca1d64a3b35f9f9527abfe716cad186342b9f'
EXTRACTION_SCRIPT_SHA256 = '358c3abe2f0dddad5f7fba06d4b24c784132c6ed1cb53d79a9dce72c4f4b7cf9'
BASESYSTEM_SHA384 = '3ffa1cb7054148aaa9770f2a45aa4fde5500d49c6f6949d997efac6572eb5af0d859c5a40c0ab36742790215734ddaf7'
M1N1 = 'cf37927d6bf47c502136e7d2c9e61f946b0b8745'
LINUX_DTS = '067c5c24cef23d913b67eaaf71ae67e7169a6620'
LINUX_DRIVER = 'fc0a069587a6588426d9d9a87b6ad45389ef629d'
BOARD = 'apple,hokkaido'
GROUP = 452
MAX_FRAME = 5836


def require(test, message):
    if not test:
        raise ValueError(message)


def sha(data):
    return hashlib.sha256(data).hexdigest()


def read(path, limit):
    with path.open('rb') as file:
        data = file.read(limit + 1)
    require(len(data) <= limit, 'Input exceeds bounded host read')
    return data


def record(path, data):
    return {'path': str(path.resolve()), 'bytes': len(data), 'sha256': sha(data)}


def json_input(path, limit=1 << 20):
    data = read(path, limit)
    return json.loads(data), record(path, data)


def component(text):
    require(bool(re.fullmatch(r'[A-Za-z0-9_.-]{1,15}', text))
            and text not in ('.', '..'), 'Unsafe or missing identity component')
    return text


def parse_otp(data):
    require(len(data) == 736, 'Exact 368-halfword OTP snapshot required')
    rest, vendor = data, None
    while rest and rest[0]:
        require(len(rest) >= 2 and len(rest) >= 2 + rest[1], 'Truncated OTP tuple')
        tag, count = rest[:2]
        body, rest = rest[2:2 + count], rest[2 + count:]
        if tag != 0x15:
            continue
        require(vendor is None and len(body) >= 6, 'Duplicate or short SYS_VENDOR')
        require(struct.unpack_from('<I', body)[0] == 8, 'Unsupported SYS_VENDOR header')
        strings = body[4:].split(b'\0')
        require(len(strings) >= 3, 'Unterminated SYS_VENDOR strings')
        chip = strings[0].decode('ascii')
        require(chip == 's=C2', 'OTP silicon variant does not match 4387C2 assets')
        fields = {}
        for token in strings[1].decode('ascii').split():
            require('=' in token, 'Malformed OTP board tuple')
            key, value = token.split('=', 1)
            require(len(key) == 1 and len(value) <= 15 and value, 'Malformed OTP field')
            if key in ('M', 'V', 'm'):
                require(key not in fields, 'Duplicate OTP identity field')
                fields[key] = component(value)
        require(set(fields) == {'M', 'V', 'm'}, 'Missing OTP identity field')
        vendor = {'silicon': 'C2', 'module': fields['M'],
                  'vendor': fields['V'], 'version': fields['m']}
    require(vendor is not None, 'No SYS_VENDOR identity')
    return vendor


def capture(frame, native, checker):
    require(100 <= len(frame) <= MAX_FRAME and frame[:4] == b'AWOT', 'Malformed AWOT size/magic')
    short = lambda at: struct.unpack_from('<H', frame, at)[0]
    word = lambda at: struct.unpack_from('<I', frame, at)[0]
    long = lambda at: struct.unpack_from('<Q', frame, at)[0]
    require((short(4), short(6), word(8), word(12)) == (1, 96, len(frame), 31),
            'Only a complete AWOT v1 capture is admitted')
    require(word(len(frame) - 4) == zlib.crc32(frame[:-4])
            and frame[88:96] == bytes(8), 'AWOT CRC/reserved fields')
    require(short(16) == short(18) == short(38) == 0, 'Capture carries a native fault')
    count, halfwords, components = short(32), short(34), short(36)
    require(0 < count <= 1024 and halfwords == 368 and 0 < components <= 64,
            'Incomplete topology/OTP lengths')
    require(len(frame) == 96 + GROUP * 2 + count * 4 + 736 + 4, 'AWOT length mismatch')
    require(word(20) == word(80) == 0x10074387
            and word(24) == word(84) and word(24) & 0xfff == 0 and word(24) != 0
            and word(72) == word(76) == 0x18000000, 'Chip/pointer/selector continuity')
    require(long(40) <= long(48) <= long(56) < long(64)
            and long(56) > 0 and long(64) - long(48) <= 2_000_000_000,
            'Original bounded monotonic capture interval required')
    before = frame[96:96 + GROUP]
    after = frame[-4 - GROUP:-4]
    # Deliberately stricter than production stable masks: this offline gate
    # admits this observed unchanged group, not a new status-bit exception.
    require(before == after, 'Shared function group changed')
    group = struct.unpack('<113I', before)
    require([group[i] for i in (0, 16, 32)] == [0x100c106b, 0x443314e4, 0x5f7114e4]
            and [group[i] & 0xffff for i in (1, 17, 33)] == [2, 2, 0]
            and group[48] & 1 == 0 and all(route & 0x80000000 == 0 for route in group[49:]),
            'Group identity/COMMAND/MSI/RID admission failed')
    receipt = native.get('snapshot', {})
    require(native.get('released') is True and native.get('ticket', 0) > 0
            and receipt.get('sha256') == sha(frame) and receipt.get('bytes') == len(frame)
            and receipt.get('flags') == 31 and receipt.get('crc32_valid') is True,
            'Snapshot is not bound to the supplied native acceptance')
    actual = native.get('actual', {})
    require(all(actual.get(key) is True for key in (
        'complete_unique_topology', 'all368_native_halfword_loads',
        'final_selector_and_shared_function_group_audit', 'private_RAM_file_save_readback_ACK',
        'OTP_tuple_parse')), 'Required native receipts absent')
    require(all(not changed for changed in native.get('source_after', {}).values())
            and bool(native.get('source_after')),
            'Native frozen-source check absent or changed')
    erom = frame[96 + GROUP:96 + GROUP + count * 4]
    result = subprocess.run([str(checker.resolve())], input=erom, capture_output=True, timeout=5)
    require(result.returncode == 0 and len(result.stdout) <= 32768,
            'Production bounded topology projection rejected EROM')
    topology = json.loads(result.stdout)
    require(topology['words'] == count and topology['component_count'] == components
            and topology['gci_base'] == word(28) and topology['otp_halfwords'] == 368,
            'Topology projection differs from private capture')
    otp = frame[96 + GROUP + count * 4:96 + GROUP + count * 4 + 736]
    return topology, parse_otp(otp), {'frame_sha256': sha(frame), 'erom_sha256': sha(erom),
                                    'otp_sha256': sha(otp), 'native_ticket': native['ticket']}


def boot_inputs(directory):
    manifest, manifest_record = json_input(directory / 'manifest.json')
    require(manifest.get('chip') == 0x8112
            and manifest.get('host_tools', {}).get('m1n1_revision') == M1N1
            and manifest['host_tools'].get('linux_revision') == LINUX_DTS,
            'Boot source/device does not match pinned J413 input')
    names = {
        'antenna': '/arm-io/wlan:wifi-antenna-sku-info',
        'calibration': '/arm-io/wlan:wifi-calibration-msf',
        'mac': '/chosen:mac-address-wifi0', 'board_id': '/chosen:board-id',
    }
    data, evidence = {}, {}
    for name, property_name in names.items():
        entry = manifest.get('fields', {}).get(property_name, {})
        filename = entry.get('file', '')
        require(filename and PurePosixPath(filename).name == filename and '\\' not in filename,
                'Unsafe or missing boot-data filename')
        path = directory / filename
        require(path.resolve().is_relative_to(directory.resolve()), 'Boot-data link escapes input')
        value = read(path, 65536)
        require(len(value) == entry.get('bytes') and sha(value) == entry.get('sha256'),
                'Boot-data length/hash changed')
        data[name], evidence[name] = value, record(path, value)
    require(len(data['board_id']) == 4 and struct.unpack('<I', data['board_id'])[0] == 0x28,
            'First admission requires observed J413 board-id0x28')
    require(len(data['antenna']) == 16 and b'\0' in data['antenna'][8:16], 'Invalid antenna layout')
    antenna = component(data['antenna'][8:16].split(b'\0', 1)[0].decode('ascii'))
    require(antenna != 'XX', 'DTS placeholder antenna is not an observed input')
    mac = data['mac']
    require(len(mac) == 6 and mac[0] & 1 == 0 and mac != bytes(6)
            and mac != bytes.fromhex('00904cc51238'), 'Invalid or template platform MAC')
    require(len(data['calibration']) > 0, 'Platform calibration is required')
    return antenna, evidence, manifest_record


def filename_candidates(identity, antenna, suffix):
    module, vendor, version = (identity[key] for key in ('module', 'vendor', 'version'))
    variants = [f'{BOARD}-{module}-{vendor}-{version}-{antenna}',
                f'{BOARD}-{module}-{vendor}-{version}', f'{BOARD}-{module}-{vendor}',
                f'{BOARD}-{module}', f'{BOARD}-{antenna}', BOARD]
    return [f'brcm/brcmfmac4387c2-pcie.{value}.{suffix}' for value in variants] + [
        f'brcm/brcmfmac4387c2-pcie.{suffix}']


def indexed(entries, key):
    result = {}
    for entry in entries:
        name = entry[key]
        require(name not in result and '..' not in PurePosixPath(name).parts
                and not PurePosixPath(name).is_absolute(), 'Duplicate/unsafe asset identity')
        require(isinstance(entry.get('bytes'), int) and entry['bytes'] > 0
                and re.fullmatch('[0-9a-f]{64}', entry.get('sha256', '')),
                'Invalid asset inventory record')
        result[name] = entry
    return result


def coverage(manifest, directory, identity, antenna):
    require(manifest.get('passed') is True and manifest.get('candidate_only') is True
            and manifest.get('selected_firmware') is None and manifest.get('installer_pin') == INSTALLER
            and manifest.get('script_sha256') == EXTRACTION_SCRIPT_SHA256
            and manifest.get('image', {}).get('sha384') == BASESYSTEM_SHA384
            and manifest.get('sources', {}).get('asahi_firmware/wifi.py', {}).get('sha256') == WIFI_SOURCE_SHA256,
            'Unqualified Apple source/preprocessing inventory')
    raw = indexed(manifest['inventory'], 'source')
    candidates = indexed(manifest['candidates'], 'candidate')
    base = 'C-4387__s-C2/'
    exact = {
        'bin': base + f'hokkaido-{antenna}.trx',
        'clm_blob': base + f'hokkaido-{antenna}.clmb',
        'txcap_blob': base + f'hokkaido-{antenna}.txcb',
        'txt': base + f'P-hokkaido-{antenna}_M-{identity["module"]}_V-{identity["vendor"]}__m-{identity["version"]}.txt',
    }
    result = {}
    for suffix, exact_name in exact.items():
        require(exact_name in raw, 'Exact observed antenna/module raw asset absent')
        names = filename_candidates(identity, antenna, suffix)
        chosen = next((name for name in names if name in candidates), None)
        require(chosen is not None, 'No preprocessed candidate for observed identity')
        candidate = candidates[chosen]
        representative = raw.get(candidate['source'])
        require(representative is not None and
                (representative['bytes'], representative['sha256']) ==
                (raw[exact_name]['bytes'], raw[exact_name]['sha256']),
                'Fallback lacks exact raw-input content equivalence')
        path = directory / chosen
        require(path.resolve().is_relative_to(directory.resolve()), 'Candidate link escapes input')
        data = read(path, 16 << 20)
        require(len(data) == candidate['bytes'] and sha(data) == candidate['sha256'],
                'Candidate bytes differ from qualified preprocessing inventory')
        if suffix != 'txt':
            require((len(data), sha(data)) == (raw[exact_name]['bytes'], raw[exact_name]['sha256']),
                    'Binary candidate is not the exact raw asset content')
        else:
            # Raw input was already deleted after verified extraction. Exact
            # and representative raw hashes are equal; the qualified pinned
            # process_nvram transform therefore has the same output for both.
            text = data.decode('ascii')
            require(text.endswith('\n') and all('=' in line and line.split('=', 1)[0].strip() ==
                    line.split('=', 1)[0] for line in text.splitlines()),
                    'Candidate is not normalized NVRAM text')
        result[suffix] = {
            'ordered_filename_candidates': names, 'resolved_index': names.index(chosen),
            'resolved_file': record(path, data), 'exact_raw_input': raw[exact_name],
            'preprocessing_representative': representative,
            'coverage': ('equal raw input under pinned deterministic process_nvram'
                         if suffix == 'txt' else 'exact raw binary bytes'),
        }
    return result


def admit(args):
    frame = read(args.capture, MAX_FRAME)
    native, native_record = json_input(args.native_acceptance)
    topology, identity, capture_record = capture(frame, native, args.topology_check)
    antenna, boot, boot_manifest = boot_inputs(args.boot_data)
    manifest, asset_manifest = json_input(args.asset_manifest)
    assets = coverage(manifest, args.candidates, identity, antenna)
    return {
        'classification': 'OFFLINE_J413_ASSET_COVERAGE_ADMITTED',
        'passed': True,
        'scope': 'Offline data and asset coverage, bound to separately supplied native acceptance.',
        'script': record(Path(__file__), Path(__file__).read_bytes()),
        'topology_checker': record(args.topology_check, read(args.topology_check, 16 << 20)),
        'capture': {**record(args.capture, frame), **capture_record},
        'native_acceptance': native_record, 'boot_manifest': boot_manifest,
        'asset_manifest': asset_manifest, 'topology': topology,
        'identity': {'chip': '0x4387', 'revision': 7, 'board': BOARD, 'board_id': '0x28',
                     'antenna': antenna, **identity},
        'private_platform_inputs': boot, 'assets': assets,
        'pinned_semantics': {'linux_driver': LINUX_DRIVER, 'linux_j413_dts': LINUX_DTS,
                             'm1n1': M1N1, 'installer': INSTALLER,
                             'actual_extraction_script_sha256': EXTRACTION_SCRIPT_SHA256},
        'required_next_steps': [
            'Implement and verify platform-MAC NVRAM packing, padding and length token.',
            'Keep the per-machine calibration blob as a separate calload/calload_status input.',
            'Provide native PCIe DART/MSI/shared-function DMA and retained-on-fault stop authority.',
            'Independently qualify firmware startup and CLM/Txcap/calibration acknowledgements before RF.',
        ],
        'firmware_load_admitted': False, 'RF_admitted': False, 'DMA_admitted': False,
        'limits': [
            'A host receipt or CRC does not itself prove native provenance.',
            'The native acceptance is an external evidence input, not an authenticated capability.',
            'NVRAM output equivalence uses the retained raw inventory and qualified preprocessing receipt; raw files are not re-read.',
            'No NVRAM device blob, firmware upload, signature validation, legal channel policy or network operation is produced.',
            'No device access or modifications to hallow, its disks, production sources or capabilities.',
        ],
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ('capture', 'native-acceptance', 'boot-data', 'asset-manifest', 'candidates', 'topology-check', 'out'):
        parser.add_argument('--' + name, type=Path, required=True)
    args = parser.parse_args()
    require(not args.out.exists(), 'Use a new output receipt path')
    result = admit(args)
    args.out.parent.mkdir(parents=True, exist_ok=True)
    with args.out.open('x') as file:
        json.dump(result, file, indent=2)
        file.write('\n')
    print('Offline J413 asset coverage admitted; firmware, DMA and RF remain unadmitted.')


if __name__ == '__main__':
    main()
