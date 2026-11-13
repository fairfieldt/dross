#!/usr/bin/env python3
"""Bluetooth stage 0 reference reads on the OnePlus 6T over adb (read-only).

Every command's output is filtered in memory: anything shaped like a Bluetooth
or MAC address is replaced, device-name and bonded/paired sections are dropped,
and only lines about state, controller version, firmware and transport are kept.
Raw output is never written to disk.
Usage: android-reference.py MACHINE SERIAL LEASE_ID OUT.json DEVICE_LABEL
"""
import json, re, subprocess, sys, time

ADDR = re.compile(r'(?i)\b[0-9a-f]{2}(?:[:\-_][0-9a-f]{2}){5}\b|\b[0-9a-f]{12}\b')
KEEP = re.compile(r'(?i)(state|enabled|status|soc|rom|patch|firmware|fw|version|lmp|hci|manufacturer|controller|baud|tlv|nvm|crbtfw|crnv|cherokee|wcn|uart|ibs|transport|vendor\.qcom\.bluetooth|bt\.soc|ble|le\s|max.*connect)')
DROP = re.compile(r'(?i)(name|alias|bonded|paired|device.*:|scan.*result|adv|rssi|cod|class of device)')


def adb(machine, serial, lease, *args, timeout=60):
    cmd = ['gpuq', '--on', machine, 'run', str(lease), '--', 'adb', '-s', serial, *args]
    p = subprocess.run(cmd, capture_output=True, text=True, errors='replace', timeout=timeout)
    return p.returncode, p.stdout + p.stderr


BLOB = re.compile(r'^[A-Za-z0-9+/=]{40,}$')


def scrub(text, limit=200):
    kept = []
    for line in text.splitlines():
        line = line.strip()
        # Encoded dumps (e.g. dumpsys metrics protobuf in base64) may hide addresses.
        if not line or BLOB.match(line) or DROP.search(line) or not KEEP.search(line):
            continue
        line = ADDR.sub('<addr>', line)
        kept.append(line[:200])
        if len(kept) >= limit:
            break
    return kept


def main():
    machine, serial, lease, out, label = sys.argv[1:6]
    result = {'device': label, 'taken': time.strftime('%Y-%m-%dT%H:%M:%S%z'),
              'method': f'read-only adb under gpuq {machine} lease {lease}; outputs filtered in memory, addresses replaced, names and paired sections dropped; no settings changed, Bluetooth not toggled',
              'reads': {}}
    reads = {
        'getprop': ['shell', 'getprop'],
        'bt_firmware_ls': ['shell', 'ls', '-l', '/vendor/bt_firmware/image'],
        'platform_devices': ['shell', 'ls', '/sys/bus/platform/devices'],
        'dumpsys_bluetooth_manager': ['shell', 'dumpsys', 'bluetooth_manager'],
        'logcat_bt': ['logcat', '-d', '-b', 'main,system', '-v', 'time', '-t', '20000'],
        'tty_nodes': ['shell', 'ls', '-l', '/dev/ttyHS0', '/dev/ttyHS1', '/dev/ttyMSM0'],
        'kernel_version': ['shell', 'uname', '-a'],
    }
    for key, args in reads.items():
        code, text = adb(machine, serial, lease, *args, timeout=180)
        if key == 'getprop':
            lines = [l for l in scrub(text) if re.search(r'(?i)bluetooth|\bbt\b|\.bt\.|bt_|wcn|cherokee', l)]
        elif key == 'platform_devices':
            lines = [l for l in text.split() if re.search(r'(?i)uart|898000|bt|serial|qup', l)][:50]
        elif key == 'logcat_bt':
            lines = [l for l in scrub(text, 400) if re.search(r'(?i)bt|bluetooth|hci|wcn|soc|patch|rom|tlv|nvm', l)][:120]
        elif key in ('bt_firmware_ls', 'tty_nodes', 'kernel_version'):
            lines = [ADDR.sub('<addr>', l.strip())[:200] for l in text.splitlines() if l.strip()][:60]
        else:
            lines = scrub(text)
        result['reads'][key] = {'exit': code, 'lines': lines}
    result['privacy'] = 'No device names, addresses or advertising data; lines shaped like addresses were replaced before writing.'
    with open(out, 'w') as f:
        json.dump(result, f, indent=1)
        f.write('\n')
    print(json.dumps({k: (v['exit'], len(v['lines'])) for k, v in result['reads'].items()}))


if __name__ == '__main__':
    main()
