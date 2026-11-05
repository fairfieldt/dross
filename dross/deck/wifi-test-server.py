#!/usr/bin/env python3
"""Run the fixed Wi-Fi proof client from an interactive Terminal session."""
import fcntl
import hashlib
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import re
import selectors
import shutil
import signal
import subprocess
import sys
import threading
import time
from urllib.parse import parse_qs, urlsplit
import uuid

ROOT = Path(__file__).resolve().parents[2]
BIND, PORT = '100.101.45.117', 8767
URL = 'http://ms.tdf.sh:8767'
TARGET = '192.168.0.94'
CLIENT = ROOT / 'target/deck-wifi-host-client-diag-1/pm-echo-client.py'
CLIENT_SHA256 = '2c28fec032a53f5c9a6440aedf34215297f0dede07e96ae9a2ec497466a480ef'
OUTPUT = ROOT / 'target/deck-wifi-terminal-proof'
TIMEOUT, STOP_GRACE, DRAIN_GRACE = 550, 3, 1
LOG_LIMIT, REPORT_LIMIT, HISTORY_LIMIT = 65536, 65536, 8
JOB_ID = re.compile(r'[0-9a-f]{32}\Z')
SERVICE = 'deck-wifi-proof-v1'


def write_json(path, value):
    temporary = path.with_name('.' + path.name + '.tmp')
    temporary.write_text(json.dumps(value, indent=2) + '\n')
    temporary.replace(path)


