#!/usr/bin/env python3
"""Measures hallow's USB devices from the host during a native session: a download over the wired USB Ethernet and a
read of a file on the USB disk, timed with the guest's own clock. The disk is only read.

  usb-throughput.py --ticket ID --out results/.../throughput.json [--megabytes N] [--disk-file PATH] [--command CMD]

Runs under an active hallow lease, while capture-network.py has the desktop up. --command only runs CMD in the guest
and prints what it wrote, to find a file to read. The download is served from this host's address on hallow's network,
for the length of the run."""
import argparse, functools, http.server, json, re, socket, subprocess, threading, time
from pathlib import Path

import hallow_host

CREDENTIALS = Path.home() / '.config/dross/apple-m2-20261110/aarch64'


def ssh_prefix(ticket):
    return ['gpuq', '--on', 'hallow', 'run', str(ticket), '--', 'ssh', '-T', '-o', 'BatchMode=yes', '-o', 'ConnectTimeout=6',
            '-o', 'IdentitiesOnly=yes', '-o', 'IdentityAgent=none', '-o', 'AddKeysToAgent=no', '-o', 'ServerAliveInterval=2',
            '-o', 'ServerAliveCountMax=4', '-o', 'StrictHostKeyChecking=yes', '-o', 'HostKeyAlias=hallow-m2-native',
            '-o', 'UserKnownHostsFile=' + str(CREDENTIALS / 'known_hosts'), '-i', str(CREDENTIALS / 'test-client')]


def address(ticket, wifi=False):
    """The wired link's address, which is what this measures; or with `wifi`, Wi-Fi's, which stays reachable while
    the wired link restarts. Read from hallow over SSH (hallow_host), as both come by DHCP."""
    found = (hallow_host.wifi if wifi else hallow_host.wired)(ssh=ssh_prefix(ticket))
    if not found:
        raise SystemExit(f'usb-throughput: hallow did not say its {"Wi-Fi" if wifi else "wired"} address')
    return found


def ssh(ticket, script, timeout, host, stdin=None):
    command = [*ssh_prefix(ticket), f'root@{host}', script]
    if stdin is not None:
        return subprocess.run(command, input=stdin, capture_output=True, timeout=timeout)
    return subprocess.run(command, capture_output=True, text=True, timeout=timeout)


class Zeros(http.server.BaseHTTPRequestHandler):
    """One body of zeros: the link is measured, not this host's disk."""
    def __init__(self, size, *args):
        self.size = size
        super().__init__(*args)

    def do_GET(self):
        self.send_response(200)
        self.send_header('Content-Length', str(self.size))
        self.end_headers()
        chunk = bytes(1 << 20)
        try:
            for _ in range(self.size >> 20):
                self.wfile.write(chunk)
        except OSError:
            pass

    def log_message(self, *args):
        pass


