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
STATE_NTLDR_MENU = 'ntldr_menu'
STATE_GRUB = 'grub'
STATE_DESKTOP = 'desktop'
STATE_NETBOOT = 'netboot'
STATE_UNKNOWN = 'unknown'
KNOWN_SCREEN_STATES = (STATE_BIOS_F1, STATE_NTLDR_MENU, STATE_GRUB, STATE_DESKTOP, STATE_NETBOOT)
OCR_TIMEOUT = 10
DIAGNOSTIC_TIMEOUT = 5
FRAME_MAX_AGE = 6.0
STATE_MAX_AGE = 20.0
CONTROLLER_ADDRESS = '192.168.77.1'
AGENT_HOST = '192.168.77.2'
LINK_NETMASK = '255.255.255.0'
# Explicit platform identity (MAC) of the controller's VAIO direct-cable as
#  Thunderbolt Ethernet adapter.  Generic interface numbers/port labels are not accepted as identity.
KNOWN_LINK_IDENTITY = {'mac': '64:4b:f0:1a:7f:c3'}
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


def _repair_wait_link(link_identity, link_run, log, state, *, now=time.time,
                      timeout=DIAGNOSTIC_TIMEOUT):
    if link_identity is None:
        return
    diag = network_diagnostics(run=link_run, now=now, timeout=timeout)
    if _link_configured(diag):
        state['missing'] = False
        return
    if state.get('missing'):
        return
    state['missing'] = True
    _log(log, f'VAIO link: lost address/route ({diag["summary"]}); one bounded repair attempt with learned identity')
    try:
        result = ensure_link(link_identity, run=link_run, now=now, timeout=timeout, attempts=2, log=log)
        _log(log, f'VAIO link: repair {"recovered" if result.get("recovered") else "already configured"} '
                  f'on {result.get("device")}')
    except ProbeError as error:
        _log(log, f'VAIO link repair failed once: {error}; continuing fail-closed monitor without retrying each poll')


def wait_cycle(agent: Agent, *, timeout: float, sleep=time.sleep, monotonic=time.monotonic,
               poll: float = 5, log=None, monitor=None, link_identity=None,
               link_run=subprocess.run) -> dict:
    """Wait through the S4 power-off (agent unreachable) and back to the Linux netboot agent."""
    start = monotonic()
    saw_away = False
    away_at = None
    link_state = {'missing': False}
    while monotonic() - start < timeout:
        try:
            status = agent.status()
        except AgentUnavailable as error:
            _repair_wait_link(link_identity, link_run, log, link_state)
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
                   poll: float = 5, log=None, monitor=None, link_identity=None,
                   link_run=subprocess.run) -> dict:
    start = monotonic()
    link_state = {'missing': False}
    while monotonic() - start < timeout:
        try:
            status = agent.status()
            _monitor_observe(monitor, log=log, agent_reachable=True, agent_status=status)
            return {'status': status, 'wait_seconds': round(monotonic()-start, 1)}
        except AgentUnavailable as error:
            _repair_wait_link(link_identity, link_run, log, link_state)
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
            log=None, link_run=subprocess.run) -> dict:
    """Put the built runtime ELF in D:/dross/kit.kernel through the netboot agent S4 cold cycle, then return to
    netboot (once=0).  No firmware, i586 boot slot or D:/dross/quadra-dross.hda is written."""
    state = Path(state)
    verify_build(built)
    with tempfile.TemporaryDirectory(prefix='q800-install-') as temp:
        fetched = fetch_build(built, Path(temp), host_local=host_local)
        agent = agent or Agent()
        if isinstance(agent, Agent):
            ensure_link(state/'link-identity.json', run=link_run, log=log)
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


