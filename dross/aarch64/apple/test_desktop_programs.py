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

BASE = '''channel seat
native virtiod @disk=disk @ethernet=ethernet
broker @services=view/desktop %rules/desktop=files:files
native fsd @disk=block @root=service %writable=1 %files-root=/home %source-root=/home
native unix-netd @ethernet=ethernet @netadmin=services @netready=ready %dns-server=10.0.2.3
require fsready 60000 7265616479
native oscar-session @display=display
native oscar-launcher @services=services %rag=rd.tdf.sh %start=terminal %proxy=127.0.0.1:1055 %source-path=/disk/home
sleep 604800000
reboot
'''


def configure(**options):
    return desktop.configuration(BASE, ipaddress.IPv4Interface('192.168.0.206/24'),
                                 ipaddress.IPv4Address('192.168.0.1'), ipaddress.IPv4Address('192.168.0.1'),
                                 'terminal', **options)


class Programs(unittest.TestCase):
    def test_a_writable_disk_serves_shipped_programs(self):
        lines = configure(writable_root='/dross-m2/home', filesystem_uuid='5427c868-97ce-40d8-8ada-0cab94b35735').splitlines()
        fsd = next(line for line in lines if line.startswith('native fsd '))
        broker = next(line for line in lines if line.startswith('broker '))
        self.assertIn('%programs-root=/dross-m2/oscar', fsd.split())
        self.assertIn('%rules/desktop=programs:files,', broker)
        made = lines.index(f'check /bin/busybox 0 mkdir -p /disk/dross-m2/oscar/bin/{desktop.PROTOCOL_VERSION}')
        self.assertLess(lines.index('require fsready 60000 7265616479'), made)
        self.assertLess(made, next(i for i, line in enumerate(lines) if line.startswith('native oscar-launcher ')))

    def test_a_read_only_disk_has_no_programs_service(self):
        text = configure()
        self.assertNotIn('programs', text)
        self.assertNotIn('/dross-m2/oscar', text)


class Rag(unittest.TestCase):
    def launcher(self, **options):
        text = configure(writable_root='/dross-m2/home', filesystem_uuid='5427c868-97ce-40d8-8ada-0cab94b35735', **options)
        return next(line for line in text.splitlines() if line.startswith('native oscar-launcher ')).split()

    def test_with_tailscale_rag_connects_by_a_name_the_proxy_resolves(self):
        words = self.launcher(tailscale=True)
        self.assertIn('%proxy=127.0.0.1:1055', words)
        self.assertIn('%rag=rd.tdf.sh', words)
        self.assertIn(f'%rag-at={desktop.RAG_TAILNET_ADDRESS}', words)

    def test_without_tailscale_there_is_no_proxy_or_tailnet_address(self):
        words = self.launcher()
        self.assertNotIn('%proxy=127.0.0.1:1055', words)
        self.assertFalse(any(word.startswith('%rag-at=') for word in words))


    def test_boot_update_serves_drossboot_to_its_one_client(self):
        # Task #2030: apple-ans binds DROSSBOOT by its GUID for boot-update; both restart as services.
        text = configure(boot_update=True)
        lines = text.splitlines()
        ans = next(line for line in lines if line.startswith('service apple-ans '))
        self.assertIn('%partition=8BA673CE-7483-40A4-B417-94081283AA78', ans.split())
        self.assertIn('@bootslots=block', ans.split())
        update = next(line for line in lines if line.startswith('service boot-update '))
        self.assertIn('%command=apply', update.split())
        self.assertIn(' @bootview=view/bootupdate %rules/bootupdate=files:files', next(l for l in lines if l.startswith('broker ')))
        self.assertLess(lines.index(ans), lines.index('require netready 30000 7265616479'))
        for channel in ['channel bootslots', 'channel bootview']:
            self.assertEqual(lines.count(channel), 1)
        sys.path.insert(0, str(HERE.parents[1] / 'user/init/tools'))
        import init_conf_check
        self.assertEqual(init_conf_check.check(text), [])
        self.assertNotIn('apple-ans', configure())


if __name__ == '__main__':
    unittest.main()
