#!/usr/bin/env python3
"""desktop.py with a writable disk: shipped programs live there, served as `programs` and made before the launcher looks."""
import importlib.util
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
    return desktop.configuration(BASE, 'terminal', **options)


class Programs(unittest.TestCase):
    def test_a_writable_disk_serves_shipped_programs(self):
        lines = configure(writable_root='/home').splitlines()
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
        text = configure(writable_root='/home', **options)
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

    def test_only_the_internal_system_filesystem_is_used(self):
        words = self.fsd()
        self.assertIn('@sysdisk=block', words)
        self.assertIn('%uuid=70bccb5d-3c54-44cf-b96e-ce82d70d6244', words)
        self.assertNotIn('%label=DROSSDATA', words)

    def test_usb_selectors_cannot_reformat_the_internal_disk(self):
        with self.assertRaises(ValueError):
            self.fsd(filesystem_uuid='5427c868-97ce-40d8-8ada-0cab94b35735')
        with self.assertRaises(ValueError):
            self.fsd(format_replace='5427c868-97ce-40d8-8ada-0cab94b35735')

class TailscaleState(unittest.TestCase):
    def test_with_a_system_disk_the_state_is_there_and_needs_no_data_disk(self):
        self.assertEqual(desktop.desktop_graph.tailscale_state('hallow', {'boot-update'}), '/system/tailscale')
        lines = configure(boot_update=True, tailscale=True, read_only=True).splitlines()
        start = lines.index('start /bin/busybox sh /etc/tailscale.sh')
        self.assertLess(lines.index(desktop_graph.READY), start)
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
        self.assertEqual(len(fsds), 1)
        system = fsds[0]
        for word in ('@sysdisk=block', '@sysfiles=files', '%writable=1', '%format=1',
                     '%uuid=70bccb5d-3c54-44cf-b96e-ce82d70d6244', '%files-root=/home', '%files-channel-root=/'):
            self.assertIn(word, system)
        index = lambda prefix: next(i for i, l in enumerate(lines) if l.startswith(prefix))
        self.assertLess(index('service apple-ans '), index('service fsd '))
        self.assertNotIn('mount sysroot /system', lines)
        self.assertIn('service boot-update @+bootslots=block @+sysfiles=files %command=apply %slot=$dross-boot-slot', text)
        self.assertGreater(index('service boot-update '), index('service oscar-launcher '))
        # Updates don't go through the user's files or the broker.
        self.assertNotIn('bootview', text)
        sys.path.insert(0, str(HERE.parents[1] / 'user/init/tools'))
        import init_conf_check
        self.assertEqual(init_conf_check.check(text), [])

    def test_read_only_means_the_single_internal_filesystem_is_read_only(self):
        fsds = [line for line in configure(read_only=True).splitlines() if line.startswith(FSD)]
        self.assertEqual(len(fsds), 1)
        self.assertNotIn('%writable=1', fsds[0])

    def test_the_internal_disk_always_serves_the_system_partition(self):
        # Wi-Fi's saved networks need it, so every image has it; boot-update adds the boot partition.
        ans = next(line for line in configure().splitlines() if line.startswith('service apple-ans ')).split()
        self.assertEqual([w for w in ans if w.startswith('%partition')], ['%partition=25F00017-230B-4A7B-8726-AF814DDFAA01'])

    def test_private_stores_are_outside_the_files_root(self):
        fsds = [line.split() for line in configure().splitlines() if line.startswith(FSD)]
        self.assertEqual(len(fsds), 1)
        for word in ('%files-root=/home', '%wifi-root=/wifi', '%bluetooth-root=/bluetooth', '%settings-root=/settings'):
            self.assertIn(word, fsds[0])
        self.assertNotIn('%private-only=1', fsds[0])

    def test_a_read_only_disk_is_written_by_nothing(self):
        text = configure(writable_root='/home', tailscale=True,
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
        lines = configure(writable_root='/home').splitlines()
        logd = lines.index('service /usr/bin/logd %unix=1 /disk/log')
        self.assertLess(lines.index(desktop_graph.READY), logd)
        # Every hallow image has the writable disk (the one desktop graph), so every one keeps the log.
        self.assertIn('service /usr/bin/logd %unix=1 /disk/log', configure().splitlines())


if __name__ == '__main__':
    unittest.main()