def classify_ocr_text(text: str) -> dict:
    raw, norm = text or '', re.sub(r'\s+', ' ', (text or '').lower()).strip()
    if not norm:
        return {'state': STATE_UNKNOWN, 'reason': 'empty OCR text', 'selected_item': None}
    if ((re.search(r'(?:^|\D)0?211\b', norm) and re.search(r'keyboard|f\s*[1l]\b|resume|continue', norm)) or
            (re.search(r'keyboard\s+error', norm) and
             (re.search(r'f\s*[1l]\b|resume|continue|press|setup', norm) or
              (re.search(r'phoenix\s*bios', norm) and re.search(r'setup|resume', norm)))) or
            re.search(r'press\s*<?\s*f\s*[1l]\s*>?\s*to\s*(?:resume|continue)', norm)):
        return {'state': STATE_BIOS_F1, 'reason': 'BIOS 0211/F1 keyboard error text', 'selected_item': None}
    if (re.search(r'gnu\s+grub|grub\s+(?:version|menu|loading)|press\s+enter\s+to\s+boot\s+the\s+selected', norm) or
            (re.search(r'\bgrub\b', norm) and re.search(r'arrow\s+keys|menuentry|selected|boot', norm))):
        return {'state': STATE_GRUB, 'reason': 'GRUB boot menu text', 'selected_item': None}
    if (re.search(r'select\s+the\s+operating\s+system|operating\s+system\s+to\s+start|press\s+enter\s+to\s+choose|'
                  r'seconds?\s+until\s+(?:the\s+)?highlighted|use\s+the\s+.*arrow\s+keys.*highlight', norm) or
            (re.search(r'windows\s+xp', norm) and re.search(r'\bdross\b', norm) and
             re.search(r'highlight|select|choose|arrow', norm))):
        selected = next((m.group(1).strip() for line in raw.splitlines()
                         if (m := re.match(r'^\s*(?:>+|=>|->|\*)\s*(.+)$', line.strip()))), None)
        reason = 'NTLDR OS-selection menu text' + ('; OCR marker suggests '+selected if selected else
                                                   '; highlighted entry not OCR-marked, inspect current frame')
        return {'state': STATE_NTLDR_MENU, 'reason': reason, 'selected_item': selected}
    if (re.search(r'unt[i1l]*t?[il]?ed\s*[-]?\s*notepad|resource\s+monitor|\bscrawl\b|\bvit(?:a|i)ls\b.*\bfree\s+memory|'
                  r'free\s+memory\b|every\s+control|oscar[-\s]+(?:launcher|windowd|notepad)|dross\s+desktop', norm) or
            (re.search(r'\bnotepad\b', norm) and re.search(r'untitled|file|edit|view|window', norm))):
        return {'state': STATE_DESKTOP, 'reason': 'Dross desktop window text', 'selected_item': None}
    if (re.search(r'(?:vaio\s+)?(?:net|meth)[a-z0-9]*\s+agent\s+ready|net\s+interface\s+selected|'
                  r'job\s+control\s+turned\s+off', norm) or
            (re.search(r'192\.168\.77\.2', norm) and re.search(r'agent\s+ready', norm))):
        return {'state': STATE_NETBOOT, 'reason': 'Linux netboot console text', 'selected_item': None}
    return {'state': STATE_UNKNOWN, 'reason': 'no known screen markers', 'selected_item': None}


def classify_screen_text(text: str) -> str:
    return classify_ocr_text(text)['state']


def tesseract_command():
    return shutil.which('tesseract') or next((p for p in ('/opt/homebrew/bin/tesseract', '/usr/local/bin/tesseract')
                                             if Path(p).exists()), None)


def _ocr_pass(tesseract, frame: Path, psm: str, run, timeout):
    try:
        result = run([tesseract, str(frame), 'stdout', '--psm', psm],
                     capture_output=True, text=True, timeout=timeout)
    except subprocess.TimeoutExpired:
        return '', f'OCR timed out after {timeout}s'
    except OSError as error:
        return '', str(error)
    stdout = result.stdout or ''
    if isinstance(stdout, bytes):
        stdout = stdout.decode('utf-8', 'replace')
    if result.returncode:
        return '', f'OCR exit {result.returncode}: {str(result.stderr or stdout or "").strip()[:160]}'
    return stdout.strip(), None


