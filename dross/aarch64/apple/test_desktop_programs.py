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
native oscar-launcher @services=services %rag=rd.tdf.sh %start=terminal %proxy=127.0.0.1:1055 %source-path=/disk/home @module/oscar-browser-window=module/oscar-browser-window
service oscar-tray @tray=tray @trayview=services
sleep 604800000
reboot
'''


# The data disk's fsd is a service (the graph's); hallow's system disk keeps a native one of its own.
FSD = ('service fsd ', 'native fsd ')


def configure(**options):
    return desktop.configuration(BASE, ipaddress.IPv4Interface('192.168.0.206/24'),
                                 ipaddress.IPv4Address('192.168.0.1'), ipaddress.IPv4Address('192.168.0.1'),
                                 'terminal', **options)


class Programs(unittest.TestCase):
    def test_a_writable_disk_serves_shipped_programs(self):
        lines = configure(writable_root='/home', filesystem_uuid='5427c868-97ce-40d8-8ada-0cab94b35735').splitlines()
        fsd = next(line for line in lines if line.startswith(FSD))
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
        fsd = next(line for line in text.splitlines() if line.startswith(FSD))
        self.assertIn('%programs-root=/oscar', fsd.split())
        self.assertIn('%writable=1', fsd.split())
        launcher = next(line for line in text.splitlines() if line.startswith('service oscar-launcher '))
        self.assertIn(f'%shipped=/oscar/bin/{desktop.PROTOCOL_VERSION}/oscar-launcher', launcher.split())


class Rag(unittest.TestCase):
    def launcher(self, **options):
        text = configure(writable_root='/home', filesystem_uuid='5427c868-97ce-40d8-8ada-0cab94b35735', **options)
        return next(line for line in text.splitlines() if line.startswith('service oscar-launcher ')).split()

    def test_with_tailscale_rag_connects_by_a_name_netd_resolves(self):
        words = self.launcher(tailscale=True)
        self.assertFalse(any(word.startswith('%proxy=') for word in words))
        self.assertIn('%rag=rd.tdf.sh', words)
        self.assertIn('%rag-at=rd.camel-vibes.ts.net:443', words)

    def test_without_tailscale_there_is_no_proxy_or_tailnet_address(self):
        words = self.launcher()
        self.assertFalse(any(word.startswith('%proxy=') for word in words))
        self.assertFalse(any(word.startswith('%rag-at=') for word in words))


class DataDisk(unittest.TestCase):
    def fsd(self, **options):
        lines = configure(writable_root='/home', **options).splitlines()
        return next(line for line in lines if line.startswith(FSD)).split()

    def test_the_data_disk_is_found_by_its_label(self):
        words = self.fsd()
        self.assertIn('%label=DROSSDATA', words)
        self.assertFalse(any(word.startswith(('%uuid=', '%partition=')) for word in words))

    def test_a_test_image_may_pin_the_uuid_too(self):
        words = self.fsd(filesystem_uuid='5427c868-97ce-40d8-8ada-0cab94b35735')
        self.assertIn('%label=DROSSDATA', words)
        self.assertIn('%uuid=5427c868-97ce-40d8-8ada-0cab94b35735', words)

    def test_the_format_boot_names_partition_2_as_the_old_filesystem_has_no_label(self):
        words = self.fsd(filesystem_uuid='0656a811-e662-4419-bcfe-db98b04c0fed',
                         format_replace='5427c868-97ce-40d8-8ada-0cab94b35735')
        for word in ('%partition=2', '%format=1', '%replace=5427c868-97ce-40d8-8ada-0cab94b35735',
                     '%uuid=0656a811-e662-4419-bcfe-db98b04c0fed', '%writable=1'):
            self.assertIn(word, words)
        self.assertNotIn('%label=DROSSDATA', words)

class TailscaleState(unittest.TestCase):
    def test_with_a_system_disk_the_state_is_there_and_needs_no_data_disk(self):
        self.assertEqual(desktop.desktop_graph.tailscale_state('hallow', {'boot-update'}), '/system/tailscale')
        lines = configure(boot_update=True, tailscale=True, read_only=True).splitlines()
        start = lines.index('start /bin/busybox sh /etc/tailscale.sh')
        self.assertLess(lines.index('wait sysready 60000'), start)
        self.assertFalse(any('/disk/.tailscale' in line for line in lines))

    def test_hallow_always_keeps_it_on_the_system_disk(self):
        # Every hallow image has the system disk (Wi-Fi's saved networks are there), so Tailscale's state is too; a
        # platform without one keeps the data disk's.
        self.assertEqual(desktop.desktop_graph.tailscale_state('aarch64'), '/disk/.tailscale')
        lines = configure(writable_root='/home', tailscale=True).splitlines()
        self.assertIn('start /bin/busybox sh /etc/tailscale.sh', lines)
        self.assertFalse(any('/disk/.tailscale' in line for line in lines))

class BootUpdate(unittest.TestCase):
    def test_boot_update_serves_only_its_two_internal_partitions_and_passes_init_checks(self):
        text = configure(boot_update=True)
        lines = text.splitlines()
        ans = next(line for line in lines if line.startswith('service apple-ans ')).split()
        # dross-data to its own fsd, DROSSBOOT to boot-update; never the macOS container.
        self.assertEqual([w for w in ans if w.startswith('%partition')], ['%partition=25F00017-230B-4A7B-8726-AF814DDFAA01',
                                                                          '%partition2=8BA673CE-7483-40A4-B417-94081283AA78'])
        self.assertIn('@sysdisk=block', ans)
        self.assertIn('@bootslots=block2', ans)
        fsds = [line.split() for line in lines if line.startswith(FSD)]
        self.assertEqual(len(fsds), 2)
        system = next(words for words in fsds if '@+sysdisk=block' in words)
        for word in ('@sysroot=service', '@sysfiles=files', '%writable=1', '%format=1',
                     '%uuid=70bccb5d-3c54-44cf-b96e-ce82d70d6244', '%private-only=1'):
            self.assertIn(word, system)
        # The user's fsd (a service, restartable) comes first, and the system fsd right
        # after it, before SSH starts: nothing can reach /system before its server runs.
        self.assertIn('@disk=block', fsds[0])
        at = lambda prefix: next(i for i, l in enumerate(lines) if l.startswith(prefix))
        self.assertEqual(at('native fsd @+sysdisk='), at('service fsd ') + 1)
        self.assertLess(at('native fsd @+sysdisk='), at('service /usr/sbin/dropbear '))
        self.assertLess(at('native fsd @+sysdisk='), at('wait sysready '))
        self.assertIn('mount sysroot /system', lines)
        index = lambda prefix: next(i for i, l in enumerate(lines) if l.startswith(prefix))
        self.assertLess(index('service apple-ans '), index('native fsd @+sysdisk='))
        self.assertIn('service boot-update @+bootslots=block @+sysfiles=files %command=apply %slot=$dross-boot-slot', text)
        self.assertGreater(index('service boot-update '), index('service oscar-launcher '))
        # Updates don't go through the user's files or the broker.
        self.assertNotIn('bootview', text)
        sys.path.insert(0, str(HERE.parents[1] / 'user/init/tools'))
        import init_conf_check
        self.assertEqual(init_conf_check.check(text), [])

    def test_read_only_user_disk_keeps_the_staging_disk_writable(self):
        text = configure(boot_update=True, read_only=True)
        fsds = [line.split() for line in text.splitlines() if line.startswith(FSD)]
        user = next(words for words in fsds if '@disk=block' in words)
        system = next(words for words in fsds if '@+sysdisk=block' in words)
        self.assertNotIn('%writable=1', user)
        self.assertIn('%writable=1', system)

    def test_the_internal_disk_always_serves_the_system_partition(self):
        # Wi-Fi's saved networks need it, so every image has it; boot-update adds the boot partition.
        ans = next(line for line in configure().splitlines() if line.startswith('service apple-ans ')).split()
        self.assertEqual([w for w in ans if w.startswith('%partition')], ['%partition=25F00017-230B-4A7B-8726-AF814DDFAA01'])

    def test_the_usb_disk_has_the_standard_layout(self):
        fsd = next(line for line in configure().splitlines() if line.startswith(FSD)).split()
        self.assertFalse(any(word.startswith('%link=') for word in fsd))
        self.assertIn('%files-root=/home', fsd)
        # Wi-Fi's saved networks are on dross-data, served by the system fsd alone, never the user's data disk.
        fsds = [line.split() for line in configure().splitlines() if line.startswith(FSD)]
        self.assertEqual(len(fsds), 2)
        user, system = fsds
        self.assertNotIn('%wifi-root=/wifi', user)
        self.assertIn('%wifi-root=/wifi', system)
        self.assertIn('%private-only=1', system)
        self.assertIn('@+sysdisk=block', system)

    def test_a_read_only_disk_is_written_by_nothing(self):
        text = configure(writable_root='/home', filesystem_uuid='5427c868-97ce-40d8-8ada-0cab94b35735', tailscale=True,
                         read_only=True)
        fsd = next(line for line in text.splitlines() if line.startswith(FSD)).split()
        self.assertNotIn('%writable=1', fsd)
        self.assertFalse([w for w in fsd if w.startswith('%link=')])
        # Tailscale may run: its state is on the system disk, not this one.
        for word in ['logd', 'mkdir /disk', '/disk/.tailscale']:
            self.assertNotIn(word, text)
        # SSH comes first, and the disk is waited for, not required.
        lines = text.splitlines()
        self.assertLess(next(i for i, l in enumerate(lines) if l.startswith('service /usr/sbin/dropbear ')), lines.index(desktop_graph.READY))

    def test_a_writable_disk_keeps_the_kernel_log(self):
        lines = configure(writable_root='/home', filesystem_uuid='5427c868-97ce-40d8-8ada-0cab94b35735').splitlines()
        logd = lines.index('service /usr/bin/logd %unix=1 /disk/log')
        self.assertLess(lines.index(desktop_graph.READY), logd)
        # Every hallow image has the writable disk (the one desktop graph), so every one keeps the log.
        self.assertIn('service /usr/bin/logd %unix=1 /disk/log', configure().splitlines())


if __name__ == '__main__':
    unittest.main()
