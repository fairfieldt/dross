#!/usr/bin/env python3
"""Measure an ordinary Ladybird on a desktop already started by cargo xtask run.

This controller neither boots a machine nor takes a hardware lease. The standard
platform session owns both. Ship the `ladybird-cpu` test catalog first; it names
the same executable with no GPU reach. Remove that catalog with ship.py --apps
afterward, and finish the platform session with cargo xtask stop.
"""
import argparse
import hashlib
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import re
import shlex
import statistics
import subprocess
import threading
import time
from urllib.parse import parse_qs, urlsplit
import uuid

HERE = Path(__file__).resolve().parent
PAGE = HERE / 'src/graphics-benchmark.html'
FRAMES, PASSES, PIXELS = 180, 8, 320 * 240
PLATFORMS = {'indite': ('indite-installed', 'run/READY.json'),
             'deck': ('deck-sd', 'READY.json'), 'hallow': ('hallow-ram', 'READY.json')}


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def save(path, value):
    path.write_text(json.dumps(value, indent=2) + '\n')


def page_valid(report, token):
    contexts = report.get('contexts', [])
    return (report.get('run') == token and report.get('complete') is True and not report.get('error')
        and report.get('frames') == FRAMES and report.get('passes') == PASSES
        and report.get('rafCallbacks') == FRAMES and 0 < report.get('elapsedMs', 0) <= 35_000
        and [ctx.get('version') for ctx in contexts] == [1, 2]
        and all(ctx.get('drawCalls') == (FRAMES + 2) * PASSES
                and ctx.get('successfulFinishes') == FRAMES + 2 and ctx.get('readbacks') == 1
                and ctx.get('finalPixels') == PIXELS for ctx in contexts)
        and [ctx.get('finalColor') for ctx in contexts] == [[42, 126, 210], [210, 126, 42]])


def native_evidence(text, hardware):
    identities = [{'name': name, 'hardware': value == 'true'} for name, value in
                  re.findall(r'ladybird-graphics: backend=(\S+) hardware=(true|false)', text)]
    retirements = [dict(zip(('contexts', 'drains', 'hardware'), map(int, values))) for values in
                  re.findall(r'ladybird-graphics: retired contexts=(\d+) completed-drains=(\d+) hardware=(\d+)', text)]
    calls = [dict(operation=op, count=int(count), total_ns=int(total), max_ns=int(maximum)) for op, count, total, maximum in
             re.findall(r'ladybird-graphics: driver-call (\S+) (\d+) (\d+) (\d+)', text)]
    presentation = [dict(zip(('submitted', 'acknowledged', 'page_frames', 'elapsed_ns', 'first_submit_ns', 'last_ack_ns', 'pending'), map(int, values)))
        for values in re.findall(r'ladybird-presentation: submitted=(\d+) acknowledged=(\d+) page-frames=(\d+) elapsed-ns=(\d+) first-submit-ns=(\d+) last-ack-ns=(\d+) pending=(\d+)', text)]
    compositor_exits = list(map(int, re.findall(r'ladybird: compositor retired status=(-?\d+)', text)))
    browser_exits = list(map(int, re.findall(r'launcher: checked-exit program=oscar-ladybird status=(-?\d+)', text)))
    identity_ok = bool(identities) and all(item['hardware'] == hardware and
        (item['name'] in ('zink/radv', 'zink/honeykrisp') if hardware else item['name'] == 'softpipe') for item in identities)
    work = {op: sum(item['count'] for item in calls if item['operation'] == op) for op in ('SubmitSuccess', 'WaitSuccess')}
    work_ok = all(count > 0 if hardware else count == 0 for count in work.values())
    retired_ok = bool(retirements) and any(item['contexts'] > 0 for item in retirements) and all(
        item['hardware'] == int(hardware) and item['drains'] >= item['contexts'] for item in retirements)
    presented_ok = bool(presentation) and all(item['submitted'] == item['acknowledged'] > 0 and
        item['page_frames'] > 0 and item['pending'] == 0 and item['elapsed_ns'] > 0 and
        0 < item['first_submit_ns'] <= item['last_ack_ns'] for item in presentation)
    errors = [line for line in text.splitlines() if any(marker in line for marker in
        ('GPU_CUSTODY_RETAINED', 'live contexts at shutdown', 'ladybird-graphics: completion failed:',
         'software compositor ended without retirement', 'did not close in time; ending it', 'retaining graphics ownership'))]
    exited_ok = bool(compositor_exits) and bool(browser_exits) and all(status == 0 for status in compositor_exits + browser_exits)
    return dict(valid=identity_ok and work_ok and retired_ok and presented_ok and exited_ok and not errors,
        identities=identities, retirements=retirements, driver_calls=calls, successful_work=work,
        presentation=presentation, compositor_exits=compositor_exits, browser_exits=browser_exits, errors=errors,
        note='Native window ACKs prove accepted presentation; page rAF callbacks do not. Driver counters prove owner work, not scanout.')