def _center_crop(frame: Path, crop_dir: Path, *, run, timeout):
    ffmpeg = shutil.which('ffmpeg') or next((p for p in ('/opt/homebrew/bin/ffmpeg', '/usr/local/bin/ffmpeg')
                                             if Path(p).exists()), None)
    if not ffmpeg:
        return None, 'ffmpeg not found'
    dest = Path(crop_dir)/f'{Path(frame).stem}-center.jpg'
    dest.parent.mkdir(parents=True, exist_ok=True)
    try:
        result = run([ffmpeg, '-v', 'error', '-y', '-i', str(frame), '-vf',
                      'crop=iw*0.65:ih*0.6:iw*0.2:ih*0.1', '-frames:v', '1', '-q:v', '2', str(dest)],
                     capture_output=True, timeout=timeout)
    except subprocess.TimeoutExpired:
        return None, f'center crop timed out after {timeout}s'
    except OSError as error:
        return None, str(error)
    if result.returncode or not dest.is_file() or not dest.stat().st_size:
        return None, f'center crop failed: exit {result.returncode}'
    return dest, None


def ocr_frame(frame: Path, *, run=subprocess.run, timeout=OCR_TIMEOUT, crop_dir=None) -> dict:
    info = {'ok': False, 'frame': str(frame), 'state': STATE_UNKNOWN, 'reason': 'OCR not run',
            'text': '', 'ocr_text': '', 'ocr_mode': None, 'selected_item': None, 'error': None,
            'crop_path': None}
    tesseract = tesseract_command()
    if not tesseract:
        info['error'] = info['reason'] = 'tesseract not found'
        return info
    text, error = _ocr_pass(tesseract, frame, '6', run, timeout)
    if error:
        info['error'] = info['reason'] = error
        return info
    info.update({'ok': True, 'text': text, 'ocr_text': text, 'ocr_mode': '6'})
    if not text:
        info['reason'] = 'OCR found no text'
        return info
    info.update(classify_ocr_text(text))
    if info['state'] != STATE_UNKNOWN:
        return info
    # Full-frame moire/skew: bounded psm 11 fallback, then bounded center-crop psm 6, only while unknown.
    second, fallback_error = _ocr_pass(tesseract, frame, '11', run, timeout)
    if fallback_error:
        info['fallback_error'] = fallback_error
    elif second:
        info.update({'text': second, 'ocr_text': second, 'ocr_mode': '11'})
        info.update(classify_ocr_text(second))
    if info['state'] != STATE_UNKNOWN:
        return info
    crop, crop_error = _center_crop(Path(frame), Path(crop_dir) if crop_dir else Path(frame).parent/'.ocr-crops',
                                    run=run, timeout=DIAGNOSTIC_TIMEOUT)
    info['crop_path'] = str(crop) if crop else None
    info['crop_error'] = crop_error
    if crop is None:
        return info
    cropped_text, crop_ocr_error = _ocr_pass(tesseract, crop, '6', run, timeout)
    if crop_ocr_error:
        info['crop_error'] = crop_ocr_error
        return info
    if cropped_text:
        info.update({'text': cropped_text, 'ocr_text': cropped_text, 'ocr_mode': 'crop6'})
        info.update(classify_ocr_text(cropped_text))
    return info


def fresh_webcam_frame(webcam: Path | None, *, now=time.time, max_age: float = FRAME_MAX_AGE):
    if not webcam:
        return None, 'no webcam recording path'
    directory = Path(webcam)
    if not directory.is_dir():
        return None, f'webcam directory missing: {directory}'
    frames = [(p.stat().st_mtime, p) for p in directory.glob('*.jpg') if p.is_file() and p.stat().st_size > 0]
    if not frames:
        return None, 'no webcam frames recorded'
    mtime, latest = max(frames, key=lambda item: (item[0], item[1].name))
    return (latest, '') if now()-mtime <= max_age else (
        None, f'latest webcam frame {latest.name} is {now()-mtime:.1f}s old (limit {max_age:.1f}s)')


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
        return None, f'exit {result.returncode}: {str(result.stderr or stdout or "").strip()[:160]}'
    return stdout, None


