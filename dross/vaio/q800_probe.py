#!/usr/bin/env python3
"""The VAIO Quadra S4 probe target's controller (`cargo xtask install|run|stop vaio-q800-probe`).

This target is diagnostic-only.  It builds the shared q800 68040 image through the pinned Crusoe TM5800 runtime
(q800_runtime.py), stages the resulting Multiboot1 ELF through the VAIO netboot agent's ACPI S4 cold cycle, and
records what happened.  There is no host-visible guest serial/network channel in the pinned runtime yet, so `run`
never reports the guest desktop ready: a webcam frame, an S4 watchdog return or the netboot agent coming back are
not app readiness.  The readiness parser below exists for a future structured serial/HUD transcript and requires the
build's source SHA, the launcher's catalog list and Notepad window markers from the guest itself.

Diagnostic recovery requirement: the VAIO netboot agent's S4 entry is a cold cycle, but the runtime's ALi M7101
watchdog expiry is a warm reset.  On the physical PCG-C1MSX that warm reset stops at BIOS 0211/F1; the Pi UDC was
not attached, so an on-site built-in keyboard F1 press may be needed before Linux netboot answers again.  Do not
claim a fully automated boot/return loop until the runtime's S4 cold-stop path is verified on hardware; `run`/`stop` retain the
recovery note and never treat a watchdog reset alone as a clean return or app readiness.
"""
from __future__ import annotations

from datetime import datetime, timezone
import hashlib
import json
import os
from pathlib import Path
import re
import shlex
import shutil
import socket
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.parse
import urllib.request

HERE = Path(__file__).resolve().parent
DROSS = HERE.parent
sys.path.insert(0, str(HERE))
from q800_runtime import runtime_pin, verify_runtime_elf

RUNTIME_ARTIFACT = 'vaio-q800.elf'
RUNTIME_MANIFEST = 'vaio-q800.json'
APP_CONF = 'apps.conf'
AGENT_URL = os.environ.get('VAIO_AGENT_URL', 'http://192.168.77.2:8099')
TOKEN_ENV = 'VAIO_AGENT_TOKEN'
TOKEN_FILE = Path.home()/'.config/dross/vaio-agent-token'
STAGE_ARGS = 'mode=stage1-install'
WAKE_SECONDS = 8
MAX_WATCHDOG_SECONDS = 63 * 60
STOP_SLOT = 'D:/dross/kit.kernel'
RECOVERY_REQUIREMENT = ('A loader watchdog expiry is a warm reset and the VAIO BIOS may stop at 0211/F1; an on-site '
                        'F1 press on the built-in keyboard may be required to return to netboot. The runtime S4 '
                        'cold-stop path has not passed hardware qualification; do not claim an automated return.')
S4_NOTE = 'The runtime S4 cold-stop path has not passed hardware qualification; do not claim an automated return.'
STATE_BIOS_F1 = 'bios_0211_f1'
STATE_NTLDR_DROSS = 'ntldr_menu_dross_selected'
STATE_GRUB = 'grub'
STATE_DESKTOP = 'desktop'
STATE_NETBOOT = 'netboot'
STATE_UNKNOWN = 'unknown'
KNOWN_SCREEN_STATES = (STATE_BIOS_F1, STATE_NTLDR_DROSS, STATE_GRUB, STATE_DESKTOP, STATE_NETBOOT)
OCR_TIMEOUT = 10
DIAGNOSTIC_TIMEOUT = 5
FRAME_MAX_AGE = 6.0
STATE_MAX_AGE = 20.0
CONTROLLER_ADDRESS = '192.168.77.1'
AGENT_HOST = '192.168.77.2'
_DEFAULT_CAMERA = object()


class ProbeError(RuntimeError):
    pass


class AgentError(ProbeError):
    pass


class AgentUnavailable(AgentError):
    pass


def stamp() -> str:
    return datetime.now(timezone.utc).strftime('%Y%m%dT%H%M%SZ')


def save_json(path: Path, value) -> None:
    path = Path(path)
    path.parent.mkdir(parents=True, exist_ok=True)
    partial = path.with_name(path.name+'.partial')
    partial.write_text(json.dumps(value, indent=2, sort_keys=True)+'\n')
    partial.replace(path)


def load_json(path: Path):
    try:
        return json.loads(Path(path).read_text())
    except (OSError, ValueError):
        return None


def _log(log, message: str) -> None:
    if log is not None:
        log(message)


def watchdog_regcc(seconds: int) -> int:
    """The ALi M7101 00:11.0:CC regCC value for a bounded session, as the runtime's ALi rules allow."""
    if not isinstance(seconds, int) or seconds <= 0:
        raise ValueError(f'watchdog seconds must be a positive integer, not {seconds!r}')
    if seconds <= 63:
        return 0x40 | seconds
    minutes = (seconds + 59)//60
    if minutes > 63:
        raise ValueError(f'watchdog {seconds} s exceeds the ALi M7101 63-minute maximum '
                         f'({MAX_WATCHDOG_SECONDS} s)')
    return 0x80 | minutes


def watchdog_value(seconds: int) -> str:
    """The full ALi M7101 reg 0xCC value for GRUB's `setpci ... cc.l=<value>:020000ff` (the agent's `wdt`):
    count/unit bits in the low byte plus WDT_RESET_EN (bit 25).  Passing only `85` clears the reset bit in
    GRUB's masked write and never arms the watchdog."""
    return f'{1 << 25 | watchdog_regcc(seconds):08x}'


def default_token() -> str | None:
    token = os.environ.get(TOKEN_ENV, '').strip()
    if token:
        return token
    try:
        token = TOKEN_FILE.read_text().strip()
    except OSError:
        return None
    return token or None