def log_delta(before, after):
    """A bounded kernel ring may discard its prefix between snapshots."""
    first, second = before.splitlines(), after.splitlines()
    for count in range(min(len(first), len(second)), 0, -1):
        if first[-count:] == second[:count]:
            return '\n'.join(second[count:]) + '\n'
    if not first:
        return after
    raise RuntimeError('kernel log snapshots have no overlap; retain the logs and rerun with continuous capture')


def session_ticket(target, session, ready_path, environment):
    method, relative_ready = PLATFORMS[target]
    if session.get('run') != method or ready_path.resolve() != (Path(session['out']) / relative_ready).resolve():
        raise ValueError('READY must belong to the named target and active standard session')
    ticket_path = ready_path.parent / 'ticket.json'
    ticket = int(json.loads(ticket_path.read_text())['ticket']['id'])
    if environment.get('GPUQ_TICKET') != str(ticket):
        raise ValueError(f'run inside this existing session lease: gpuq --on {target} run {ticket} -- python3 {__file__} ...')
    return ticket, ticket_path


def ssh_command(host, key, known_hosts, host_key_alias=None):
    command = ['ssh', '-F', '/dev/null', '-oBatchMode=yes', '-oIdentitiesOnly=yes', '-oIdentityAgent=none',
               '-oStrictHostKeyChecking=yes', '-oUserKnownHostsFile=' + str(known_hosts), '-oConnectTimeout=10']
    if host_key_alias is not None:
        command += ['-oHostKeyAlias=' + host_key_alias]
    return [*command, '-i', str(key), host]


def guest_source(text, expected):
    build = json.loads(text)
    if not isinstance(build, dict) or build.get('source_sha') != expected:
        raise ValueError('live guest /etc/dross-build.json does not match the tested source')
    return build