def network_diagnostics(*, run=subprocess.run, now=time.time, timeout=DIAGNOSTIC_TIMEOUT) -> dict:
    errors = []
    ifconfig_text, error = _run_text(run, ['ifconfig'], timeout)
    if error:
        errors.append('ifconfig: '+error)
    interface = None
    for block in re.split(r'\n(?=\S)', ifconfig_text or ''):
        if re.search(rf'\binet\s+{re.escape(CONTROLLER_ADDRESS)}\b', block):
            header = block.splitlines()[0]
            flags = re.search(r'flags=\d+<([^>]*)>', header)
            flag_text = flags.group(1) if flags else ''
            status = re.search(r'^\s*status:\s*(\S+)', block, re.M)
            up = ('UP' in flag_text and
                  (status.group(1).lower() == 'active' if status else 'RUNNING' in flag_text))
            interface = {'name': header.split(':', 1)[0].strip(), 'address': CONTROLLER_ADDRESS,
                         'up': bool(up), 'flags': flag_text}
            break
    route, route_error = None, None
    for command in (['route', '-n', 'get', AGENT_HOST], ['ip', 'route', 'get', AGENT_HOST]):
        text, error = _run_text(run, command, timeout)
        match = re.search(r'^\s*interface:\s*(\S+)', text or '', re.M) or re.search(r'\bdev\s+(\S+)', text or '')
        if match:
            flags = re.search(r'flags:\s*<?([^>\n]*)>?', text or '')
            route = {'interface': match.group(1), 'up': not flags or 'UP' in flags.group(1)}
            break
        route_error = error
    if route is None:
        errors.append('route: '+(route_error or 'no route to '+AGENT_HOST))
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
    return {'utc': utc_iso(now()), 'interface': interface, 'route': route,
            'link_ok': bool(interface and interface['up'] and route and route.get('up')
                            and route['interface'] == interface['name']),
            'summary': summary, 'errors': errors}


def parse_hardware_ports(text: str) -> dict:
    entries = {}
    port = device = None
    for line in (text or '').splitlines():
        if line.startswith('Hardware Port:'):
            port = line.split(':', 1)[1].strip()
        elif line.startswith('Device:'):
            device = line.split(':', 1)[1].strip()
        elif line.startswith('Ethernet Address:') and device:
            mac = line.split(':', 1)[1].strip().lower()
            if re.fullmatch(r'[0-9a-f]{2}(?::[0-9a-f]{2}){5}', mac):
                entries[device] = {'device': device, 'hardware_port': port, 'mac': mac}
    return entries


def _learn_identity(device: str, *, run=subprocess.run, timeout=DIAGNOSTIC_TIMEOUT):
    text, error = _run_text(run, ['networksetup', '-listallhardwareports'], timeout)
    if error:
        return None
    return parse_hardware_ports(text).get(device)


def _identity_mac(identity):
    if not isinstance(identity, dict):
        return None
    mac = str(identity.get('mac') or '').strip().lower()
    return mac if re.fullmatch(r'[0-9a-f]{2}(?::[0-9a-f]{2}){5}', mac) else None


def _valid_identity(identity, known_identity=KNOWN_LINK_IDENTITY):
    mac = _identity_mac(identity)
    if not mac:
        return False
    known_mac = _identity_mac(known_identity)
    return not known_mac or mac == known_mac


def _forbidden_link_entry(entry: dict) -> bool:
    port = str(entry.get('hardware_port') or '').strip().lower()
    return ('wi-fi' in port or 'wifi' in port or port == 'ethernet' or 'bridge' in port)


def _find_identity_device(ports: dict, identity: dict, known_identity=KNOWN_LINK_IDENTITY):
    if not _valid_identity(identity, known_identity):
        return None
    mac = _identity_mac(identity)
    matches = [entry for entry in ports.values()
               if entry.get('mac') == mac and not _forbidden_link_entry(entry)]
    return matches[0] if len(matches) == 1 else None


def _link_configured(diag: dict, device: str | None = None) -> bool:
    interface, route = diag.get('interface'), diag.get('route')
    return bool(interface and route and route.get('interface') == interface.get('name')
                and (device is None or interface.get('name') == device))


