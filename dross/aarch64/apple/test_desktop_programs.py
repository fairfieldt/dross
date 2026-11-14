#!/usr/bin/env python3
"""desktop.py with a writable disk: shipped programs live there, served as `programs` and made before the launcher looks."""
import importlib.util
import ipaddress
from pathlib import Path
import sys
import unittest

HERE = Path(__file__).resolve().parent
sys.path[:0] = [str(HERE), str(HERE.parents[1] / 'rv64')]
spec = importlib.util.spec_from_file_location('apple_desktop', HERE / 'desktop.py')
desktop = importlib.util.module_from_spec(spec)
spec.loader.exec_module(desktop)
desktop_graph = desktop.desktop_graph

BASE = '''channel seat
native virtiod @disk=disk @ethernet=ethernet
broker @services=view/desktop %rules/desktop=files:files
native fsd @disk=block @root=service %writable=1 %files-root=/home %source-root=/home
native unix-netd @ethernet=ethernet @netadmin=services @netready=ready %dns-server=10.0.2.3
require fsready 60000 7265616479
native oscar-session @display=display
native oscar-launcher @services=services %rag=rd.tdf.sh %start=terminal %proxy=127.0.0.1:1055 %source-path=/disk/home
service oscar-tray @tray=tray @trayview=services
sleep 604800000
reboot
'''


def configure(**options):
    return desktop.configuration(BASE, ipaddress.IPv4Interface('192.168.0.206/24'),
                                 ipaddress.IPv4Address('192.168.0.1'), ipaddress.IPv4Address('192.168.0.1'),
                                 'terminal', **options)


class Programs(unittest.TestCase):
    def test_a_writable_disk_serves_shipped_programs(self):
        lines = configure(writable_root='/home', filesystem_uuid='5427c868-97ce-40d8-8ada-0cab94b35735').splitlines()
        fsd = next(line for line in lines if line.startswith('native fsd '))
        broker = next(line for line in lines if line.startswith('broker '))
        self.assertIn('%programs-root=/oscar', fsd.split())
        rules = next(w for w in broker.split() if w.startswith('%rules/desktop=')).split('=', 1)[1].split(',')
        self.assertIn('programs:files', rules)
        made = next(i for i, line in enumerate(lines)
                    if line.startswith(f'check /bin/busybox 0 mkdir -p /disk/oscar/bin/{desktop.PROTOCOL_VERSION} '))
        self.assertLess(lines.index(desktop_graph.READY), made)
        self.assertLess(made, next(i for i, line in enumerate(lines) if line.startswith('service oscar-launcher ')))

    def test_every_image_serves_the_programs_folder(self):
        # ship.py reaches every hallow image (the one desktop graph): the disk is writable and the folder served.
        text = configure()
        fsd = next(line for line in text.splitlines() if line.startswith('native fsd '))
        self.assertIn('%programs-root=/oscar', fsd.split())
        self.assertIn('%writable=1', fsd.split())
        launcher = next(line for line in text.splitlines() if line.startswith('service oscar-launcher '))
        self.assertIn(f'%shipped=/oscar/bin/{desktop.PROTOCOL_VERSION}/oscar-launcher', launcher.split())


class Rag(unittest.TestCase):
    def launcher(self, **options):
        text = configure(writable_root='/home', filesystem_uuid='5427c868-97ce-40d8-8ada-0cab94b35735', **options)
        return next(line for line in text.splitlines() if line.startswith('service oscar-launcher ')).split()

    def test_with_tailscale_rag_connects_by_a_name_the_proxy_resolves(self):
        words = self.launcher(tailscale=True)
        self.assertIn('%proxy=127.0.0.1:1055', words)
        self.assertIn('%rag=rd.tdf.sh', words)
        self.assertIn('%rag-at=rd.camel-vibes.ts.net:443', words)

    def test_without_tailscale_there_is_no_proxy_or_tailnet_address(self):
        words = self.launcher()
        self.assertNotIn('%proxy=127.0.0.1:1055', words)
        self.assertFalse(any(word.startswith('%rag-at=') for word in words))