class Reports:
    def __init__(self, out):
        self.out, self.lock, self.pending = out, threading.Condition(), {}

    def handler(self):
        state = self

        class Handler(BaseHTTPRequestHandler):
            protocol_version = 'HTTP/1.1'

            def respond(self, status, body, content_type='text/plain'):
                self.send_response(status)
                self.send_header('Content-Type', content_type)
                self.send_header('Content-Length', str(len(body)))
                self.send_header('Cache-Control', 'no-store')
                self.end_headers()
                self.wfile.write(body)

            def do_GET(self):
                path = urlsplit(self.path)
                token = parse_qs(path.query).get('run', [''])[0]
                with state.lock:
                    authorized = token in state.pending
                if path.path == '/benchmark' and authorized:
                    self.respond(200, PAGE.read_bytes(), 'text/html; charset=utf-8')
                else:
                    self.respond(404, b'not found\n')

            def do_POST(self):
                path = urlsplit(self.path)
                token = parse_qs(path.query).get('run', [''])[0]
                try:
                    length = int(self.headers.get('Content-Length', '0'))
                    if not 0 < length <= 16_384 or path.path != '/report':
                        raise ValueError('invalid report size or path')
                    report = json.loads(self.rfile.read(length))
                    with state.lock:
                        if token not in state.pending or state.pending[token] is not None:
                            raise ValueError('unknown or duplicate run')
                        state.pending[token] = report
                        state.lock.notify_all()
                    save(state.out / f'{token}-page.json', report)
                    self.respond(200, b'ok\n')
                except (ValueError, TypeError) as error:
                    self.respond(400, str(error).encode())

            def log_message(self, fmt, *args):
                with state.lock, (state.out / 'http.jsonl').open('a') as log:
                    log.write(json.dumps(dict(time=time.time(), client=self.client_address[0], message=fmt % args)) + '\n')

        return Handler

    def wait(self, token, check=lambda: None):
        until = time.monotonic() + 75
        while True:
            check()
            with self.lock:
                if self.pending[token] is not None:
                    return self.pending[token]
                remaining = until - time.monotonic()
                if remaining <= 0:
                    raise TimeoutError('ordinary browser did not report the bounded animation')
                self.lock.wait(min(remaining, 1))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--target', choices=PLATFORMS, required=True)
    parser.add_argument('--session', type=Path, required=True, help='Active standard platform session.json')
    parser.add_argument('--ready', type=Path, required=True, help='Its standard READY.json')
    parser.add_argument('--source', required=True, help='Exact tested source SHA')
    parser.add_argument('--bind', required=True, help='Private controller address reachable from this desktop')
    parser.add_argument('--port', type=int, required=True)
    parser.add_argument('--public-url', required=True, help='HTTP origin using that reachable address or hostname')
    parser.add_argument('--ssh-host', required=True)
    parser.add_argument('--ssh-key', type=Path, required=True)
    parser.add_argument('--known-hosts', type=Path, required=True)
    parser.add_argument('--host-key-alias', help='Host alias used by the standard session known-hosts file')
    parser.add_argument('--out', type=Path, required=True)
    args = parser.parse_args()
    out = args.out.resolve()
    if 'target' in out.parts:
        parser.error('retain evidence in the primary checkout results/')
    origin = urlsplit(args.public_url)
    if origin.scheme != 'http' or not origin.hostname or origin.path not in ('', '/') or origin.query or origin.fragment:
        parser.error('--public-url must be the reachable HTTP origin of this private fixture server')
    session, ready = json.loads(args.session.read_text()), json.loads(args.ready.read_text())
    if session.get('source') != args.source or args.source not in (ready.get('source'), ready.get('native_source_report')):
        parser.error('standard session and READY must match the tested source')
    try:
        ticket, ticket_path = session_ticket(args.target, session, args.ready, os.environ)
    except (OSError, KeyError, ValueError) as error:
        parser.error(str(error))
    out.mkdir(parents=True, exist_ok=False)
    for name, path in [('session.json', args.session), ('READY.json', args.ready), ('ticket.json', ticket_path), ('page.html', PAGE)]:
        (out / name).write_bytes(path.read_bytes())
    ssh = ssh_command(args.ssh_host, args.ssh_key, args.known_hosts, args.host_key_alias)
    commands = []
    lease_checks = []
    last_lease_check = 0

    def check_lease(allow_yield=False, force=False):
        nonlocal last_lease_check
        if not force and time.monotonic() - last_lease_check < 10:
            return
        reply = subprocess.run(['gpuq', '--on', args.target, '--json', 'status', str(ticket)],
                               capture_output=True, text=True, timeout=12, check=True)
        state = json.loads(reply.stdout)
        lease_checks.append(state)
        own = state.get('you') or {}
        if own.get('id') != ticket or own.get('state') != 'running' or (own.get('yield_requested') and not allow_yield):
            raise RuntimeError('standard session lease ended or requested yield; stop this benchmark')
        last_lease_check = time.monotonic()

    def remote(command, name, cleanup=False):
        check_lease(allow_yield=cleanup, force=True)
        commands.append(dict(command=[*ssh, command], output=name))
        reply = subprocess.run([*ssh, command], capture_output=True, timeout=35)
        (out / name).write_bytes(reply.stdout + reply.stderr)
        if reply.returncode:
            raise RuntimeError(f'guest command failed: {name}, status {reply.returncode}')
        return reply.stdout.decode(errors='replace')

    reports, records, error = Reports(out), [], None
    server = ThreadingHTTPServer((args.bind, args.port), reports.handler())
    server.daemon_threads = True
    worker = threading.Thread(target=server.serve_forever, daemon=True)
    worker.start()
    log_command = 'if test -x /usr/bin/logdump; then /usr/bin/logdump; else /usr/bin/kmsg; fi'
    try:
        # Alternation limits systematic warm-cache / clock-order bias.
        for iteration in range(3):
            for hardware in (False, True):
                app = 'ladybird' if hardware else 'ladybird-cpu'
                token = f'{app}-{iteration}-{uuid.uuid4().hex[:12]}'
                url = args.public_url.rstrip('/') + '/benchmark?run=' + token
                # READY is immutable; a later reboot must not silently change the tested image.
                live_build = guest_source(remote('cat /etc/dross-build.json', token + '-build.json'), args.source)
                before = remote(log_command, token + '-before.log')
                with reports.lock:
                    reports.pending[token] = None
                started = time.monotonic()
                report = None
                opened = False
                try:
                    remote('open ' + app + ' ' + shlex.quote(url), token + '-open.log')
                    opened = True
                    report = reports.wait(token, check_lease)
                finally:
                    if opened:
                        remote('close ' + app, token + '-close.log', cleanup=True)
                native = None
                for attempt in range(20):
                    after = remote(log_command, f'{token}-after-{attempt}.log')
                    delta = log_delta(before, after)
                    native = native_evidence(delta, hardware)
                    if native['valid']:
                        (out / (token + '-native.log')).write_text(delta)
                        break
                    time.sleep(.5)
                record = dict(run=token, app=app, hardware_expected=hardware, source=args.source,
                    live_build=live_build, url=url, page=report, native=native, controller_elapsed_s=time.monotonic()-started,
                    passed=page_valid(report, token) and native['valid'])
                save(out / (token + '-result.json'), record)
                records.append(record)
                if not record['passed']:
                    raise RuntimeError('page/readback/owner work/presentation acceptance failed: ' + token)
    except BaseException as failure:
        error = repr(failure)
        raise
    finally:
        server.shutdown()
        server.server_close()
        worker.join()
        comparisons = {}
        for hardware, name in [(False, 'software'), (True, 'hardware')]:
            values = [item['page']['elapsedMs'] for item in records if item['passed'] and item['hardware_expected'] == hardware]
            comparisons[name] = dict(samples=len(values), page_elapsed_ms=values,
                                     median_page_elapsed_ms=statistics.median(values) if values else None)
        if all(item['samples'] == 3 for item in comparisons.values()):
            comparisons['software_over_hardware_wall_ratio'] = comparisons['software']['median_page_elapsed_ms'] / comparisons['hardware']['median_page_elapsed_ms']
        save(out / 'result.json', dict(source=args.source, target=args.target, ticket=ticket,
            lease_checks=lease_checks, passed=error is None and len(records) == 6,
            error=error, records=records, comparisons=comparisons, commands=commands,
            evidence=[dict(path=str(path), sha256=digest(path)) for path in sorted(out.iterdir()) if path.is_file()],
            scope='Ordinary browser page, exact WebGL readback, native presentation ACKs and owner submission/completion. Physical scanout requires separate captured evidence.'))


if __name__ == '__main__':
    main()