def ensure_link(identity_path: Path, *, run=subprocess.run, sleep=time.sleep, now=time.time,
                timeout=DIAGNOSTIC_TIMEOUT, attempts: int = 3, known_identity=KNOWN_LINK_IDENTITY,
                log=None) -> dict:
    """Preflight and bounded-retry configure the dedicated VAIO link without touching Wi-Fi or LAN adapters.

    Address/route configuration is accepted while carrier is down (expected while the guest is off); carrier-up
    is never required to let the camera monitor continue."""
    identity_path = Path(identity_path)
    diag = network_diagnostics(run=run, now=now, timeout=timeout)
    if _link_configured(diag):
        device = diag['interface']['name']
        identity = _learn_identity(device, run=run, timeout=timeout)
        if identity and not _valid_identity(identity, known_identity):
            raise ProbeError(f'{CONTROLLER_ADDRESS} is configured on {device} ({identity.get("hardware_port")}), '
                             f'not the known dedicated VAIO link {KNOWN_LINK_IDENTITY!r}; refusing to use it')
        if identity:
            save_json(identity_path, identity)
        _log(log, f'VAIO link: address/route configured on {device} ({diag["summary"]}); carrier '
                  f'{"up" if diag["interface"]["up"] else "down allowed"}')
        return {'ok': True, 'recovered': False, 'device': device, 'identity': identity,
                'carrier_up': diag['interface']['up'], 'attempts': 0, 'network': diag}
    learned = load_json(identity_path)
    if not _valid_identity(learned, known_identity):
        if learned is not None:
            _log(log, f'VAIO link: ignoring invalid or foreign saved identity in {identity_path}: {learned!r}')
        learned = None
    identity = learned or known_identity
    if not _valid_identity(identity, known_identity):
        raise ProbeError(f'cannot identify the dedicated VAIO link: no valid learned identity in {identity_path} '
                         f'and no explicit MAC identity; refusing to change Wi-Fi/LAN')
    ports_text, error = _run_text(run, ['networksetup', '-listallhardwareports'], timeout)
    if error:
        raise ProbeError(f'cannot list hardware ports to identify the dedicated VAIO link: {error}; refusing to '
                         f'change Wi-Fi/LAN')
    entry = _find_identity_device(parse_hardware_ports(ports_text), identity, known_identity)
    if entry is None:
        raise ProbeError(f'cannot identify the dedicated VAIO link device for MAC identity {_identity_mac(identity)} '
                         f'(known {KNOWN_LINK_IDENTITY!r}); refusing to change Wi-Fi/LAN')
    device, last_error = entry['device'], ''
    for attempt in range(1, attempts+1):
        _log(log, f'VAIO link: configuring {device} with {CONTROLLER_ADDRESS} ({diag["summary"]})')
        _out, error = _run_text(run, ['sudo', '-n', 'ifconfig', device, 'inet', CONTROLLER_ADDRESS,
                                      'netmask', LINK_NETMASK, 'up'], timeout)
        if error:
            last_error = f'sudo -n ifconfig {device} failed: {error}'
        else:
            diag = network_diagnostics(run=run, now=now, timeout=timeout)
            if _link_configured(diag, device):
                save_json(identity_path, entry)
                _log(log, f'VAIO link: address/route configured on {device} ({diag["summary"]}); carrier '
                          f'{"up" if diag["interface"]["up"] else "down allowed"}')
                return {'ok': True, 'recovered': True, 'device': device, 'identity': entry,
                        'carrier_up': diag['interface']['up'], 'attempts': attempt, 'network': diag}
            last_error = f'address/route not configured after ifconfig {device}: {diag["summary"]}'
        if attempt < attempts:
            sleep(1)
    raise ProbeError(f'cannot configure the dedicated VAIO link on {device}: {last_error}; refusing to change '
                     f'Wi-Fi/LAN (passwordless sudo -n ifconfig is required)')


