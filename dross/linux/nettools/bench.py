#!/usr/bin/env python3
"""Measures a running Dross machine's network from a host on the same LAN, with the tools ship.py --net-tools puts
there: iperf3 each way, this host's ping to it idle and under load, TCP connection setup to this host, and DNS and
HTTPS timings to a far server. Servers here bind to --local only, for the run's length.

  usage: linux/nettools/bench.py --host "$(aarch64/apple/hallow_host.py wifi)" --local 192.168.0.212 --out results/DIR
Writes summary.json and each tool's output to --out."""
import argparse, http.server, json, re, statistics, subprocess, threading, time
from pathlib import Path


SSH = ['ssh', '-T', '-o', 'BatchMode=yes', '-o', 'ConnectTimeout=5']


def ssh(host, command, timeout=120):
    return subprocess.run(SSH + [f'root@{host}', command],
                          capture_output=True, text=True, timeout=timeout)


def ping(host, count, interval):
    done = subprocess.run(['ping', '-n', '-c', str(count), '-i', str(interval), host], capture_output=True, text=True)
    times = [float(t) for t in re.findall(r'time=([\d.]+)', done.stdout)]
    summary = {'sent': count, 'received': len(times)}
    if times:
        times.sort()
        summary.update(min_ms=times[0], median_ms=statistics.median(times), p99_ms=times[int(len(times) * .99) - 1 if len(times) >= 100 else -1],
                       max_ms=times[-1])
    return summary, done.stdout


def iperf(host, local, reverse, seconds, out, name, bind=None):
    server = subprocess.Popen(['iperf3', '-s', '-1', '-B', local, '-p', '5201'], stdout=subprocess.DEVNULL,
                              stderr=subprocess.DEVNULL)
    time.sleep(1)
    try:
        run = ssh(host, f'iperf3 -c {local} -p 5201 -t {seconds} -J' + (' -R' if reverse else '') + (f' -B {bind}' if bind else ''),
                  timeout=seconds + 60)
    finally:
        try:
            server.wait(timeout=10)
        except subprocess.TimeoutExpired:
            server.kill()
    (out / f'{name}.json').write_text(run.stdout + run.stderr)
    try:
        end = json.loads(run.stdout)['end']
        return {'received_mbps': round(end['sum_received']['bits_per_second'] / 1e6, 1),
                'sent_mbps': round(end['sum_sent']['bits_per_second'] / 1e6, 1),
                'retransmits': end['sum_sent'].get('retransmits')}
    except (ValueError, KeyError):
        return {'error': (run.stdout + run.stderr).strip()[-300:]}


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument('--host', required=True, help="the Dross machine's address")
    p.add_argument('--local', required=True, help="this host's address on the machine's LAN")
    p.add_argument('--out', type=Path, required=True)
    p.add_argument('--seconds', type=int, default=10)
    p.add_argument('--pings', type=int, default=1000)
    p.add_argument('--far', default='https://example.com/')
    p.add_argument('--bind', help="the machine's own address to send from, to measure one of its links")
    p.add_argument('--key', type=Path, help="root's private key there, with known_hosts beside it")
    p.add_argument('--host-key-alias', help='the name its host key is known by in that known_hosts')
    a = p.parse_args()
    if a.key:
        SSH.extend(['-o', 'IdentitiesOnly=yes', '-o', 'IdentityAgent=none', '-i', str(a.key),
                    '-o', f'UserKnownHostsFile={a.key.parent / "known_hosts"}'])
    if a.host_key_alias:
        SSH.extend(['-o', f'HostKeyAlias={a.host_key_alias}'])
    a.out.mkdir(parents=True, exist_ok=True)
    summary = {'host': a.host, 'kernel': ssh(a.host, 'uname -r').stdout.strip(), 'when': time.strftime('%Y-%m-%d %H:%M:%S')}

    summary['ping_idle'], text = ping(a.host, a.pings, 0.1)
    (a.out / 'ping-idle.txt').write_text(text)

    for name, reverse in [('iperf-up', False), ('iperf-down', True)]:
        summary[name] = iperf(a.host, a.local, reverse, a.seconds, a.out, name, a.bind)

    # Latency under load: this host's pings while the machine downloads.
    result = {}
    loader = threading.Thread(target=lambda: result.update(iperf(a.host, a.local, True, a.seconds, a.out, 'iperf-loaded', a.bind)))
    loader.start()
    time.sleep(2)
    summary['ping_loaded'], text = ping(a.host, (a.seconds - 4) * 10, 0.1)
    loader.join()
    summary['ping_loaded']['load'] = result
    (a.out / 'ping-loaded.txt').write_text(text)

    # Connection setup to this host: curl's connect time, 20 times in one session.
    class Quiet(http.server.SimpleHTTPRequestHandler):
        def log_message(self, *args):
            pass
    server = http.server.ThreadingHTTPServer((a.local, 0), lambda *x: Quiet(*x, directory=str(a.out)))
    threading.Thread(target=server.serve_forever, daemon=True).start()
    port = server.server_address[1]
    via = f'--interface {a.bind} ' if a.bind else ''
    run = ssh(a.host, f'for i in $(seq 20); do curl -s {via}-o /dev/null -w "%{{time_connect}} %{{time_total}}\\n" '
                      f'http://{a.local}:{port}/summary.json; done')
    server.shutdown()
    (a.out / 'connect.txt').write_text(run.stdout + run.stderr)
    rows = [tuple(map(float, line.split())) for line in run.stdout.splitlines() if line.strip()]
    if rows:
        summary['connect'] = {'count': len(rows), 'median_connect_ms': round(statistics.median(r[0] for r in rows) * 1000, 2),
                              'median_request_ms': round(statistics.median(r[1] for r in rows) * 1000, 2)}

    # A far server: DNS, connect, TLS and the whole request, five times.
    run = ssh(a.host, f'for i in 1 2 3 4 5; do curl -s {via}-o /dev/null -w "%{{time_namelookup}} %{{time_connect}} '
                      f'%{{time_appconnect}} %{{time_total}}\\n" {a.far}; done')
    (a.out / 'far.txt').write_text(run.stdout + run.stderr)
    rows = [tuple(map(float, line.split())) for line in run.stdout.splitlines() if line.strip()]
    if rows:
        keys = ['dns_ms', 'connect_ms', 'tls_ms', 'total_ms']
        summary['far'] = {'url': a.far, **{k: round(statistics.median(r[i] for r in rows) * 1000, 1) for i, k in enumerate(keys)}}

    (a.out / 'summary.json').write_text(json.dumps(summary, indent=1) + '\n')
    print(json.dumps(summary, indent=1))


if __name__ == '__main__':
    main()
