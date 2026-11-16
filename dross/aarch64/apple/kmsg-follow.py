#!/usr/bin/env python3
"""Stream a running Dross machine's kernel log to a file on this host, for the whole of a restart or crash test.

One SSH session runs `/usr/bin/kmsg` every second on the machine; each record (`level,seq,usec,-;text`) is written to
OUT once, in order, and flushed at once, so the file holds everything up to the moment the machine stopped answering.
Start it before the test and stop it (Ctrl-C or SIGTERM) after; it exits by itself when the connection drops.

    kmsg-follow.py --host hallow-dross-1 --key ~/.config/dross/apple-m2-20261110/aarch64/test-client OUT
"""
import argparse, re, signal, subprocess, sys, time
from pathlib import Path

RECORD = re.compile(rb'^(\d+),(\d+),(\d+),[^;]*;')


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument('--host', required=True)
    parser.add_argument('--key', type=Path)
    parser.add_argument('--interval', type=float, default=1.0, help='seconds between reads on the machine')
    parser.add_argument('out', type=Path)
    args = parser.parse_args()
    ssh = ['ssh', '-o', 'BatchMode=yes', '-o', 'ConnectTimeout=8', '-o', 'ServerAliveInterval=2',
           '-o', 'ServerAliveCountMax=3', '-o', 'StrictHostKeyChecking=accept-new',
           '-o', f'UserKnownHostsFile={Path.home() / ".ssh/known_hosts.oscar"}']
    if args.key:
        ssh += ['-i', str(args.key.expanduser()), '-o', 'IdentitiesOnly=yes']
    # The loop ends when kmsg fails, as it does once this stream's connection is gone: a loop that outlives its
    # stream reads the whole ring every interval for nobody (five of them cost hallow 8.6% of a core at idle).
    remote = f'while /usr/bin/kmsg; do sleep {args.interval}; done'
    child = subprocess.Popen(ssh + [f'root@{args.host}', remote], stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
    signal.signal(signal.SIGTERM, lambda *_: child.terminate())
    last, written, started = -1, 0, time.monotonic()
    with args.out.open('ab') as out:
        out.write(f'# kmsg-follow {args.host} from {time.strftime("%Y-%m-%dT%H:%M:%S%z")}\n'.encode())
        try:
            for line in child.stdout:
                m = RECORD.match(line)
                if not m:
                    if line.strip() and not written:
                        sys.stderr.write('kmsg-follow: ' + line.decode(errors='replace'))
                    continue
                seq = int(m.group(2))
                # The ring restarts its numbering only at boot; a lower number then means a new boot.
                if seq > last or (last - seq) > 100000:
                    out.write(line)
                    out.flush()
                    last, written = seq, written + 1
        except KeyboardInterrupt:
            child.terminate()
    code = child.wait()
    print(f'kmsg-follow: {written} records in {time.monotonic() - started:.0f} s, last seq {last}; ssh exit {code}',
          file=sys.stderr)


if __name__ == '__main__':
    main()