def recovery_policy(state: str) -> dict:
    if state not in KNOWN_SCREEN_STATES + (STATE_UNKNOWN,):
        state = STATE_UNKNOWN
    summaries = {
        STATE_NTLDR_MENU: ('NTLDR OS-selection menu visible (inspect the current frame for the highlighted entry); '
                           'no keys sent; Pi HID keyboard is inaccessible before USB enumeration, so automated input '
                           'needs controller repair rather than assuming user inaction.'),
        STATE_BIOS_F1: ('BIOS 0211/F1 keyboard error visible; automated controller input is unavailable (Pi HID '
                        'keyboard is inaccessible before USB enumeration); do not assume the user has not already acted.'),
        STATE_GRUB: 'GRUB boot menu visible; selected entry not verified; no keys sent.',
        STATE_DESKTOP: 'Dross desktop window text visible (camera state only; never readiness evidence).',
        STATE_NETBOOT: 'Linux netboot console/agent visible.',
        STATE_UNKNOWN: ('Current state unknown (bounded webcam OCR/network unavailable, stale or conflicting); '
                        'fail closed: no keys sent, do not assume BIOS F1 or a menu.'),
    }
    return {'state': state, 'known_recoverable_menu': state == STATE_NTLDR_MENU,
            'auto_send': False, 'fail_closed': state == STATE_UNKNOWN, 'summary': summaries[state]}