class DataDisk(unittest.TestCase):
    def fsd(self, **options):
        lines = configure(writable_root='/home', **options).splitlines()
        return next(line for line in lines if line.startswith('native fsd ')).split()

    def test_the_data_disk_is_found_by_its_label(self):
        words = self.fsd()
        self.assertIn('%label=DROSSDATA', words)
        self.assertFalse(any(word.startswith(('%uuid=', '%partition=')) for word in words))

    def test_a_test_image_may_pin_the_uuid_too(self):
        words = self.fsd(filesystem_uuid='5427c868-97ce-40d8-8ada-0cab94b35735')
        self.assertIn('%label=DROSSDATA', words)
        self.assertIn('%uuid=5427c868-97ce-40d8-8ada-0cab94b35735', words)

class BootUpdate(unittest.TestCase):
    def test_boot_update_serves_drossboot_only_and_passes_init_checks(self):
        text = configure(boot_update=True)
        ans = next(line for line in text.splitlines() if line.startswith('service apple-ans '))
        self.assertIn('%partition=8BA673CE-7483-40A4-B417-94081283AA78', ans.split())
        self.assertIn('@bootslots=block', ans.split())
        self.assertIn('service boot-update @+bootslots=block @bootview=view %command=apply %slot=$dross-boot-slot', text)
        lines = text.splitlines()
        self.assertGreater(next(i for i, l in enumerate(lines) if l.startswith('service boot-update ')),
                           next(i for i, l in enumerate(lines) if l.startswith('service oscar-launcher ')))
        self.assertIn('channel bootslots\n', text)
        broker = next(line for line in text.splitlines() if line.startswith('broker '))
        self.assertIn('@bootview=view/bootupdate %rules/bootupdate=files:files', broker)
        sys.path.insert(0, str(HERE.parents[1] / 'user/init/tools'))
        import init_conf_check
        self.assertEqual(init_conf_check.check(text), [])

    def test_without_it_the_internal_disk_is_unowned(self):
        self.assertNotIn('apple-ans', configure())

    def test_fsd_links_the_old_usb_layout_before_serving(self):
        fsd = next(line for line in configure().splitlines() if line.startswith('native fsd ')).split()
        self.assertIn('%link=/home:/dross-m2/home,/oscar:/dross-m2/oscar,/wifi:/dross-m2/wifi', fsd)
        self.assertIn('%files-root=/home', fsd)
        wifi = next(line for line in configure(wifi=True).splitlines() if line.startswith('native fsd ')).split()
        self.assertIn('%wifi-root=/wifi', wifi)

    def test_a_read_only_disk_is_written_by_nothing(self):
        text = configure(writable_root='/home', filesystem_uuid='5427c868-97ce-40d8-8ada-0cab94b35735', tailscale=True,
                         read_only=True)
        fsd = next(line for line in text.splitlines() if line.startswith('native fsd ')).split()
        self.assertNotIn('%writable=1', fsd)
        self.assertFalse([w for w in fsd if w.startswith('%link=')])
        for word in ['logd', 'mkdir', 'tailscale']:
            self.assertNotIn(word, text)
        # SSH comes first, and the disk is waited for, not required.
        lines = text.splitlines()
        self.assertLess(next(i for i, l in enumerate(lines) if 'sshd-loop.sh' in l), lines.index(desktop_graph.READY))

    def test_a_writable_disk_keeps_the_kernel_log(self):
        lines = configure(writable_root='/home', filesystem_uuid='5427c868-97ce-40d8-8ada-0cab94b35735').splitlines()
        logd = lines.index('service /usr/bin/logd %unix=1 /disk/log')
        self.assertLess(lines.index(desktop_graph.READY), logd)
        # Every hallow image has the writable disk (the one desktop graph), so every one keeps the log.
        self.assertIn('service /usr/bin/logd %unix=1 /disk/log', configure().splitlines())


if __name__ == '__main__':
    unittest.main()
