"""Getting hallow's installed m1n1 proxy while the development cable stays plugged in.

dross's installed stage 1 (m1n1_installed v4) keeps the proxy only when a client claims it within CLAIM_MS of the
host seeing its ports; otherwise it boots DROSSBOOT. So every runner that needs the proxy claims it:
  ensure_proxy   at the start: claims a proxy that is up, or restarts the running dross over SSH and claims the
                 gate as it comes up
  claim_when_up  after a test boot ends (watchdog, SMC restart): claims the gate as the ports reappear, so hallow
                 comes back to the proxy and not to the installed desktop
An unclaimed restart leaves hallow on the installed desktop, which is where the user wants it.
"""
from pathlib import Path
import subprocess
import sys
import time

from m1n1_installed import claim_proxy, installed_proxy
import hallow_host

# The test key hallow's images authorize. The running system is found by hallow_host when no target is given.
KEY = Path.home() / '.config/dross/apple-m2-20261110/aarch64/test-client'
PRIMARY = '/dev/cu.usbmodemRP40JV9R5W1'
SECONDARY = '/dev/cu.usbmodemRP40JV9R5W3'


def ports():
    from serial.tools import list_ports
    return {p.device: p.description for p in list_ports.comports() if p.vid == 0x1209 and p.pid == 0x316d}


def proxy_up(primary=PRIMARY, secondary=SECONDARY):
    found = ports()
    return installed_proxy(found.get(primary)) and installed_proxy(found.get(secondary))


def claim_when_up(proxyclient, deadline, primary=PRIMARY, secondary=SECONDARY, poll=0.1):
    """Claims the installed proxy as soon as both its ports are there. True when claimed before `deadline`."""
    while time.monotonic() < deadline:
        if proxy_up(primary, secondary):
            try:
                claim_proxy(proxyclient, primary)
                return True
            except Exception:
                # The port came and went (a restart in progress): keep watching.
                pass
        time.sleep(poll)
    return False


def restart_dross(target=None, key=KEY, primary=PRIMARY, secondary=SECONDARY, patience=120):
    """Asks the running dross to restart: one `reboot`, which powerd ends cleanly (about 70 s on hallow). Only if the
    session is still up after `patience` s, the SMC restart remote-restart.py ships (images from 71361045 on). Never
    sends `reboot` twice: a slow one is already ending the session. True if a restart is under way."""
    target = target or 'root@' + hallow_host.host()
    before = uptime(target, key)
    request_reboot(target, key)
    deadline = time.monotonic() + patience
    while time.monotonic() < deadline:
        if proxy_up(primary, secondary):
            return True
        now = uptime(target, key)
        if now is None or (before is not None and now < before):
            return True
        time.sleep(3)
    host = target.split('@', 1)[-1]
    result = subprocess.run([sys.executable, str(Path(__file__).with_name('remote-restart.py')), '--host', host, '--key', str(key)],
                            capture_output=True, text=True, timeout=300)
    return result.returncode == 0


def ssh_argv(target, key, timeout=6):
    return ['/usr/bin/ssh', '-i', str(key), '-o', 'IdentitiesOnly=yes', '-o', 'BatchMode=yes', '-o', f'ConnectTimeout={timeout}',
            '-o', 'StrictHostKeyChecking=no', '-o', 'UserKnownHostsFile=/dev/null', '-o', 'LogLevel=ERROR', target]


def uptime(target, key):
    """Seconds the running dross has been up, or None if it doesn't answer."""
    try:
        result = subprocess.run(ssh_argv(target, key, 4) + ['cut -d" " -f1 /proc/uptime'], capture_output=True,
                                text=True, timeout=12)
        return float(result.stdout.strip()) if result.returncode == 0 else None
    except (subprocess.TimeoutExpired, ValueError):
        return None


def request_reboot(target, key):
    """Sends `reboot` once. It may not return: the session can end before ssh hears back."""
    try:
        subprocess.run(ssh_argv(target, key) + ['reboot'], capture_output=True, timeout=30)
    except subprocess.TimeoutExpired:
        pass


def ensure_proxy(proxyclient, primary=PRIMARY, secondary=SECONDARY, timeout=240, target=None, key=KEY, log=print):
    """The installed proxy, claimed: 'up' if it already was, 'restarted' if the running dross had to restart."""
    if proxy_up(primary, secondary):
        claim_proxy(proxyclient, primary)
        return 'up'
    found = ports()
    description = found.get(primary, '')
    if (description.startswith('m1n1 uartproxy ') and description == found.get(secondary)
            and not installed_proxy(description)):
        # A failed upload can leave the RAM-loaded m1n1 running before its watchdog
        # was armed. Restore the installed gate instead of trying SSH to an absent OS.
        log('Restarting the RAM proxy to recover the installed gate')
        restart_ram_proxy(proxyclient, primary)
        if not claim_when_up(proxyclient, time.monotonic() + timeout, primary, secondary):
            raise RuntimeError('the installed proxy did not return after restarting the RAM proxy')
        return 'restarted RAM proxy'
    target = target or 'root@' + hallow_host.host()
    log(f'hallow is not at the proxy; restarting dross at {target} and claiming the gate')
    if not restart_dross(target, key):
        raise RuntimeError(f'could not ask {target} to restart, and the proxy is not up')
    if not claim_when_up(proxyclient, time.monotonic() + timeout, primary, secondary):
        raise RuntimeError(f'the installed proxy did not come up within {timeout} s of restarting dross')
    return 'restarted'


def restart_ram_proxy(proxyclient, port):
    if str(proxyclient) not in sys.path:
        sys.path.insert(0, str(proxyclient))
    from m1n1.proxy import UartInterface, M1N1Proxy
    iface = UartInterface(port)
    try:
        proxy = M1N1Proxy(iface)
        if proxy.get_chipid() != 0x8112:
            raise RuntimeError('RAM proxy is not T8112; nothing restarted')
        proxy.reboot()
        iface.dev.flush()
        # Keep the port open until the no-reply reboot request has been consumed.
        try:
            iface.dev.read(1)
        except Exception:
            pass
    finally:
        iface.dev.close()