class ProbeMonitor:
    """Bounded current-frame OCR + link/route observations for a VAIO session; never readiness or clean shutdown."""

    def __init__(self, out: Path, *, webcam=None, run=subprocess.run, now=time.time,
                 monotonic=time.monotonic, log=None, identity_path=None):
        self.out = Path(out)
        self.out.mkdir(parents=True, exist_ok=True)
        self.webcam = Path(webcam) if webcam else None
        self.identity_path = Path(identity_path) if identity_path else None
        self.run, self.now, self.monotonic, self.log = run, now, monotonic, log
        self.started_at, self.started_mono = now(), monotonic()
        self.current, self.events = None, []
        self.json_path, self.log_path = self.out/'monitor.json', self.out/'monitor.log'

    def observe(self, *, agent_reachable=None, agent_status=None, agent_error=None) -> dict:
        now_value = self.now()
        frame, error = fresh_webcam_frame(self.webcam, now=lambda: now_value)
        webcam = {'state': STATE_UNKNOWN, 'reason': error, 'frame': None, 'frame_age_seconds': None,
                  'selected_item': None, 'error': error}
        if frame is not None:
            ocr = ocr_frame(frame, run=self.run, crop_dir=self.out/'monitor'/'crops')
            webcam = {'state': ocr['state'], 'reason': ocr['reason'], 'frame': str(frame),
                      'frame_age_seconds': round(max(0.0, now_value-frame.stat().st_mtime), 1),
                      'ocr_ok': ocr['ok'], 'ocr_mode': ocr.get('ocr_mode'),
                      'ocr_text': (ocr.get('ocr_text') or ocr.get('text') or '')[:4000],
                      'crop_path': ocr.get('crop_path'), 'crop_error': ocr.get('crop_error'),
                      'selected_item': ocr.get('selected_item'),
                      'error': ocr.get('error'), 'fallback_error': ocr.get('fallback_error')}
        network = network_diagnostics(run=self.run, now=lambda: now_value)
        if (self.identity_path and _link_configured(network) and not self.identity_path.is_file()):
            identity = _learn_identity(network['interface']['name'], run=self.run, timeout=DIAGNOSTIC_TIMEOUT)
            if identity and _valid_identity(identity, KNOWN_LINK_IDENTITY):
                try:
                    save_json(self.identity_path, identity)
                except OSError:
                    pass
        state, reason = webcam['state'], webcam['reason']
        if state != STATE_UNKNOWN and agent_reachable is True and state != STATE_NETBOOT:
            state, reason = STATE_UNKNOWN, f'conflicting evidence: webcam {webcam["state"]} but netboot agent reachable'
        elif state == STATE_UNKNOWN and agent_reachable is True:
            state, reason = STATE_NETBOOT, 'netboot agent reachable (webcam state unknown)'
        elif agent_reachable is False:
            reason = (reason + '; netboot agent unreachable').strip('; ')
        observation = {
            'utc': utc_iso(now_value), 'observed_at': now_value,
            'elapsed_seconds': round(self.monotonic()-self.started_mono, 1),
            'state': state, 'reason': reason, 'webcam': webcam, 'network': network,
            'agent': {'reachable': agent_reachable, 'error': agent_error,
                      'fields': agent_status.get('fields') if isinstance(agent_status, dict) else None},
            'policy': recovery_policy(state), 'fresh': True, 'age_seconds': 0.0,
        }
        previous, self.current = self.current, observation
        if previous is None or previous['state'] != state:
            event = json.loads(json.dumps(observation))
            event['change'] = len(self.events) + 1
            self.events.append(event)
            line = (f"{event['utc']} +{event['elapsed_seconds']}s state={event['state']} reason={event['reason']} "
                    f"frame={event['webcam']['frame']} network={event['network']['summary']}")
            try:
                with self.log_path.open('a') as handle:
                    handle.write(line+'\n')
            except OSError:
                pass
            _log(self.log, 'VAIO monitor: '+line)
        try:
            save_json(self.json_path, {'started_utc': utc_iso(self.started_at), 'updated_utc': utc_iso(now_value),
                                       'current': self.snapshot(), 'events': self.events})
        except OSError:
            pass
        return self.snapshot()

    def snapshot(self) -> dict:
        if self.current is None:
            return {'state': STATE_UNKNOWN, 'reason': 'no observation yet', 'fresh': False,
                    'age_seconds': None, 'webcam': None, 'network': None, 'agent': None,
                    'policy': recovery_policy(STATE_UNKNOWN)}
        observation = json.loads(json.dumps(self.current))
        age = max(0.0, self.now() - observation['observed_at'])
        observation['age_seconds'] = round(age, 1)
        observation['fresh'] = age <= STATE_MAX_AGE
        if not observation['fresh']:
            observation['observed_state'] = observation['state']
            observation['state'] = STATE_UNKNOWN
            observation['reason'] = 'stale monitor observation'
            observation['policy'] = recovery_policy(STATE_UNKNOWN)
        return observation

    def summary(self) -> dict:
        current = self.snapshot()
        return {'state': current['state'], 'fresh': current['fresh'], 'current': current,
                'events': json.loads(json.dumps(self.events)), 'state_changes': len(self.events),
                'path': str(self.json_path), 'log': str(self.log_path)}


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
    return f"{snapshot.get('policy', {}).get('summary', recovery_policy(STATE_UNKNOWN)['summary'])} {S4_NOTE}"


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
              monitor_factory=None, link_run=subprocess.run) -> dict:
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
    if isinstance(agent, Agent):
        ensure_link(machine_dir/'link-identity.json', run=link_run, log=log)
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
        monitor = ProbeMonitor(out, webcam=webcam_path, log=log,
                               identity_path=machine_dir/'link-identity.json')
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
                           monitor=monitor,
                           link_identity=machine_dir/'link-identity.json' if isinstance(agent, Agent) else None,
                           link_run=link_run)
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
         timeout: float | None = None, log=None, monitor_factory=None,
         link_run=subprocess.run) -> dict:
    """There is no early control channel in the pinned runtime: wait for the VAIO to return to netboot and record
    that this was not a graceful guest filesystem stop."""
    out = Path(session['out'])
    out.mkdir(parents=True, exist_ok=True)
    agent = agent or Agent()
    identity_path = Path(session_path).parent/'link-identity.json'
    if isinstance(agent, Agent):
        ensure_link(identity_path, run=link_run, log=log)
    timeout = timeout if timeout is not None else int(session.get('seconds') or 300) + 360
    monitor = None
    if monitor_factory is not None:
        monitor = monitor_factory(out, webcam=session.get('webcam'), log=log)
    elif session.get('webcam'):
        monitor = ProbeMonitor(out, webcam=session['webcam'], log=log)
    try:
        back = wait_reachable(agent, timeout=timeout, sleep=sleep, monotonic=monotonic, poll=poll, log=log,
                              monitor=monitor,
                              link_identity=identity_path if isinstance(agent, Agent) else None,
                              link_run=link_run)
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
