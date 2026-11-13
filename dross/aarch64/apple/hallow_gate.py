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

# The installed system on the tailnet, and the test key its image authorizes.
DROSS = 'root@hallow-dross'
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


def restart_dross(target=DROSS, key=KEY):
    """Asks the running dross to restart: `reboot` through powerd, or, if that hangs or is refused, the SMC restart
    remote-restart.py ships (images from integration 71361045 on). True if a restart is under way."""
    if reboot_request(target, key):
        return True
    host = target.split('@', 1)[-1]
    result = subprocess.run([sys.executable, str(Path(__file__).with_name('remote-restart.py')), '--host', host],
                            capture_output=True, text=True, timeout=300)
    return result.returncode == 0


def reboot_request(target, key):
    """`reboot` from a shell, which powerd ends cleanly. False if it hangs or is refused."""
    argv = ['/usr/bin/ssh', '-i', str(key), '-o', 'IdentitiesOnly=yes', '-o', 'BatchMode=yes', '-o', 'ConnectTimeout=6',
            '-o', 'StrictHostKeyChecking=no', '-o', 'UserKnownHostsFile=/dev/null', '-o', 'LogLevel=ERROR', target, 'reboot']
    try:
        result = subprocess.run(argv, capture_output=True, timeout=30)
    except subprocess.TimeoutExpired:
        return False
    # The session may end before ssh hears back; 255 then is the connection closing, not a refusal.
    return result.returncode in (0, 255)


def ensure_proxy(proxyclient, primary=PRIMARY, secondary=SECONDARY, timeout=240, target=DROSS, key=KEY, log=print):
    """The installed proxy, claimed: 'up' if it already was, 'restarted' if the running dross had to restart."""
    if proxy_up(primary, secondary):
        claim_proxy(proxyclient, primary)
        return 'up'
    log(f'hallow is not at the proxy; restarting dross at {target} and claiming the gate')
    if not restart_dross(target, key):
        raise RuntimeError(f'could not ask {target} to restart, and the proxy is not up')
    if not claim_when_up(proxyclient, time.monotonic() + timeout, primary, secondary):
        raise RuntimeError(f'the installed proxy did not come up within {timeout} s of restarting dross')
    return 'restarted'