class Agent:
    """The VAIO Linux netboot agent's narrow HTTP interface (status / stage-cycle)."""

    def __init__(self, base_url: str = AGENT_URL, token: str | None = None, timeout: float = 15,
                 opener=None):
        self.base_url = base_url.rstrip('/')
        self.token = default_token() if token is None else token
        self.timeout = timeout
        self.direct_curl = opener is None and sys.platform == 'darwin'
        # Never send a dedicated local machine's payload or token via a proxy.
        self.opener = opener if opener is not None else urllib.request.build_opener(
            urllib.request.ProxyHandler({})).open

    def _request(self, method: str, path: str, data: bytes | None = None, timeout: float | None = None):
        if self.direct_curl:
            # macOS may deny Python's local-network sockets although the
            # controller's curl has access. Bind the dedicated VAIO link.
            seconds = timeout or self.timeout
            command = ['curl', '--noproxy', '*', '--silent', '--show-error',
                       '--connect-timeout', '5', '--max-time', str(seconds),
                       '--request', method, '--write-out', '\n%{http_code}']
            if self.base_url == AGENT_URL:
                command += ['--interface', '192.168.77.1']
            if self.token:
                command += ['--header', 'X-Vaio-Token: '+self.token]
            if data is not None:
                command += ['--data-binary', '@-']
            command += [self.base_url+path]
            try:
                result = subprocess.run(command, input=data, capture_output=True, timeout=seconds+2)
            except (OSError, subprocess.TimeoutExpired) as error:
                raise AgentUnavailable(f'netboot agent transport failed: {error}') from None
            if result.returncode:
                raise AgentUnavailable('netboot agent unreachable: '+result.stderr.decode(errors='replace').strip())
            body, _, code = result.stdout.rpartition(b'\n')
            if not code.isdigit():
                raise AgentError('netboot agent transport returned no HTTP status')
            if not 200 <= int(code) < 300:
                raise AgentError(f'netboot agent HTTP {code.decode()}: {body.decode(errors="replace").strip()}')
            return int(code), body.decode('utf-8', 'replace')
        headers = {}
        if self.token:
            headers['X-Vaio-Token'] = self.token
        request = urllib.request.Request(self.base_url+path, data=data, method=method, headers=headers)
        try:
            with self.opener(request, timeout=timeout or self.timeout) as response:
                return response.status, response.read().decode('utf-8', 'replace')
        except urllib.error.HTTPError as error:
            try:
                body = error.read().decode('utf-8', 'replace')
            except OSError:
                body = ''
            raise AgentError(f'netboot agent HTTP {error.code}: {body.strip()}') from None
        except (urllib.error.URLError, OSError, TimeoutError) as error:
            raise AgentUnavailable(f'netboot agent unreachable: {error}') from None

    def status(self) -> dict:
        code, text = self._request('GET', '/status', timeout=5)
        if not 200 <= code < 300:
            raise AgentError(f'netboot agent status HTTP {code}: {text.strip()}')
        fields = {}
        for line in text.splitlines():
            if '=' in line:
                key, value = line.split('=', 1)
                fields[key.strip()] = value.strip()
        return {'raw': text, 'fields': fields}

    def stage_cycle(self, elf: bytes, *, once: int, args: str, wdt: str, wake: int = WAKE_SECONDS,
                    next_boot: str = 'netboot', timeout: float = 30) -> dict:
        if once not in (0, 1, 2):
            raise ValueError('once must be 0, 1 or 2')
        if next_boot not in ('', 'xp', 'netboot'):
            raise ValueError('next must be empty, xp or netboot')
        if len(args) > 96 or any(c not in 'abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789_-=. ' for c in args):
            raise ValueError(f'arguments are not in the netboot agent allowlist: {args!r}')
        if len(wdt) > 16 or any(c not in 'abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789_-.=' for c in wdt):
            raise ValueError(f'watchdog value is not in the netboot agent allowlist: {wdt!r}')
        verify_runtime_elf(elf)
        query = urllib.parse.urlencode({'once': str(once), 'next': next_boot, 'args': args,
                                        'wdt': wdt, 'wake': str(wake)})
        code, text = self._request('POST', '/stage-cycle?'+query, data=elf, timeout=timeout)
        if not 200 <= code < 300:
            raise AgentError(f'netboot agent stage HTTP {code}: {text.strip()}')
        match = re.search(r'staged (\d+) bytes', text)
        if not match or int(match.group(1)) != len(elf):
            raise AgentError(f'netboot agent did not confirm the staged ELF size: {text.strip()!r}')
        return {'reply': text.strip(), 'status': code, 'stage_args': {'once': once, 'next': next_boot,
                                                                     'args': args, 'wdt': wdt, 'wake': wake}}


def _sleep_toward(sleep, monotonic, start: float, timeout: float, poll: float) -> None:
    remaining = timeout - (monotonic() - start)
    if remaining > 0:
        sleep(min(poll, remaining))


def wait_cycle(agent: Agent, *, timeout: float, sleep=time.sleep, monotonic=time.monotonic,
               poll: float = 5, log=None, monitor=None) -> dict:
    """Wait through the S4 power-off (agent unreachable) and back to the Linux netboot agent."""
    start = monotonic()
    saw_away = False
    away_at = None
    while monotonic() - start < timeout:
        try:
            status = agent.status()
        except AgentUnavailable as error:
            _monitor_observe(monitor, log=log, agent_reachable=False, agent_error=str(error))
            if not saw_away:
                saw_away = True
                away_at = monotonic()
                _log(log, 'VAIO netboot agent went away for the S4 cycle/runtime')
            _sleep_toward(sleep, monotonic, start, timeout, poll)
            continue
        _monitor_observe(monitor, log=log, agent_reachable=True, agent_status=status)
        if saw_away:
            return {'saw_away': True, 'status': status, 'elapsed_seconds': round(monotonic()-start, 1),
                    'away_seconds': round(monotonic()-away_at, 1)}
        _log(log, 'waiting for the VAIO netboot agent to power off into the staged runtime')
        _sleep_toward(sleep, monotonic, start, timeout, poll)
    if not saw_away:
        raise AgentError(f'the VAIO netboot agent did not leave for the S4 cycle within {timeout:.0f} s')
    raise AgentError(f'the VAIO did not return to the Linux netboot agent within {timeout:.0f} s')


def wait_reachable(agent: Agent, *, timeout: float, sleep=time.sleep, monotonic=time.monotonic,
                   poll: float = 5, log=None, monitor=None) -> dict:
    start = monotonic()
    while monotonic() - start < timeout:
        try:
            status = agent.status()
            _monitor_observe(monitor, log=log, agent_reachable=True, agent_status=status)
            return {'status': status, 'wait_seconds': round(monotonic()-start, 1)}
        except AgentUnavailable as error:
            _monitor_observe(monitor, log=log, agent_reachable=False, agent_error=str(error))
            _log(log, 'waiting for the VAIO netboot agent to return')
        _sleep_toward(sleep, monotonic, start, timeout, poll)
    raise AgentError(f'the VAIO netboot agent did not answer within {timeout:.0f} s')


def verify_build(built: dict) -> dict:
    source = built.get('source')
    image = built.get('image') or {}
    if not isinstance(source, str) or len(source) != 40:
        raise ProbeError('build receipt has no full source commit')
    if image.get('platform') != 'vaio-q800':
        raise ProbeError(f'build is not the vaio-q800 image platform: {image.get("platform")!r}')
    if image.get('source') != source:
        raise ProbeError('build receipt source and image source differ')
    artifacts = image.get('artifacts') or {}
    for name in (RUNTIME_ARTIFACT, RUNTIME_MANIFEST):
        info = artifacts.get(name)
        if not isinstance(info, dict) or not info.get('bytes') or not info.get('sha256'):
            raise ProbeError(f'build receipt has no {name}')
    if artifacts[RUNTIME_ARTIFACT]['bytes'] > 24*1024*1024:
        raise ProbeError('runtime ELF exceeds the netboot agent 24 MiB limit')
    return image


def _read_artifact(built: dict, name: str, *, host_local: bool | None = None,
                   runner=subprocess.run) -> bytes:
    image = verify_build(built)
    info = image['artifacts'][name]
    directory = built.get('directory')
    if not isinstance(directory, str) or ':' not in directory:
        raise ProbeError(f'build receipt has no HOST:DIR directory: {directory!r}')
    host, build_dir = directory.split(':', 1)
    if host_local is None:
        host_local = (host in ('', 'localhost', '127.0.0.1') or
                      host.split('.')[0].lower() == socket.gethostname().split('.')[0].lower())
    if host_local:
        path = Path(build_dir)/name
        try:
            data = path.read_bytes()
        except OSError as error:
            raise ProbeError(f'cannot read build artifact {path}: {error}') from None
    else:
        result = runner(['ssh', host, f'cat {shlex.quote(str(Path(build_dir)/name))}'],
                        capture_output=True, check=False)
        if result.returncode:
            raise ProbeError(f'cannot read {name} from builder {host}: {result.stderr.decode(errors="replace").strip()}')
        data = result.stdout
    digest = hashlib.sha256(data).hexdigest()
    if len(data) != info['bytes'] or digest != info['sha256']:
        raise ProbeError(f'build artifact {name} does not match the build receipt '
                         f'({len(data)} B {digest[:12]}, recorded {info["bytes"]} B {info["sha256"][:12]})')
    return data