class Proofs:
    # Dependency injection is for CPU-only tests; none is exposed over HTTP/CLI.
    def __init__(self, output=OUTPUT, client=CLIENT, expected=CLIENT_SHA256,
                 spawn=subprocess.Popen, timeout=TIMEOUT):
        self.output, self.client, self.expected = Path(output), Path(client), expected
        self.spawn, self.timeout = spawn, timeout
        self.lock = threading.RLock()
        self.active, self.latest, self.closed = None, None, False
        self.jobs = {}
        self.output.mkdir(parents=True, mode=0o700, exist_ok=True)
        if self.output.is_symlink() or self.output.stat().st_uid != os.getuid():
            raise ValueError('invalid proof output directory')
        self.output.chmod(0o700)
        self.lease = os.open(self.output / 'server.lock', os.O_CREAT | os.O_RDWR | os.O_NOFOLLOW, 0o600)
        try:
            fcntl.flock(self.lease, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BaseException:
            os.close(self.lease)
            raise
        self.source_hash = hashlib.sha256(Path(__file__).read_bytes()).hexdigest()
        try:
            self._load()
        except BaseException:
            os.close(self.lease)
            raise

    def _load(self):
        for directory in self.output.iterdir():
            if not JOB_ID.fullmatch(directory.name) or directory.is_symlink() or not directory.is_dir():
                continue
            try:
                status_path = directory / 'status.json'
                if status_path.stat().st_size > REPORT_LIMIT:
                    continue
                status = json.loads(status_path.read_text())
                if (not isinstance(status, dict) or status.get('service') != SERVICE
                        or status.get('job') != directory.name
                        or not isinstance(status.get('started_at'), (int, float))):
                    continue
                if status.get('state') == 'running':
                    status.update(state='interrupted', passed=False,
                                  error='Previous server ended; this job was not restarted.')
                    write_json(status_path, status)
                self.jobs[directory.name] = {'status': status, 'directory': directory}
            except (OSError, ValueError):
                continue
        self._prune()
        if self.jobs:
            self.latest = max(self.jobs, key=lambda key: self.jobs[key]['status']['started_at'])

    def _prune(self):
        oldest = sorted(self.jobs, key=lambda key: self.jobs[key]['status']['started_at'])
        for key in oldest[:-HISTORY_LIMIT]:
            if key != self.active:
                shutil.rmtree(self.jobs.pop(key)['directory'])

    def _validate_client(self):
        if self.client.is_symlink() or not self.client.is_file():
            raise ValueError('Frozen proof client is missing or is a symlink.')
        data = self.client.read_bytes()
        digest = hashlib.sha256(data).hexdigest()
        if digest != self.expected:
            raise ValueError('Frozen proof client SHA256 does not match.')
        return data

    def health(self):
        with self.lock:
            try:
                self._validate_client()
                ready, error = not self.closed, None
            except (OSError, ValueError) as failure:
                ready, error = False, str(failure)
            return (200 if ready else 503), {'ready': ready, 'target': TARGET,
                    'client_sha256': self.expected, 'active_job': self.active,
                    'last_job': self.latest, 'error': error}

    def start(self):
        with self.lock:
            if self.closed:
                return 503, {'error': 'Server is stopping.'}
            if self.active is not None:
                return 409, self._status(self.active)
            try:
                client_bytes = self._validate_client()
            except (OSError, ValueError) as failure:
                return 503, {'error': str(failure)}
            key = uuid.uuid4().hex
            directory = self.output / key
            directory.mkdir(mode=0o700)
            client_copy = directory / 'pm-echo-client.py'
            client_copy.write_bytes(client_bytes)
            client_copy.chmod(0o400)
            status = {'service': SERVICE, 'job': key, 'state': 'running', 'passed': False,
                      'target': TARGET, 'started_at': time.time(), 'ended_at': None,
                      'timeout_seconds': self.timeout,
                      'client_sha256': hashlib.sha256(client_bytes).hexdigest(),
                      'frozen_client': str(self.client), 'job_client': str(client_copy),
                      'server_source_sha256': self.source_hash,
                      'python_executable': sys.executable, 'returncode': None,
                      'stdout_bytes': 0, 'stderr_bytes': 0,
                      'stdout_truncated': False, 'stderr_truncated': False}
            job = {'status': status, 'directory': directory, 'stop': threading.Event()}
            self.jobs[key], self.latest = job, key
            self.active = key
            write_json(directory / 'status.json', status)
            command = [sys.executable, str(client_copy), TARGET, str(directory / 'report.json')]
            try:
                # The child retains the same flock lease: a server crash cannot
                # permit a replacement server to start another overlapping proof.
                process = self.spawn(command, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                                     stderr=subprocess.PIPE, start_new_session=True,
                                     close_fds=True, pass_fds=(self.lease,), cwd=directory)
            except Exception as failure:
                status.update(state='failed', ended_at=time.time(),
                              error=f'{type(failure).__name__}: {failure}')
                self.active = None
                write_json(directory / 'status.json', status)
                self._prune()
                return 500, dict(status)
            job['process'] = process
            status['pid'] = process.pid
            thread = threading.Thread(target=self._watch, args=(key,), daemon=True)
            job['thread'] = thread
            try:
                thread.start()
            except RuntimeError as failure:
                self._stop(process)
                process.stdout.close()
                process.stderr.close()
                status.update(state='failed', ended_at=time.time(), returncode=process.poll(),
                              error=f'{type(failure).__name__}: {failure}')
                if process.poll() is not None:
                    self.active = None
                write_json(directory / 'status.json', status)
                return 500, dict(status)
            self._prune()
            return 202, dict(status)

    @staticmethod
    def _stop(process):
        if process.poll() is None:
            try:
                process.send_signal(signal.SIGINT)
            except ProcessLookupError:
                pass
            try:
                process.wait(timeout=STOP_GRACE)
            except subprocess.TimeoutExpired:
                process.kill()
                process.wait(timeout=1)

    def _watch(self, key):
        job = self.jobs[key]
        process, directory = job['process'], job['directory']
        deadline, reason, failure = time.monotonic() + self.timeout, None, None
        selector, streams = selectors.DefaultSelector(), {}
        try:
            for name in ('stdout', 'stderr'):
                pipe = getattr(process, name)
                log = (directory / (name + '.log')).open('wb', buffering=0)
                streams[name] = (pipe, log)
                selector.register(pipe, selectors.EVENT_READ, name)
            drain_until = None
            while selector.get_map() or process.poll() is None:
                if process.poll() is None and (job['stop'].is_set() or time.monotonic() >= deadline):
                    reason = 'stopped' if job['stop'].is_set() else 'timed_out'
                    self._stop(process)
                if process.poll() is not None:
                    if drain_until is None:
                        drain_until = time.monotonic() + DRAIN_GRACE
                    if time.monotonic() >= drain_until:
                        break
                for event, _ in selector.select(timeout=0.1):
                    name = event.data
                    pipe, log = streams[name]
                    data = os.read(pipe.fileno(), 16384)
                    if not data:
                        selector.unregister(pipe)
                        continue
                    with self.lock:
                        before = job['status'][name + '_bytes']
                        job['status'][name + '_bytes'] += len(data)
                        job['status'][name + '_truncated'] = before + len(data) > LOG_LIMIT
                    if before < LOG_LIMIT:
                        log.write(data[:LOG_LIMIT - before])
        except Exception as error:
            failure = f'{type(error).__name__}: {error}'
            try:
                self._stop(process)
            except Exception as error:
                failure += f'; stop: {type(error).__name__}: {error}'
        finally:
            selector.close()
            for pipe, log in streams.values():
                pipe.close()
                log.close()
            with self.lock:
                status = job['status']
                status['returncode'], status['ended_at'] = process.poll(), time.time()
                report, report_error = self._report(directory, discard_large=True)
                status['state'] = reason or ('passed' if not failure and process.poll() == 0
                                            and report and report.get('passed') is True else 'failed')
                status['passed'] = status['state'] == 'passed'
                if failure or report_error:
                    status['error'] = failure or report_error
                if process.poll() is not None:
                    self.active = None
                else:
                    status.update(state='failed_unreaped', passed=False)
                write_json(directory / 'status.json', status)

    @staticmethod
    def _report(directory, discard_large=False):
        path = directory / 'report.json'
        try:
            if path.stat().st_size > REPORT_LIMIT:
                if discard_large:
                    path.unlink()
                return None, 'Report exceeds the size limit.'
            report = json.loads(path.read_text())
            if not isinstance(report, dict):
                return None, 'Invalid proof report.'
            return report, None
        except (OSError, ValueError, RecursionError):
            return None, 'Proof report is absent or incomplete.'

    def _status(self, key):
        job = self.jobs[key]
        return {**job['status'], 'directory': str(job['directory'])}

    def status(self, key=None, result=False):
        with self.lock:
            key = key or self.latest
            if key is None:
                return 200, {'state': 'idle', 'job': None, 'passed': False}
            if not JOB_ID.fullmatch(key) or key not in self.jobs:
                return 404, {'error': 'Unknown job.'}
            value = self._status(key)
            if result:
                directory = self.jobs[key]['directory']
                value['report'], value['report_error'] = self._report(directory)
                for name in ('stdout', 'stderr'):
                    path = directory / (name + '.log')
                    try:
                        with path.open('rb') as stream:
                            value[name] = stream.read(LOG_LIMIT).decode('utf-8', errors='replace')
                    except OSError:
                        value[name] = ''
            return (202 if key == self.active else 200), value

    def close(self):
        with self.lock:
            if self.closed:
                return
            self.closed = True
            job = self.jobs.get(self.active)
            if job:
                job['stop'].set()
        if job and 'process' in job:
            thread = job.get('thread')
            if thread is not None and thread.is_alive():
                thread.join(timeout=STOP_GRACE + DRAIN_GRACE + 3)
            if job['process'].poll() is None:
                self._stop(job['process'])
                if thread is not None and thread.is_alive():
                    thread.join(timeout=2)
        os.close(self.lease)


def route(proofs, method, path, content_length=0, origin=None):
    if len(path) > 256:
        return 414, {'error': 'Path is too long.'}
    url = urlsplit(path)
    if origin is not None or url.scheme or url.netloc or url.fragment or content_length != 0:
        return 400, {'error': 'Only fixed requests without a body or Origin are accepted.'}
    try:
        query = parse_qs(url.query, strict_parsing=True, keep_blank_values=True)
    except ValueError:
        return 400, {'error': 'Invalid query.'}
    if method == 'POST' and url.path == '/run' and not query:
        return proofs.start()
    if method == 'GET' and url.path == '/healthz' and not query:
        return proofs.health()
    if method == 'GET' and url.path in ('/status', '/result'):
        if query and (set(query) != {'job'} or len(query['job']) != 1 or not JOB_ID.fullmatch(query['job'][0])):
            return 400, {'error': 'Invalid job.'}
        return proofs.status(query.get('job', [None])[0], result=url.path == '/result')
    return 404, {'error': 'Unknown endpoint.'}


def handler_for(proofs):
    class Handler(BaseHTTPRequestHandler):
        def setup(self):
            super().setup()
            self.connection.settimeout(5)

        def dispatch(self):
            try:
                if len(self.headers.get_all('Content-Length', [])) > 1:
                    raise ValueError()
                length = int(self.headers.get('Content-Length', '0'))
                if self.headers.get('Transfer-Encoding') is not None:
                    raise ValueError()
                code, value = route(proofs, self.command, self.path, length, self.headers.get('Origin'))
            except ValueError:
                code, value = 400, {'error': 'Invalid request framing.'}
            body = (json.dumps(value) + '\n').encode()
            self.send_response(code)
            self.send_header('Content-Type', 'application/json')
            self.send_header('Content-Length', str(len(body)))
            self.send_header('Cache-Control', 'no-store')
            self.send_header('Connection', 'close')
            self.end_headers()
            self.close_connection = True
            try:
                self.wfile.write(body)
            except (BrokenPipeError, ConnectionResetError):
                pass

        do_GET = dispatch
        do_POST = dispatch

        def log_message(self, *_):
            pass
    return Handler


def main():
    os.umask(0o077)
    proofs = Proofs()
    server = None
    def interrupt(*_):
        raise KeyboardInterrupt()
    for number in (signal.SIGTERM, signal.SIGHUP):
        signal.signal(number, interrupt)
    try:
        if proofs.health()[0] != 200:
            raise ValueError('Frozen proof client is unavailable or changed.')
        server = ThreadingHTTPServer((BIND, PORT), handler_for(proofs))
        server.daemon_threads = True
        print(URL + '/healthz', flush=True)
        print('Leave this running. Press Control-C to stop.', flush=True)
        server.serve_forever()
    except KeyboardInterrupt:
        pass
    finally:
        if server is not None:
            server.server_close()
        proofs.close()


if __name__ == '__main__':
    main()