def interval(text, name):
    """Seconds between the guest's two uptime stamps around a step."""
    stamps = dict(re.findall(rf'^USBT ({name}[01]) ([0-9.]+)$', text, re.M))
    if len(stamps) != 2:
        return None
    return float(stamps[name + '1']) - float(stamps[name + '0'])


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument('--ticket', type=int, required=True)
    parser.add_argument('--out', type=Path)
    parser.add_argument('--megabytes', type=int, default=128)
    parser.add_argument('--download-megabytes', type=int, help='default: --megabytes')
    parser.add_argument('--disk-file', help='a file on the USB disk, at least --megabytes long, as the guest names it')
    parser.add_argument('--command')
    parser.add_argument('--wifi', action='store_true', help='run --command over the Wi-Fi address')
    parser.add_argument('--ship', type=Path, metavar='ELF', help='put ELF at /tmp/services/apple-usbd, so init restarts apple-usbd with it; over the wired link the SSH session ends with the old driver, after the copy')
    args = parser.parse_args()
    if args.ship:
        result = ssh(args.ticket, '/bin/busybox mkdir -p /tmp/services && /bin/busybox cat > /tmp/services/apple-usbd.new && '
                     '/bin/busybox mv /tmp/services/apple-usbd.new /tmp/services/apple-usbd && /bin/busybox ls -l /tmp/services && '
                     # init restarts a service only when asked (initctl); over the wired link this session ends with it.
                     '{ [ -x /usr/bin/initctl ] && /usr/bin/initctl restart apple-usbd; true; }',
                     60, address(args.ticket, args.wifi), args.ship.read_bytes())
        print(result.stdout.decode(errors='replace'), result.stderr.decode(errors='replace')[-500:], end='')
        raise SystemExit(result.returncode)
    if args.command:
        result = ssh(args.ticket, args.command, 60, address(args.ticket, args.wifi))
        print(result.stdout, end='')
        raise SystemExit(result.returncode)
    if not args.out or args.out.exists() or 'results' not in args.out.resolve().parts:
        parser.error('--out must be a new file under results/')
    guest = address(args.ticket)
    # The address this host uses to reach the guest; the guest has no other way to us.
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as probe:
        probe.connect((guest, 9))
        host = probe.getsockname()[0]
    download = args.download_megabytes or args.megabytes
    size = download << 20
    server = http.server.ThreadingHTTPServer((host, 0), functools.partial(Zeros, size))
    threading.Thread(target=server.serve_forever, daemon=True).start()
    url = f'http://{host}:{server.server_address[1]}/zeros'
    script = f'''b=/bin/busybox
stamp() {{ IFS=' ' read -r up idle < /proc/uptime; printf 'USBT %s %s\\n' "$1" "$up"; }}
'''
    if args.disk_file:
        script += f'''stamp disk0
$b dd if='{args.disk_file}' of=/dev/null bs=1048576 count={args.megabytes} 2>&1
printf 'USBT disk-status %s\\n' $?
stamp disk1
'''
    # Last, so a download that stops the network cannot take the disk's result with it.
    script += f'''stamp net0
$b wget -q -O /dev/null {url}
printf 'USBT net-status %s\\n' $?
stamp net1
'''
    # Round trips from this host first: a receive or transmit path that waits on a timer shows here at once.
    ping = subprocess.run(['gpuq', '--on', 'hallow', 'run', str(args.ticket), '--', 'ping', '-c', '20', '-i', '0.2', '-W', '2000', guest],
                          capture_output=True, text=True, timeout=120).stdout
    started = time.time()
    result = ssh(args.ticket, script, 300, guest)
    server.shutdown()
    text = result.stdout
    record = {'megabytes': args.megabytes, 'host_seconds': time.time() - started, 'ssh_status': result.returncode,
              'ping': {'summary': ping.strip().splitlines()[-2:], 'milliseconds': [float(t) for t in re.findall(r'time=([0-9.]+) ms', ping)]},
              'guest_output': text, 'guest_errors': result.stderr[-2000:], 'url': url}
    for name, status in (('net', 'net-status'), ('disk', 'disk-status')):
        seconds = interval(text, name)
        ok = re.search(rf'^USBT {status} 0$', text, re.M) is not None
        if name == 'disk':
            copied = re.search(r'^(\d+)\+0 records in$', text, re.M)
            ok = ok and copied is not None and int(copied[1]) == args.megabytes
        megabytes = download if name == 'net' else args.megabytes
        if seconds and ok:
            record[name] = {'megabytes': megabytes, 'seconds': seconds, 'megabytes_per_second': megabytes / seconds,
                            'megabits_per_second': megabytes * 8 * 1.048576 / seconds}
    record['passed'] = 'net' in record and ('disk' in record or not args.disk_file)
    args.out.parent.mkdir(parents=True, exist_ok=True)
    args.out.write_text(json.dumps(record, indent=2) + '\n')
    print(json.dumps({k: record.get(k) for k in ('ping', 'net', 'disk', 'passed')}, indent=2))
    raise SystemExit(0 if record['passed'] else 1)


if __name__ == '__main__':
    main()