def fetch_build(built: dict, dest: Path, *, host_local: bool | None = None,
                runner=subprocess.run) -> dict:
    """Fetch and verify the runtime ELF, its manifest and the catalog apps from the builder into DEST."""
    dest = Path(dest)
    dest.mkdir(parents=True, exist_ok=True)
    manifest_bytes = _read_artifact(built, RUNTIME_MANIFEST, host_local=host_local, runner=runner)
    elf = _read_artifact(built, RUNTIME_ARTIFACT, host_local=host_local, runner=runner)
    verify_runtime_elf(elf)
    try:
        manifest = json.loads(manifest_bytes)
    except ValueError as error:
        raise ProbeError(f'build runtime manifest is not JSON: {error}') from None
    info = built['image']['artifacts'][RUNTIME_ARTIFACT]
    if (manifest.get('artifact') != RUNTIME_ARTIFACT or manifest.get('sha256') != info['sha256']
            or manifest.get('bytes') != info['bytes'] or len(elf) != info['bytes']):
        raise ProbeError('build runtime manifest does not match its ELF receipt')
    if manifest.get('dross_source') != built['source']:
        raise ProbeError('build runtime manifest does not name the build source')
    pin = runtime_pin()
    runtime = manifest.get('runtime_source') or {}
    if (runtime.get('revision') != pin['revision'] or runtime.get('sha256') != pin['sha256']
            or runtime.get('archive') != pin['archive']):
        raise ProbeError('build runtime manifest does not match the declared pinned runtime source')
    if (manifest.get('q800_disk_file') != 'dross/quadra-dross.hda'
            or not isinstance(manifest.get('q800_disk_bytes'), int)
            or manifest['q800_disk_bytes'] <= 0 or manifest['q800_disk_bytes'] % 4096):
        raise ProbeError('build runtime manifest has an invalid D:/dross/quadra-dross.hda size')
    if (manifest.get('q800_disk_content_embedded') is not False or manifest.get('runtime_no_wdt') is not False
            or manifest.get('watchdog') != 'loader'):
        raise ProbeError('build runtime manifest does not record size-only disk and loader-armed watchdog')
    wdt_sec = manifest.get('wdt_sec')
    if (not isinstance(wdt_sec, int) or wdt_sec <= 0 or wdt_sec > MAX_WATCHDOG_SECONDS
            or manifest.get('wdt_regcc') != f'0x{watchdog_regcc(wdt_sec):02x}'):
        raise ProbeError('build runtime manifest does not record a valid loader watchdog bound')
    for field, name in (('kernel_sha256', 'kernel.elf'), ('bundle_sha256', 'boot.bundle')):
        recorded = built['image']['artifacts'].get(name)
        if recorded and manifest.get(field) != recorded['sha256']:
            raise ProbeError(f'build runtime manifest {field} does not match the shared q800 image')
    (dest/RUNTIME_ARTIFACT).write_bytes(elf)
    (dest/RUNTIME_MANIFEST).write_bytes(manifest_bytes)
    apps = None
    if APP_CONF in built['image']['artifacts']:
        conf = _read_artifact(built, APP_CONF, host_local=host_local, runner=runner)
        (dest/APP_CONF).write_bytes(conf)
        apps = catalog_apps_from_conf(conf.decode('utf-8', 'replace'))
    return {'elf': elf, 'manifest': manifest, 'apps': apps,
            'elf_path': dest/RUNTIME_ARTIFACT, 'manifest_path': dest/RUNTIME_MANIFEST}


def catalog_apps_from_conf(text: str) -> list[str]:
    apps = []
    for line in text.splitlines():
        line = line.strip()
        if line and not line.startswith('#'):
            apps.append(line.split()[0])
    return apps


def install(built: dict, state: Path, *, agent: Agent | None = None, host_local: bool | None = None,
            sleep=time.sleep, monotonic=time.monotonic, poll: float = 5, timeout: float = 180,
            log=None) -> dict:
    """Put the built runtime ELF in D:/dross/kit.kernel through the netboot agent S4 cold cycle, then return to
    netboot (once=0).  No firmware, i586 boot slot or D:/dross/quadra-dross.hda is written."""
    state = Path(state)
    verify_build(built)
    with tempfile.TemporaryDirectory(prefix='q800-install-') as temp:
        fetched = fetch_build(built, Path(temp), host_local=host_local)
        agent = agent or Agent()
        _log(log, f'VAIO: checking the netboot agent at {agent.base_url}')
        before = agent.status()
        reply = agent.stage_cycle(fetched['elf'], once=0, args=STAGE_ARGS, wdt='', wake=WAKE_SECONDS,
                                  next_boot='netboot')
    _log(log, f'VAIO: {reply["reply"]}')
    cycle = wait_cycle(agent, timeout=timeout, sleep=sleep, monotonic=monotonic, poll=poll, log=log)
    record = {
        'target': built.get('target'),
        'source': built['source'],
        'artifact': RUNTIME_ARTIFACT,
        'sha256': built['image']['artifacts'][RUNTIME_ARTIFACT]['sha256'],
        'bytes': built['image']['artifacts'][RUNTIME_ARTIFACT]['bytes'],
        'runtime_revision': fetched['manifest']['runtime_source']['revision'],
        'runtime_archive_sha256': fetched['manifest']['runtime_source']['sha256'],
        'slot': STOP_SLOT,
        'once': 0,
        'wake': WAKE_SECONDS,
        'stage_reply': reply['reply'],
        'status_before': before['fields'],
        'status_after': cycle['status']['fields'],
        'reconciled_netboot': True,
        'installed_utc': stamp(),
    }
    save_json(state/'installed.json', record)
    return record


def installed_record(state: Path):
    return load_json(Path(state)/'installed.json')


def verify_installed(built: dict, state: Path) -> dict:
    installed = installed_record(state)
    if not installed:
        raise ProbeError('nothing installed; run: cargo xtask install vaio-q800-probe')
    info = built['image']['artifacts'][RUNTIME_ARTIFACT]
    if (installed.get('source') != built['source'] or installed.get('sha256') != info['sha256']
            or installed.get('artifact') != RUNTIME_ARTIFACT):
        raise ProbeError('the last build is not the installed runtime ELF; run: cargo xtask install vaio-q800-probe')
    return installed


