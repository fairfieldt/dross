#!/usr/bin/env python3
"""tcp6-relay on QEMU virt under HVF, in the phone's Unix shape with no network device: unix-netd (loopback only),
Dropbear on 127.0.0.1:22 from phone/stage_unix.py's archive, tcp6-relay on [::]:2222, and tcp6-relay-check connecting
to [::1]:2222, which must see Dropbear's version line and key exchange through the relay. QEMU's user network can't
forward to an IPv6 guest address, so the client runs in the guest. Needs unix/build.py --arch aarch64 and
`cargo build --release --target aarch64-unknown-none -p tcp6-relay --target-dir NATIVE`.

    python3 phone/qemu_tcp6_relay.py WORK NATIVE/aarch64-unknown-none/release
"""
import subprocess, sys
from pathlib import Path
D = Path(__file__).resolve().parents[1]
work = Path(sys.argv[1]); work.mkdir(parents=True, exist_ok=True)
sys.path.insert(0, str(D / 'rv64')); sys.path.insert(0, str(D / 'phone'))
from pack import pack
import stage_unix
U = D / 'unix/target/aarch64'
N = Path(sys.argv[2])
stage_unix.stage(U, work, check_keys=True)
conf = '''channel netready
channel tcp6
channel tcp6c
netservice netservice
native unix-netd @netservice=service @netready=ready @tcp6=native/network @tcp6c=native/connect
wait netready 30000
native tcp6-relay @tcp6=network %port=2222
start /bin/busybox sh /etc/phone-sshd.sh
sleep 1500
native-check tcp6-relay-check 0 @tcp6c=network %port=2222
check /bin/busybox 0 sh /etc/phone-ssh-check.sh
reboot
'''
(work / 'init.conf').write_text(conf)
pack(work / 'modules', [('init', U / 'kernel/aarch64-unknown-none/release/init'), ('unixd', U / 'kernel/aarch64-unknown-none/release/unixd'),
                        ('unix-netd', U / 'native/aarch64-unknown-none/release/unix-netd'),
                        ('tcp6-relay', N / 'tcp6-relay'), ('tcp6-relay-check', N / 'tcp6-relay-check'), ('rootfs.tar', work / 'rootfs.tar'), ('init.conf', work / 'init.conf')])
subprocess.run([sys.executable, str(D / 'aarch64/image.py'), str(U / 'kernel/aarch64-unknown-none-softfloat/release/dross'),
                str(work / 'Image')], check=True, stdout=subprocess.DEVNULL)
cmd = ['qemu-system-aarch64', '-machine', 'virt,gic-version=3', '-accel', 'hvf', '-cpu', 'host', '-smp', '4', '-m', '2G',
       '-kernel', str(work / 'Image'), '-initrd', str(work / 'modules'), '-nographic', '-monitor', 'none', '-no-reboot', '-nic', 'none']
r = subprocess.run(cmd, capture_output=True, timeout=120, stdin=subprocess.DEVNULL)
(work / 'qemu.log').write_bytes(r.stdout + r.stderr)
out = r.stdout.decode(errors='replace')
ok = 'tcp6-relay-check: PASS' in out and 'all checks passed' in out
print('PASS' if ok else 'FAIL', work / 'qemu.log')
sys.exit(0 if ok else 1)