def _camera_start(out: Path, seconds: int):
    if not shutil.which('ffmpeg'):
        return {'process': None, 'log': None, 'minutes': 0, 'error': 'ffmpeg not found'}
    minutes = max(1, (seconds + 360 + 59)//60)
    log_path = out/'webcam-process.log'
    log = log_path.open('wb')
    command = [sys.executable, str(HERE/'screen.py'), 'record', str(out/'webcam'), '--fps', '1',
               '--minutes', str(minutes), '--wait-minutes', '0']
    try:
        process = subprocess.Popen(command, stdin=subprocess.DEVNULL, stdout=log, stderr=subprocess.STDOUT)
    except OSError as error:
        log.close()
        return {'process': None, 'log': None, 'minutes': 0, 'error': str(error)}
    return {'process': process, 'log': log, 'minutes': minutes, 'log_path': str(log_path)}


def _camera_stop(camera) -> dict:
    if not camera:
        return {'started': False, 'frames': 0}
    process = camera.get('process') if isinstance(camera, dict) else getattr(camera, 'process', None)
    log = camera.get('log') if isinstance(camera, dict) else getattr(camera, 'log', None)
    status = None
    if process is not None:
        try:
            process.terminate()
            status = process.wait(timeout=20)
        except subprocess.TimeoutExpired:
            process.kill()
            status = process.wait(timeout=10)
        except OSError:
            status = None
    if log is not None:
        try:
            log.close()
        except OSError:
            pass
    webcam = None
    if isinstance(camera, dict):
        webcam = camera.get('path')
    else:
        webcam = getattr(camera, 'path', None)
    frames = 0
    if webcam:
        frames = len(list(Path(webcam).glob('*.jpg')))
    return {'started': process is not None, 'frames': frames, 'status': status,
            'error': camera.get('error') if isinstance(camera, dict) else getattr(camera, 'error', None),
            'path': str(webcam) if webcam else None}


def start_webcam(out: Path, seconds: int):
    camera = _camera_start(out, seconds)
    if isinstance(camera, dict):
        camera['path'] = str(out/'webcam')
    return camera


def utc_iso(epoch: float) -> str:
    return datetime.fromtimestamp(epoch, timezone.utc).strftime('%Y-%m-%dT%H:%M:%SZ')


def _norm_ocr(text: str) -> str:
    text = (text or '').replace('\u2019', "'").replace('\u2018', "'").replace('\u201c', '"').replace('\u201d', '"')
    return re.sub(r'\s+', ' ', text.lower()).strip()


def _has_bios_f1(norm: str) -> bool:
    if re.search(r'\b0211\b', norm) and re.search(r'keyboard|f\s*[1l]\b|resume|continue', norm):
        return True
    if re.search(r'keyboard\s+error', norm) and re.search(r'f\s*[1l]\b|resume|continue|press', norm):
        return True
    return bool(re.search(r'press\s*<?\s*f\s*[1l]\s*>?\s*to\s*(?:resume|continue)', norm))


def _is_ntldr_menu(norm: str) -> bool:
    return bool(
        re.search(r'select\s+the\s+operating\s+system', norm) or
        re.search(r'operating\s+system\s+to\s+start', norm) or
        re.search(r'press\s+enter\s+to\s+choose', norm) or
        re.search(r'seconds?\s+until\s+(?:the\s+)?highlighted', norm) or
        re.search(r'use\s+the\s+.*arrow\s+keys.*highlight', norm) or
        (re.search(r'windows\s+xp', norm) and re.search(r'\bdross\b', norm) and
         re.search(r'highlight|select|choose|arrow', norm)))


def _is_grub(norm: str) -> bool:
    return bool(
        re.search(r'gnu\s+grub', norm) or
        re.search(r'grub\s+(?:version|menu|loading)', norm) or
        re.search(r'press\s+enter\s+to\s+boot\s+the\s+selected', norm) or
        (re.search(r'\bgrub\b', norm) and re.search(r'arrow\s+keys|menuentry|selected|boot', norm)))


def _is_desktop(norm: str) -> bool:
    markers = (r'unt[i1l]*t?[il]?ed\s*[-]?\s*notepad', r'resource\s+monitor', r'\bscrawl\b',
               r'\bvit(?:a|i)ls\b.*\bfree\s+memory', r'free\s+memory\b', r'every\s+control',
               r'oscar[-\s]+(?:launcher|windowd|notepad)', r'dross\s+desktop')
    if any(re.search(pattern, norm) for pattern in markers):
        return True
    return bool(re.search(r'\bnotepad\b', norm) and re.search(r'untitled|file|edit|view|window', norm))


def _is_netboot(norm: str) -> bool:
    return bool(
        re.search(r'(?:vaio\s+)?(?:net|meth)[a-z0-9]*\s+agent\s+ready', norm) or
        re.search(r'net\s+interface\s+selected', norm) or
        (re.search(r'192\.168\.77\.2', norm) and re.search(r'agent\s+ready', norm)) or
        re.search(r'job\s+control\s+turned\s+off', norm))


def selected_from_ocr_text(text: str):
    for raw in (text or '').splitlines():
        line = raw.strip()
        if not line:
            continue
        low = line.lower()
        match = re.match(r'^\s*(?:>+|=>|->|\*)\s*(.+)$', line)
        if match:
            return match.group(1).strip()
        match = re.match(r'^\s*(?:selected\s*[:=-])\s*(.+)$', low, re.I)
        if match:
            return line.split(':', 1)[-1].split('=', 1)[-1].strip()
        if re.search(r'(?:\[selected\]|\(selected\)|<\s*selected|<-+)\s*$', line, re.I):
            return re.sub(r'(?:\[selected\]|\(selected\)|<\s*selected|<-+)\s*$', '', line, flags=re.I).strip()
    match = re.search(r'selected\s*(?:item|entry)?\s*[:=]\s*([^\r\n]+)', text or '', re.I)
    return match.group(1).strip() if match else None


def classify_ocr_text(text: str, *, selected=None) -> dict:
    raw = text or ''
    norm = _norm_ocr(raw)
    if not norm:
        return {'state': STATE_UNKNOWN, 'reason': 'empty OCR text', 'selected_item': selected}
    if _has_bios_f1(norm):
        return {'state': STATE_BIOS_F1, 'reason': 'BIOS 0211/F1 keyboard error text', 'selected_item': selected}
    if _is_grub(norm):
        return {'state': STATE_GRUB, 'reason': 'GRUB boot menu text', 'selected_item': selected}
    if _is_ntldr_menu(norm):
        chosen = selected if selected is not None else selected_from_ocr_text(raw)
        if chosen is None:
            return {'state': STATE_UNKNOWN, 'reason': 'NTLDR menu visible but highlighted selection unknown',
                    'selected_item': None}
        if 'dross' in chosen.lower():
            return {'state': STATE_NTLDR_DROSS, 'reason': 'NTLDR menu with Dross highlighted',
                    'selected_item': chosen.strip()}
        return {'state': STATE_UNKNOWN, 'reason': f'NTLDR menu selection is {chosen.strip()!r}, not Dross',
                'selected_item': chosen.strip()}
    if _is_desktop(norm):
        return {'state': STATE_DESKTOP, 'reason': 'Dross desktop window text', 'selected_item': selected}
    if _is_netboot(norm):
        return {'state': STATE_NETBOOT, 'reason': 'Linux netboot console text', 'selected_item': selected}
    return {'state': STATE_UNKNOWN, 'reason': 'no known screen markers', 'selected_item': selected}


def classify_screen_text(text: str, *, selected=None) -> str:
    return classify_ocr_text(text, selected=selected)['state']


def parse_ocr_tsv(tsv_text: str) -> dict:
    width = height = 0
    grouped = {}
    for raw in (tsv_text or '').splitlines()[1:]:
        parts = raw.split('\t')
        if len(parts) < 12:
            continue
        try:
            level = int(parts[0])
            left, top, word_w, word_h = int(parts[6]), int(parts[7]), int(parts[8]), int(parts[9])
            conf = float(parts[10])
        except ValueError:
            continue
        if level == 1 and word_w and word_h:
            width, height = word_w, word_h
        elif level == 5:
            word = parts[11].strip()
            if not word:
                continue
            key = (parts[2], parts[3], parts[4])
            grouped.setdefault(key, []).append({'text': word, 'left': left, 'top': top,
                                                'width': word_w, 'height': word_h, 'conf': conf})
    lines = []
    for words in grouped.values():
        left = min(w['left'] for w in words)
        top = min(w['top'] for w in words)
        right = max(w['left'] + w['width'] for w in words)
        bottom = max(w['top'] + w['height'] for w in words)
        lines.append({'text': ' '.join(w['text'] for w in words), 'left': left, 'top': top,
                      'width': max(1, right - left), 'height': max(1, bottom - top),
                      'conf': sum(w['conf'] for w in words) / len(words)})
    lines.sort(key=lambda line: (line['top'], line['left']))
    return {'width': width, 'height': height, 'lines': lines,
            'text': '\n'.join(line['text'] for line in lines)}


def _find_tool(name: str, fallbacks=()):
    found = shutil.which(name)
    if found:
        return found
    for path in fallbacks:
        if Path(path).exists():
            return path
    return None


def tesseract_command():
    return _find_tool('tesseract', ('/opt/homebrew/bin/tesseract', '/usr/local/bin/tesseract'))


def _ffmpeg_command():
    return _find_tool('ffmpeg', ('/opt/homebrew/bin/ffmpeg', '/usr/local/bin/ffmpeg'))


def _read_gray(frame: Path, width: int, height: int, *, run=subprocess.run, timeout=DIAGNOSTIC_TIMEOUT):
    ffmpeg = _ffmpeg_command()
    if not ffmpeg:
        return None, 'ffmpeg not found'
    try:
        result = run([ffmpeg, '-v', 'error', '-i', str(frame), '-frames:v', '1', '-f', 'rawvideo',
                      '-pix_fmt', 'gray', '-'], capture_output=True, timeout=timeout)
    except subprocess.TimeoutExpired:
        return None, f'grayscale read timed out after {timeout}s'
    except OSError as error:
        return None, str(error)
    if result.returncode:
        error = result.stderr or result.stdout or b''
        if isinstance(error, bytes):
            error = error.decode('utf-8', 'replace')
        return None, f'ffmpeg exit {result.returncode}: {str(error).strip()[:160]}'
    data = result.stdout or b''
    if isinstance(data, str):
        data = data.encode('latin1')
    if len(data) != width * height:
        return None, f'grayscale frame is {len(data)} bytes, expected {width * height}'
    return data, None


def _median_luma(data: bytes, width: int, height: int, line: dict):
    left, top = max(0, line['left']), max(0, line['top'])
    right = min(width, line['left'] + line['width'])
    bottom = min(height, line['top'] + line['height'])
    if right <= left or bottom <= top:
        return None
    hpad = max(1, (right - left) // 10)
    vpad = max(1, (bottom - top) // 4)
    left, right = max(0, left - hpad), min(width, right + hpad)
    top, bottom = max(0, top - vpad), min(height, bottom + vpad)
    step_x = max(1, (right - left) // 160)
    step_y = max(1, (bottom - top) // 16)
    histogram = [0] * 256
    count = 0
    for y in range(top, bottom, step_y):
        row = data[y * width + left: y * width + right: step_x]
        for value in row:
            histogram[value] += 1
            count += 1
    if not count:
        return None
    half = (count + 1) // 2
    total = 0
    for value, amount in enumerate(histogram):
        total += amount
        if total >= half:
            return value
    return None


def detect_selected_item(frame: Path, ocr: dict, *, run=subprocess.run, timeout=DIAGNOSTIC_TIMEOUT):
    chosen = selected_from_ocr_text(ocr.get('text', ''))
    if chosen is not None:
        return chosen
    width, height = ocr.get('width', 0), ocr.get('height', 0)
    lines = ocr.get('lines') or []
    if not width or not height or not lines:
        return None
    pattern = re.compile(r'\bdross\b|windows\s*xp|microsoft\s+windows', re.I)
    if not any(pattern.search(line['text']) for line in lines):
        return None
    gray, _error = _read_gray(frame, width, height, run=run, timeout=timeout)
    if gray is None:
        return None
    scored = []
    for line in lines:
        luma = _median_luma(gray, width, height, line)
        if luma is not None:
            scored.append((line, luma, bool(pattern.search(line['text']))))
    candidates = sorted(((line, luma) for line, luma, is_item in scored if is_item),
                        key=lambda item: item[1], reverse=True)
    others = [luma for _line, luma, is_item in scored if not is_item]
    if not candidates:
        return None
    best_line, best = candidates[0]
    second = candidates[1][1] if len(candidates) > 1 else None
    if best < 95 or (second is not None and best - second < 25):
        return None
    if others:
        other_median = sorted(others)[len(others) // 2]
        if best - other_median < 25:
            return None
    return best_line['text']


def ocr_frame(frame: Path, *, run=subprocess.run, timeout=OCR_TIMEOUT) -> dict:
    frame = Path(frame)
    info = {'ok': False, 'frame': str(frame), 'state': STATE_UNKNOWN, 'reason': 'OCR not run',
            'text': '', 'selected_item': None, 'error': None}
    tesseract = tesseract_command()
    if not tesseract:
        info['error'] = info['reason'] = 'tesseract not found'
        return info
    try:
        result = run([tesseract, str(frame), 'stdout', '--psm', '6', 'tsv'],
                     capture_output=True, text=True, timeout=timeout)
    except subprocess.TimeoutExpired:
        info['error'] = info['reason'] = f'OCR timed out after {timeout}s'
        return info
    except OSError as error:
        info['error'] = info['reason'] = str(error)
        return info
    stdout = result.stdout or ''
    if isinstance(stdout, bytes):
        stdout = stdout.decode('utf-8', 'replace')
    if result.returncode:
        error = result.stderr or stdout
        if isinstance(error, bytes):
            error = error.decode('utf-8', 'replace')
        info['error'] = info['reason'] = f'OCR exit {result.returncode}: {str(error).strip()[:160]}'
        return info
    ocr = parse_ocr_tsv(stdout)
    info.update({'ok': True, 'text': ocr['text'], 'width': ocr['width'], 'height': ocr['height'],
                 'lines': len(ocr['lines'])})
    if not ocr['lines']:
        info['reason'] = 'OCR found no text'
        return info
    chosen = None
    if _is_ntldr_menu(_norm_ocr(ocr['text'])):
        chosen = detect_selected_item(frame, ocr, run=run, timeout=min(timeout, DIAGNOSTIC_TIMEOUT))
    classification = classify_ocr_text(ocr['text'], selected=chosen)
    info.update({'state': classification['state'], 'reason': classification['reason'],
                 'selected_item': chosen})
    return info


def fresh_webcam_frame(webcam: Path | None, *, now=time.time, max_age: float = FRAME_MAX_AGE):
    if not webcam:
        return None, 'no webcam recording path'
    directory = Path(webcam)
    if not directory.is_dir():
        return None, f'webcam directory missing: {directory}'
    frames = []
    for path in directory.glob('*.jpg'):
        try:
            stat = path.stat()
        except OSError:
            continue
        if stat.st_size > 0:
            frames.append((stat.st_mtime, path))
    if not frames:
        return None, 'no webcam frames recorded'
    mtime, latest = max(frames, key=lambda item: (item[0], item[1].name))
    age = now() - mtime
    if age > max_age:
        return None, f'latest webcam frame {latest.name} is {age:.1f}s old (limit {max_age:.1f}s)'
    return latest, ''


def snap_current(out: Path, *, run=subprocess.run, now=time.time, timeout=12,
                 camera: str = 'C922 Pro Stream Webcam') -> dict:
    out = Path(out)
    dest = out/'monitor'/f'snap-{stamp()}.jpg'
    dest.parent.mkdir(parents=True, exist_ok=True)
    try:
        result = run([sys.executable, str(HERE/'screen.py'), 'snap', str(dest), '--camera', camera],
                     capture_output=True, timeout=timeout)
    except subprocess.TimeoutExpired:
        return {'ok': False, 'path': None, 'error': f'screen.py snap timed out after {timeout}s'}
    except OSError as error:
        return {'ok': False, 'path': None, 'error': str(error)}
    if result.returncode or not dest.is_file():
        return {'ok': False, 'path': None, 'error': f'screen.py snap exited {result.returncode}'}
    return {'ok': True, 'path': dest, 'error': None}


def _run_text(run, command, timeout):
    try:
        result = run(command, capture_output=True, text=True, timeout=timeout)
    except subprocess.TimeoutExpired:
        return None, f'timeout after {timeout}s'
    except OSError as error:
        return None, str(error)
    stdout = result.stdout or ''
    if isinstance(stdout, bytes):
        stdout = stdout.decode('utf-8', 'replace')
    if result.returncode:
        error = result.stderr or stdout or ''
        if isinstance(error, bytes):
            error = error.decode('utf-8', 'replace')
        return None, f'exit {result.returncode}: {str(error).strip()[:160]}'
    return stdout, None


def find_interface_by_address(text: str, address: str = CONTROLLER_ADDRESS):
    current = None
    blocks = {}
    for line in (text or '').splitlines():
        if line and not line[0].isspace() and ':' in line:
            current = line.split(':', 1)[0].strip()
            blocks[current] = [line]
        elif current is not None:
            blocks[current].append(line)
    for name, lines in blocks.items():
        body = '\n'.join(lines)
        if not re.search(rf'\binet\s+{re.escape(address)}\b', body):
            continue
        flags = re.search(r'flags=\d+<([^>]*)>', lines[0])
        flag_text = flags.group(1) if flags else ''
        up = 'UP' in flag_text and ('RUNNING' in flag_text or 'status: active' in body.lower())
        mac = re.search(r'\bether\s+([0-9a-f:]+)', body, re.I)
        netmask = re.search(rf'\binet\s+{re.escape(address)}\s+netmask\s+(\S+)', body)
        return {'name': name, 'address': address, 'up': bool(up), 'flags': flag_text,
                'mac': mac.group(1) if mac else None, 'netmask': netmask.group(1) if netmask else None}
    return None


def parse_route_output(text: str):
    body = text or ''
    interface = re.search(r'^\s*interface:\s*(\S+)', body, re.M) or re.search(r'\bdev\s+(\S+)', body)
    if not interface:
        return None
    gateway = re.search(r'^\s*gateway:\s*(\S+)', body, re.M) or re.search(r'\bvia\s+(\S+)', body)
    flags = re.search(r'flags:\s*<?([^>\n]*)>?', body)
    flag_text = flags.group(1) if flags else ''
    return {'interface': interface.group(1), 'gateway': gateway.group(1) if gateway else None,
            'flags': flag_text, 'up': (not flag_text) or ('UP' in flag_text)}


def network_diagnostics(*, run=subprocess.run, now=time.time, timeout=DIAGNOSTIC_TIMEOUT) -> dict:
    errors = []
    ifconfig_text, error = _run_text(run, ['ifconfig'], timeout)
    if error:
        errors.append('ifconfig: '+error)
    interface = find_interface_by_address(ifconfig_text) if ifconfig_text else None
    route_text = None
    route_error = None
    for command in (['route', '-n', 'get', AGENT_HOST], ['ip', 'route', 'get', AGENT_HOST]):
        text, error = _run_text(run, command, timeout)
        if text is not None:
            route_text = text
            break
        route_error = error
    route = parse_route_output(route_text) if route_text else None
    if route is None:
        errors.append('route: '+(route_error or 'no route to '+AGENT_HOST))
    link_ok = bool(interface and interface['up'] and route and route['up']
                   and route['interface'] == interface['name'])
    if interface is None:
        summary = 'no interface with '+CONTROLLER_ADDRESS
    elif not interface['up']:
        summary = f"{interface['name']} {CONTROLLER_ADDRESS} is down"
    elif route is None:
        summary = f"{interface['name']} {CONTROLLER_ADDRESS} up; no route to {AGENT_HOST}"
    elif route['interface'] != interface['name']:
        summary = f"route to {AGENT_HOST} uses {route['interface']}, not {interface['name']}"
    else:
        summary = f"{interface['name']} {CONTROLLER_ADDRESS} up; route to {AGENT_HOST} via {route['interface']}"
    return {'utc': utc_iso(now()), 'address': CONTROLLER_ADDRESS, 'agent_host': AGENT_HOST,
            'interface': interface, 'route': route, 'link_ok': link_ok,
            'summary': summary, 'errors': errors}


def recovery_policy(state: str, *, hid_available: bool = False) -> dict:
    if state not in KNOWN_SCREEN_STATES + (STATE_UNKNOWN,):
        state = STATE_UNKNOWN
    policy = {'state': state, 'auto_send': False, 'hid_available': bool(hid_available),
              'known_recoverable_menu': False, 'signal': None,
              'automated_control_available': False, 'needs': 'unknown',
              'controller_repair_required': False, 'fail_closed': False,
              'assumes_user_inaction': False, 'summary': ''}
    hid_reason = 'Pi HID keyboard is inaccessible before USB enumeration'
    if state == STATE_NTLDR_DROSS:
        policy['known_recoverable_menu'] = True
        if hid_available:
            policy.update(automated_control_available=True, needs='none',
                          signal={'key': 'enter', 'menu': STATE_NTLDR_DROSS, 'auto_send': False},
                          summary='NTLDR OS-selection menu with Dross selected: known recoverable menu; '
                                  'policy may signal Enter through the controller (no blind keys).')
        else:
            policy.update(needs='controller_repair', controller_repair_required=True,
                          summary='NTLDR OS-selection menu with Dross selected: known recoverable menu, but '
                                  + hid_reason + '; controller repair required, not user inaction.')
    elif state == STATE_BIOS_F1:
        policy.update(needs='controller_repair' if not hid_available else 'none',
                      controller_repair_required=not hid_available,
                      summary='BIOS 0211/F1 keyboard error: automated controller input unavailable ('
                              + hid_reason + '); do not assume the user has not already acted.')
    elif state == STATE_GRUB:
        policy.update(needs='none',
                      summary='GRUB boot menu visible; selected entry is not verified, so no key signal.')
    elif state == STATE_DESKTOP:
        policy.update(needs='none',
                      summary='Dross desktop window text visible (camera state only; never readiness evidence).')
    elif state == STATE_NETBOOT:
        policy.update(needs='none', summary='Linux netboot console/agent visible.')
    else:
        policy.update(needs='unknown', fail_closed=True,
                      summary='Current state unknown (bounded webcam OCR/network diagnostics unavailable, stale '
                              'or conflicting); fail closed: no key signal, do not assume BIOS F1 or a menu.')
    return policy


class ProbeMonitor:
    """Bounded current-camera OCR + link/route observations for a VAIO session.

    It never claims guest readiness or a clean end.  Only state changes are logged, each with a UTC timestamp; an
    observation older than STATE_MAX_AGE is reported as unknown, not as the previous state."""

    def __init__(self, out: Path, *, webcam=None, capture=None, run=subprocess.run,
                 now=time.time, monotonic=time.monotonic, hid_available: bool = False,
                 ocr_timeout: float = OCR_TIMEOUT, diag_timeout: float = DIAGNOSTIC_TIMEOUT,
                 frame_max_age: float = FRAME_MAX_AGE, state_max_age: float = STATE_MAX_AGE, log=None):
        self.out = Path(out)
        self.out.mkdir(parents=True, exist_ok=True)
        self.webcam = Path(webcam) if webcam else None
        self.capture = capture if capture is not None else (snap_current if webcam is None else None)
        self.run = run
        self.now = now
        self.monotonic = monotonic
        self.hid_available = bool(hid_available)
        self.ocr_timeout = ocr_timeout
        self.diag_timeout = diag_timeout
        self.frame_max_age = frame_max_age
        self.state_max_age = state_max_age
        self.log = log
        self.started_at = now()
        self.started_mono = monotonic()
        self.current = None
        self.events = []
        self.json_path = self.out/'monitor.json'
        self.log_path = self.out/'monitor.log'

    def _classify_webcam(self, now_value: float) -> dict:
        frame, error = fresh_webcam_frame(self.webcam, now=lambda: now_value, max_age=self.frame_max_age)
        snap_error = None
        if frame is None and self.capture is not None:
            try:
                result = self.capture(self.out, run=self.run, now=self.now)
            except Exception as capture_error:
                result = {'ok': False, 'error': str(capture_error)}
            if isinstance(result, dict) and result.get('ok') and result.get('path'):
                candidate = Path(result['path'])
                if candidate.is_file() and candidate.stat().st_size:
                    age = max(0.0, now_value - candidate.stat().st_mtime)
                    if age <= self.frame_max_age:
                        frame = candidate
                        error = ''
                    else:
                        snap_error = f'snapshot frame is {age:.1f}s old'
                else:
                    snap_error = 'snapshot produced no frame'
            else:
                snap_error = (result.get('error') if isinstance(result, dict) else None) or 'snapshot failed'
        if frame is None:
            return {'state': STATE_UNKNOWN, 'reason': error or snap_error or 'no fresh webcam frame',
                    'frame': None, 'frame_age_seconds': None, 'error': snap_error or error}
        age = max(0.0, now_value - frame.stat().st_mtime)
        ocr = ocr_frame(frame, run=self.run, timeout=self.ocr_timeout)
        result = {'state': ocr['state'], 'reason': ocr['reason'], 'frame': str(frame),
                  'frame_age_seconds': round(age, 1), 'ocr_ok': ocr.get('ok'),
                  'selected_item': ocr.get('selected_item'), 'ocr_text': ocr.get('text', ''),
                  'error': ocr.get('error')}
        return result

    def observe(self, *, agent_reachable=None, agent_status=None, agent_error=None) -> dict:
        now_value = self.now()
        webcam = self._classify_webcam(now_value)
        network = network_diagnostics(run=self.run, now=lambda: now_value, timeout=self.diag_timeout)
        state = webcam['state']
        reason = webcam['reason']
        if state != STATE_UNKNOWN:
            if agent_reachable is True and state != STATE_NETBOOT:
                state = STATE_UNKNOWN
                reason = f'conflicting evidence: webcam {webcam["state"]} but netboot agent reachable'
        elif agent_reachable is True:
            state = STATE_NETBOOT
            reason = 'netboot agent reachable (webcam state unknown)'
        elif agent_reachable is False:
            reason = (reason + '; netboot agent unreachable').strip('; ')
        policy = recovery_policy(state, hid_available=self.hid_available)
        fields = None
        if isinstance(agent_status, dict):
            fields = agent_status.get('fields')
        observation = {
            'utc': utc_iso(now_value), 'observed_at': now_value,
            'elapsed_seconds': round(self.monotonic() - self.started_mono, 1),
            'state': state, 'reason': reason, 'webcam': webcam, 'network': network,
            'agent': {'reachable': agent_reachable, 'error': agent_error, 'fields': fields},
            'policy': policy, 'fresh': True, 'age_seconds': 0.0,
        }
        previous = self.current
        self.current = observation
        changed = (previous is None or previous['state'] != state
                   or previous['policy'].get('needs') != policy.get('needs'))
        if changed:
            event = json.loads(json.dumps(observation))
            event['change'] = len(self.events) + 1
            self.events.append(event)
            self._append_log(event)
        self._write_json(observation)
        return self.snapshot()

    def _append_log(self, event: dict) -> None:
        line = (f"{event['utc']} +{event['elapsed_seconds']}s state={event['state']} "
                f"reason={event['reason']} webcam={event['webcam']['state']} "
                f"agent={event['agent']['reachable']} network={event['network']['summary']} "
                f"needs={event['policy']['needs']} signal={event['policy']['signal']}")
        try:
            with self.log_path.open('a') as handle:
                handle.write(line+'\n')
        except OSError:
            pass
        _log(self.log, 'VAIO monitor: '+line)

    def _write_json(self, observation: dict) -> None:
        payload = {'started_utc': utc_iso(self.started_at), 'updated_utc': observation['utc'],
                   'hid_available': self.hid_available, 'current': self.snapshot(),
                   'events': self.events}
        try:
            save_json(self.json_path, payload)
        except OSError:
            pass

    def snapshot(self) -> dict:
        if self.current is None:
            return {'state': STATE_UNKNOWN, 'reason': 'no observation yet', 'fresh': False,
                    'age_seconds': None, 'webcam': None, 'network': None, 'agent': None,
                    'policy': recovery_policy(STATE_UNKNOWN, hid_available=self.hid_available)}
        observation = json.loads(json.dumps(self.current))
        age = max(0.0, self.now() - observation['observed_at'])
        observation['age_seconds'] = round(age, 1)
        observation['fresh'] = age <= self.state_max_age
        if not observation['fresh']:
            observation['observed_state'] = observation['state']
            observation['state'] = STATE_UNKNOWN
            observation['reason'] = 'stale monitor observation'
            observation['policy'] = recovery_policy(STATE_UNKNOWN, hid_available=self.hid_available)
        return observation

    def summary(self) -> dict:
        current = self.snapshot()
        return {'state': current['state'], 'fresh': current['fresh'], 'current': current,
                'events': json.loads(json.dumps(self.events)), 'state_changes': len(self.events),
                'hid_available': self.hid_available, 'path': str(self.json_path),
                'log': str(self.log_path)}


def _monitor_observe(monitor, log=None, **kwargs):
    if monitor is None:
        return None
    try:
        return monitor.observe(**kwargs)
    except Exception as error:
        _log(log, f'VAIO monitor observation failed: {error}')
        return None


def monitor_recovery_text(monitor) -> str:
    if monitor is None:
        return RECOVERY_REQUIREMENT
    snapshot = monitor.snapshot()
    if snapshot.get('state') == STATE_UNKNOWN and not getattr(monitor, 'events', []):
        return RECOVERY_REQUIREMENT
    summary = snapshot.get('policy', {}).get('summary') or recovery_policy(STATE_UNKNOWN)['summary']
    return f'{summary} {S4_NOTE}'


def parse_app_readiness(text: str, source: str, catalog_apps=None) -> tuple[bool, list[str]]:
    """(ready, problems) for a structured guest serial/HUD transcript: the exact build, the launcher's catalog
    list, windowd's frame, Notepad's window and init passing, with no fault or launcher error.  A camera frame alone
    is never passed here as ready evidence."""
    failures = []
    for marker in ('Dross/m68k: KERNEL PANIC', 'Dross/m68k: user fault', 'Dross/m68k: kernel fault',
                   'panic on cpu ', 'crash: pid ', 'init: FAILED', 'checks FAILED', 'boot failure',
                   'no fonts', 'power request failed', 'storage drain incomplete'):
        if marker in text:
            failures.append('failed: '+marker)
    for match in re.finditer(r'panic on cpu \d+:[^\n]*|crash: pid \d+[^\n]*|Dross/m68k: [^\n]*fault[^\n]*', text):
        item = 'failed: '+match.group(0).strip()
        if item not in failures:
            failures.append(item)
    for line in text.splitlines():
        if re.search(r'launcher: .*(could not|couldn\'t|didn\'t|failed|[Ee]rror|Err\(|Denied|NotFound|TimedOut|Closed|'
                     r'lost its GPU)', line):
            failures.append('failed: '+line.strip())
    missing = []
    if not re.search(rf'^DROSS_SOURCE_SHA={re.escape(source)}\s*$', text, re.MULTILINE):
        missing.append(f'missing: DROSS_SOURCE_SHA={source}')
    for marker in ('windowd: first frame on the display', 'launcher: lists ',
                   'launcher: started oscar-notepad', 'first window frame "Untitled - Notepad"',
                   'init: all checks passed'):
        if marker not in text:
            missing.append('missing: '+marker)
    lists = re.findall(r'launcher: lists ([^\r\n]*)', text)
    if 'launcher: lists ' not in [m for m in missing]:
        if not lists:
            missing.append('missing: launcher: lists (a whole line)')
        elif catalog_apps is not None and lists[-1].split() != list(catalog_apps):
            failures.append(f'failed: the launcher listed {lists[-1]}; the catalog has {" ".join(catalog_apps)}')
    return not failures and not missing, failures + missing


def run_probe(built: dict, state: Path, machine_dir: Path, out: Path, seconds: int, *,
              agent: Agent | None = None, host_local: bool | None = None,
              sleep=time.sleep, monotonic=time.monotonic, poll: float = 5,
              camera_factory=_DEFAULT_CAMERA, log=None, return_timeout: float | None = None,
              monitor_factory=None) -> dict:
    """Stage the installed ELF through the netboot agent's S4 cold cycle for a bounded probe, wait for netboot
    to return and retain diagnostic evidence.  Never reports ready: there is no verified guest readiness channel."""
    state, machine_dir, out = Path(state), Path(machine_dir), Path(out)
    verify_build(built)
    verify_installed(built, state)
    out.mkdir(parents=True, exist_ok=True)
    fetched = fetch_build(built, out/'image', host_local=host_local)
    if fetched['manifest']['sha256'] != verify_installed(built, state)['sha256']:
        raise ProbeError('installed runtime ELF and this build differ')
    image_wdt = fetched['manifest']['wdt_sec']
    if seconds != image_wdt:
        raise ProbeError(f'this build arms a {image_wdt} s loader watchdog; run with --seconds {image_wdt} '
                         f'(or rebuild the target with a different --wdt-sec), not {seconds}')
    wdt = watchdog_value(seconds)
    agent = agent or Agent()
    before = agent.status()
    session_path = machine_dir/'session.json'
    if session_path.exists():
        raise ProbeError('another VAIO session is active; cargo xtask status/stop vaio-q800-probe first')
    session = {'out': str(out), 'source': built['source'], 'started_utc': stamp(), 'seconds': seconds,
               'run': 'vaio-q800-probe', 'diagnostic_only': True, 'wdt': wdt,
               'artifact_sha256': fetched['manifest']['sha256'], 'status_before': before['fields']}
    save_json(session_path, session)
    factory = start_webcam if camera_factory is _DEFAULT_CAMERA else camera_factory
    camera = factory(out, seconds) if factory is not None else None
    webcam_path = (camera.get('path') if isinstance(camera, dict) else getattr(camera, 'path', None))
    session['webcam'] = webcam_path
    save_json(session_path, session)
    monitor = None
    if monitor_factory is not None:
        monitor = monitor_factory(out, webcam=webcam_path, log=log)
    elif camera_factory is _DEFAULT_CAMERA:
        monitor = ProbeMonitor(out, webcam=webcam_path, log=log)
    if monitor is not None:
        session['monitor'] = str(out/'monitor.json')
        save_json(session_path, session)
    try:
        reply = agent.stage_cycle(fetched['elf'], once=2, args=STAGE_ARGS, wdt=wdt, wake=WAKE_SECONDS,
                                  next_boot='netboot')
    except Exception as error:
        session['stage_failed_utc'] = stamp()
        session['error'] = str(error)
        save_json(session_path, session)
        _camera_stop(camera)
        raise ProbeError(f'staging the S4 probe failed: {error}') from error
    session.update(stage_reply=reply['reply'], staged_utc=stamp(), status=reply['status'])
    save_json(session_path, session)
    fetched['elf_path'].unlink(missing_ok=True)   # uploaded; the build's receipt and manifest retain the hash
    _log(log, f'VAIO: {reply["reply"]} (diagnostic probe, {seconds} s watchdog)')
    timeout = return_timeout if return_timeout is not None else seconds + 360
    try:
        cycle = wait_cycle(agent, timeout=timeout, sleep=sleep, monotonic=monotonic, poll=poll, log=log,
                           monitor=monitor)
    except AgentError as error:
        camera_summary = _camera_stop(camera)
        recovery = monitor_recovery_text(monitor)
        detail = f'{error}. {recovery}'
        result = {
            'phase': 'finished', 'status': 'fail', 'diagnostic_only': True, 'ready': False,
            'clean_end': False, 'guest_fs_graceful': False, 'reconciled_netboot': False,
            'watchdog_return': False, 'recovery_required': recovery,
            'source': built['source'], 'artifact_sha256': fetched['manifest']['sha256'],
            'seconds': seconds, 'wdt': wdt, 'webcam': camera_summary, 'error': detail,
            'finished_utc': stamp(),
        }
        if monitor is not None:
            result['monitor'] = monitor.summary()
            result['observed_state'] = result['monitor']['state']
        save_json(out/'result.json', result)
        session['error'] = detail
        save_json(session_path, session)
        raise ProbeError(f'S4 probe did not return to netboot: {detail}; evidence kept in {out}') from error
    camera_summary = _camera_stop(camera)
    recovery = monitor_recovery_text(monitor)
    evidence = {'source': built['source'], 'artifact_sha256': fetched['manifest']['sha256'],
                'status_after': cycle['status']['fields'], 'stage_reply': reply['reply'],
                'elapsed_seconds': cycle['elapsed_seconds'], 'away_seconds': cycle['away_seconds'],
                'webcam': camera_summary,
                # No guest serial/network/HUD text capture exists in the pinned runtime yet.  A webcam frame is
                # not app readiness; an empty transcript therefore stays fail-closed below.
                'guest_transcript': '', 'transcript_source': None}
    if monitor is not None:
        evidence['monitor'] = monitor.summary()
    save_json(out/'evidence.json', evidence)
    ready, problems = parse_app_readiness('', built['source'], fetched['apps'])
    result = {
        'phase': 'finished', 'status': 'fail', 'diagnostic_only': True, 'ready': False,
        'clean_end': False, 'guest_fs_graceful': False, 'reconciled_netboot': True,
        'watchdog_return': True, 'source': built['source'],
        'artifact_sha256': fetched['manifest']['sha256'], 'seconds': seconds, 'wdt': wdt,
        'wdt_regcc': fetched['manifest']['wdt_regcc'], 'watchdog': 'loader',
        'recovery_required': recovery,
        'status_after': cycle['status']['fields'], 'webcam': camera_summary,
        'problems': problems, 'evidence': str(out/'evidence.json'),
        'error': 'diagnostic-only S4 probe: no verified guest app readiness evidence; '
                 'watchdog/netboot return and webcam frames are not ready',
        'finished_utc': stamp(),
    }
    if monitor is not None:
        result['monitor'] = monitor.summary()
        result['observed_state'] = result['monitor']['state']
    save_json(out/'result.json', result)
    save_json(out/'session.json', session)
    session_path.unlink(missing_ok=True)
    return result


def stop(session: dict, session_path: Path, *, agent: Agent | None = None,
         sleep=time.sleep, monotonic=time.monotonic, poll: float = 5,
         timeout: float | None = None, log=None, monitor_factory=None) -> dict:
    """There is no early control channel in the pinned runtime: wait for the VAIO to return to netboot and record
    that this was not a graceful guest filesystem stop."""
    out = Path(session['out'])
    out.mkdir(parents=True, exist_ok=True)
    agent = agent or Agent()
    timeout = timeout if timeout is not None else int(session.get('seconds') or 300) + 360
    monitor = None
    if monitor_factory is not None:
        monitor = monitor_factory(out, webcam=session.get('webcam'), log=log)
    elif session.get('webcam'):
        monitor = ProbeMonitor(out, webcam=session['webcam'], log=log)
    try:
        back = wait_reachable(agent, timeout=timeout, sleep=sleep, monotonic=monotonic, poll=poll, log=log,
                              monitor=monitor)
    except AgentError as error:
        recovery = monitor_recovery_text(monitor)
        detail = (f'cannot gracefully stop the mounted guest filesystem and the VAIO did not return to '
                  f'netboot: {error}. {recovery}')
        result = {
            'phase': 'finished', 'status': 'fail', 'diagnostic_only': True, 'ready': False,
            'clean_end': False, 'guest_fs_graceful': False, 'reconciled_netboot': False,
            'recovery_required': recovery, 'error': detail, 'finished_utc': stamp(),
        }
        if monitor is not None:
            result['monitor'] = monitor.summary()
            result['observed_state'] = result['monitor']['state']
        save_json(out/'result.json', result)
        raise ProbeError(f'{result["error"]}. Session custody retained; logs: {out}') from error
    recovery = monitor_recovery_text(monitor)
    result = {
        'phase': 'finished', 'status': 'fail', 'diagnostic_only': True, 'ready': False,
        'clean_end': False, 'guest_fs_graceful': False, 'reconciled_netboot': True,
        'status_after': back['status']['fields'], 'wait_seconds': back['wait_seconds'],
        'recovery_required': recovery,
        'error': 'cannot gracefully stop the mounted guest filesystem: the pinned Crusoe runtime has no early '
                 'stop/control channel; the VAIO returned to netboot by its ALi watchdog/guest reset, not a '
                 'checked filesystem shutdown',
        'finished_utc': stamp(),
    }
    if monitor is not None:
        result['monitor'] = monitor.summary()
        result['observed_state'] = result['monitor']['state']
    save_json(out/'result.json', result)
    Path(session_path).unlink(missing_ok=True)
    return result
