#!/usr/bin/env python3
"""xp.py's boot.ini edits, which must leave every byte of XP's file but Dross's one line as it was."""
import contextlib
import io
from pathlib import Path
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
import xp  # noqa: E402

# As XP Professional writes it on a one-partition disk.
XP = ('[boot loader]\r\ntimeout=30\r\ndefault=multi(0)disk(0)rdisk(0)partition(1)\\WINDOWS\r\n'
      '[operating systems]\r\nmulti(0)disk(0)rdisk(0)partition(1)\\WINDOWS="Microsoft Windows XP Professional" '
      '/noexecute=optin /fastdetect\r\n')


class BootIni(unittest.TestCase):
    def test_adds_one_line_after_the_last_entry(self):
        added = xp.add_entry(XP)
        self.assertEqual(added, XP + 'C:\\g2ldr.mbr="Dross"\r\n')
        self.assertEqual(xp.remove_entry(added), XP)

    def test_adding_twice_changes_nothing(self):
        self.assertEqual(xp.add_entry(xp.add_entry(XP)), xp.add_entry(XP))

    def test_keeps_the_default_and_timeout(self):
        added = xp.add_entry(XP)
        self.assertIn('default=multi(0)disk(0)rdisk(0)partition(1)\\WINDOWS\r\n', added)
        self.assertIn('timeout=30\r\n', added)

    def test_a_menu_that_never_shows_gets_ten_seconds(self):
        added = xp.add_entry(XP.replace('timeout=30', 'timeout=0'))
        self.assertIn('timeout=10\r\n', added)

    def test_entry_goes_in_operating_systems_not_after_a_later_section(self):
        text = XP + '[other]\r\nkey=value\r\n'
        added = xp.add_entry(text)
        self.assertEqual(added, XP + 'C:\\g2ldr.mbr="Dross"\r\n' + '[other]\r\nkey=value\r\n')

    def test_file_without_a_final_newline(self):
        added = xp.add_entry(XP.rstrip('\r\n'))
        self.assertTrue(added.endswith('/fastdetect\r\nC:\\g2ldr.mbr="Dross"'))

    def test_refuses_a_file_without_entries(self):
        with self.assertRaises(ValueError):
            xp.add_entry('[boot loader]\r\ntimeout=30\r\n')

    def test_end_halt_reaches_every_dross_entry(self):
        cfg = xp.grub_cfg(halt=True)
        entries = xp.grub_cfg().count('multiboot /dross/kernel restart=cycle\n')
        self.assertGreater(entries, 0)
        self.assertNotIn('multiboot /dross/kernel\n', cfg)
        self.assertEqual(cfg.count('multiboot /dross/kernel restart=cycle end=halt\n'), entries)

    def test_the_cables_adapter_from_ipconfig(self):
        ipconfig = ('Windows IP Configuration\r\n\r\nEthernet adapter Local Area Connection:\r\n\r\n'
                    '        Physical Address. . . . . . . . . : 08-00-46-47-38-DD\r\n\r\n'
                    'Ethernet adapter Local Area Connection 5:\r\n\r\n'
                    '        Physical Address. . . . . . . . . : F8-E4-3B-EA-49-BB\r\n'
                    '        Dhcp Enabled. . . . . . . . . . . : No\r\n'
                    '        IP Address. . . . . . . . . . . . : 192.168.77.2\r\n')
        self.assertEqual(xp.adapter_mac(ipconfig), 'f8:e4:3b:ea:49:bb')
        self.assertIsNone(xp.adapter_mac(ipconfig, '192.168.77.20'))

    def test_every_restart_on_the_machine_is_a_cycle(self):
        import disk
        kernels = [line for line in xp.grub_cfg().splitlines() if line.strip().startswith(('multiboot', 'if multiboot'))]
        # And 'Dross, once', and the two images from D:'s slots.
        self.assertEqual(len(kernels), disk.GRUB_CFG.count('multiboot /dross/kernel\n') + 3)
        self.assertTrue(all(' restart=cycle' in line for line in kernels), kernels)

    def test_acpi_tables_from_a_registry_export(self):
        export = ('Windows Registry Editor Version 5.00\r\n\r\n[HKEY_LOCAL_MACHINE\\HARDWARE\\ACPI]\r\n\r\n'
                  '[HKEY_LOCAL_MACHINE\\HARDWARE\\ACPI\\DSDT\\PTLTD_\\Ozzy\\06040000]\r\n'
                  '"00000000"=hex:44,53,44,54,10,\\\r\n  00,00,00\r\n\r\n'
                  '[HKEY_LOCAL_MACHINE\\HARDWARE\\ACPI\\FADT\\PTLTD_\\Ozzy\\06040000]\r\n'
                  '"00000000"=hex:46,41,43,50\r\n')
        self.assertEqual(list(xp.tables(export)), [('DSDT', b'DSDT\x10\x00\x00\x00'), ('FADT', b'FACP')])

    def test_grub_cfg_has_dross_and_a_way_back(self):
        cfg = xp.grub_cfg()
        self.assertIn('multiboot /dross/kernel', cfg)
        self.assertIn('module /dross/bundle', cfg)
        self.assertIn('ntldr /ntldr', cfg)


class Uninstall(unittest.TestCase):
    def test_keeps_the_data_disk_and_the_directory_around_it(self):
        commands = xp.removals(False)
        self.assertIn('del /q C:\\g2ldr', commands)
        self.assertIn('del /q C:\\g2ldr.mbr', commands)
        self.assertFalse(any('rmdir /s' in command for command in commands))
        sweep = [command for command in commands if command.startswith('(for ')]
        self.assertEqual(len(sweep), 1)
        self.assertIn('if /i not "%~nxF"=="data.img" del /q /a "%F"', sweep[0])
        self.assertTrue(sweep[0].endswith(')'))
        self.assertEqual(commands[-1], 'rmdir C:\\dross')

    def test_remove_data_takes_the_whole_directory(self):
        self.assertEqual(xp.removals(True)[-1], 'rmdir /s /q C:\\dross')

    def test_the_restart_driver_goes_before_its_file(self):
        for remove_data in (False, True):
            commands = xp.removals(remove_data)
            self.assertEqual(commands[:2], ['sc stop DrossRestart', 'sc delete DrossRestart'])


class FakeXp:
    """XP's telnet as install and put use it: each command recorded, the files on C: as {path: size}. A fetch makes
    its file as big as `whole` says it ends up (pieces included)."""

    def __init__(self, files=None):
        self.commands = []
        self.files = dict(files or {})
        self.whole = {}

    def check(self, command, seconds=60):
        self.commands.append(command)
        if 'fetch.vbs http' in command:
            remote = command.rsplit(' ', 1)[1]
            self.files[remote] = self.whole.get(remote, 0)
        if command.startswith('copy /y /b '):
            # The join of a file's pieces makes the whole file; with no destination it would be in another directory.
            sources, _, destination = command.removeprefix('copy /y /b ').partition(' ')
            if destination:
                self.files[destination] = self.whole.get(destination, 0)
        return ''

    def run(self, command, seconds=60):
        self.commands.append(command)
        for remote, length in self.files.items():
            if f'"{remote}"' in command:
                return f'{length}\r\n', 0
        return 'File Not Found\r\n', 1


class Install(unittest.TestCase):
    def setUp(self):
        self.scratch = tempfile.TemporaryDirectory()
        self.dir = Path(self.scratch.name)
        self.saved = xp.Served, xp.PIECE, xp.boot_ini, xp.write_boot_ini

        class Served:
            def __init__(self, files):
                Install.served = files

            def __enter__(self):
                return self

            def __exit__(self, *arguments):
                pass
        xp.Served = Served
        xp.boot_ini = lambda remote: xp.add_entry(XP)
        xp.write_boot_ini = lambda remote, text: None
        self.local = {}
        for name, length in [('kernel', 5), ('bundle', 9), ('g2ldr', 3), ('g2ldr.mbr', 2), ('data.img', 10)]:
            (self.dir / name).write_bytes(bytes(range(length)))
            self.local[name] = self.dir / name

    def tearDown(self):
        xp.Served, xp.PIECE, xp.boot_ini, xp.write_boot_ini = self.saved
        self.scratch.cleanup()

    def install(self, remote, **kwargs):
        # What the VAIO has once each fetch and append is done: the sizes put() checks.
        remote.whole.update({xp.FILES[name]: path.stat().st_size for name, path in self.local.items()})
        remote.whole[xp.FILES['grub.cfg']] = len(xp.grub_cfg())
        remote.files[xp.SAVED_BOOT_INI] = len(XP)
        with contextlib.redirect_stdout(io.StringIO()):
            xp.install(remote, self.local['kernel'], self.local['bundle'], self.local['g2ldr'], self.local['g2ldr.mbr'],
                       **kwargs)

    def test_first_install_puts_the_data_disk_in_pieces(self):
        xp.PIECE = 4
        remote = FakeXp()
        self.install(remote, data=self.local['data.img'])
        image = xp.FILES['data.img']
        parts = [f'{image}.{k}' for k in range(3)]
        fetches = [c for c in remote.commands if 'fetch.vbs http' in c and 'data.img' in c]
        self.assertEqual([c.rsplit(' ', 1)[1] for c in fetches], parts)
        # One join, to the file by its full name: XP's copy given no destination writes into the current directory.
        self.assertEqual([c for c in remote.commands if c.startswith('copy /y /b') and 'data.img' in c],
                         [f'copy /y /b {"+".join(parts)} {image}'])
        self.assertEqual([c for c in remote.commands if c.startswith('del ') and 'data.img' in c], ['del ' + ' '.join(parts)])
        served = sorted(piece[1:] for piece in Install.served.values() if piece[0] == self.local['data.img'])
        self.assertEqual(served, [(0, 4), (4, 4), (8, 2)])

    def test_a_later_install_keeps_the_users_data_disk(self):
        image = xp.FILES['data.img']
        remote = FakeXp({image: 10})
        self.install(remote, data=self.local['data.img'])
        self.assertFalse([c for c in remote.commands if 'fetch.vbs' in c and image in c])
        self.assertNotIn(self.local['data.img'], [piece[0] for piece in Install.served.values()])

    def test_replace_data_puts_it_over_the_users(self):
        image = xp.FILES['data.img']
        remote = FakeXp({image: 10})
        self.install(remote, data=self.local['data.img'], replace_data=True)
        self.assertTrue([c for c in remote.commands if 'fetch.vbs' in c and c.endswith(image)])

    def test_small_files_come_whole(self):
        remote = FakeXp()
        self.install(remote)
        self.assertFalse([c for c in remote.commands if c.startswith('copy /y /b')])
        self.assertEqual(sorted(Install.served), [f'{i}.0' for i in range(5)])


class Patched:
    """xp's module functions replaced for a test, put back after."""

    def __init__(self, **functions):
        self.functions = functions

    def __enter__(self):
        self.saved = {name: getattr(xp, name) for name in self.functions}
        for name, function in self.functions.items():
            setattr(xp, name, function)
        return self

    def __exit__(self, *arguments):
        for name, function in self.saved.items():
            setattr(xp, name, function)


class FakeEnv(FakeXp):
    """FakeXp with grubenv's bytes (get and put_bytes go to `env`), and what put() sent."""

    def __init__(self, env=None, files=None):
        super().__init__(files)
        self.env = env
        self.sent = {}
        if env is not None:
            self.files[xp.GRUBENV] = 1024

    def close(self):
        pass

    def patched(self, **more):
        def get(_, remote):
            if remote == xp.GRUBENV:
                return self.env
            return xp.add_entry(XP).encode() if remote == xp.BOOT_INI else b''

        def put_bytes(_, data, remote):
            if remote == xp.GRUBENV:
                self.env = data
            else:
                self.sent[remote] = data
            self.files[remote] = len(data)

        def put(_, files):
            for local, remote in files.items():
                self.sent[remote] = Path(local).read_bytes()
                self.files[remote] = len(self.sent[remote])
        return Patched(get=get, put_bytes=put_bytes, put=put, **more)


class Kits(unittest.TestCase):
    """`start` puts a kit beside the installed desktop in C:\\dross and names it in grubenv: the installed desktop and
    D:'s slots stay."""

    def start(self, remote, kernel, bundle, **kwargs):
        setup = {xp.XPLDR: 1, xp.XP_INI: 1}
        remote.files.update(setup)
        with remote.patched(boot_ini=lambda _: xp.grub_default(xp.add_entry(XP)), link_up=lambda: False), \
                contextlib.redirect_stdout(io.StringIO()):
            xp.start(remote, kernel, bundle, restart_driver=None, **kwargs)
        return xp.parse_grubenv(remote.env)

    def test_a_kit_never_lands_on_the_installed_desktop(self):
        with tempfile.TemporaryDirectory() as scratch:
            kernel, bundle = Path(scratch) / 'k', Path(scratch) / 'b'
            kernel.write_bytes(b'kernel')
            bundle.write_bytes(b'bundle')
            remote = FakeEnv(xp.grubenv(dross_default='dross', dross_once=0, dross_tried='abc-3'))
            env = self.start(remote, kernel, bundle, watchdog_minutes=0)
        self.assertEqual(remote.sent[xp.KIT['kernel']], b'kernel')
        self.assertEqual(remote.sent[xp.KIT['bundle']], b'bundle')
        self.assertFalse(set(remote.sent) & {xp.FILES['kernel'], xp.FILES['bundle'], xp.SLOTS_IMG, xp.D_DATA})
        self.assertEqual(env, {'dross_default': 'dross', 'dross_once': '1', 'dross_tried': 'abc-3', 'dross_next': 'xp',
                               'dross_kernel': 'kit.kernel', 'dross_bundle': 'kit.bundle', 'dross_args': 'end=cycle',
                               'dross_watchdog': ''})

    def test_no_kit_runs_the_installed_desktop(self):
        remote = FakeEnv()
        env = self.start(remote, None, None)
        self.assertEqual(set(remote.sent), {xp.FILES['grub.cfg']})
        self.assertEqual((env['dross_kernel'], env['dross_bundle'], env['dross_default'], env['dross_watchdog']),
                         ('kernel', 'bundle', 'xp', xp.watchdog_value(600)))

    def test_half_a_kit_is_refused(self):
        with self.assertRaises(ValueError):
            xp.start(FakeEnv(), Path('k'), None, restart_driver=None)


class Resident(unittest.TestCase):
    """`resident`: D:\\dross set up once, the user's data disk copied, never anything of theirs touched."""

    class Volume(FakeEnv):
        def __init__(self, listing, files=None, fs='NTFS'):
            super().__init__(xp.grubenv(dross_default='xp', dross_once=0), files)
            self.listing, self.fs = listing, fs

        def run(self, command, seconds=60):
            if command.startswith('fsutil fsinfo volumeinfo'):
                self.commands.append(command)
                return f'Volume Name : \r\nFile System Name : {self.fs}\r\n', 0
            if command.startswith('dir /a /b D:'):
                self.commands.append(command)
                return ''.join(f'{name}\r\n' for name in self.listing), 0
            return super().run(command, seconds)

        def check(self, command, seconds=60):
            output = super().check(command, seconds)
            if command.startswith('ren '):
                old, new = command.split()[1:]
                self.files[old.rsplit('\\', 1)[0] + '\\' + new] = self.files.pop(old)
            elif command.startswith('copy /y /b ') and '+' not in command:
                source, destination = command.split()[3:]
                self.files[destination] = self.files[source]
            return output

    def resident(self, remote, data=None):
        with tempfile.TemporaryDirectory() as scratch:
            boot_bin, g2ldr, g2ldr_mbr = (Path(scratch) / name for name in ('boot.bin', 'g2ldr', 'g2ldr.mbr'))
            for path in (boot_bin, g2ldr, g2ldr_mbr):
                path.write_bytes(path.name.encode())

            def slots_image(_, directory):
                (Path(directory) / 'boot.img').write_bytes(b'\0' * (3 << 20) + b'fat')
                return Path(directory) / 'boot.img'

            def put_sparse(_, local, remote_path):
                remote.files[remote_path] = Path(local).stat().st_size
            with remote.patched(slots_image=slots_image, put_sparse=put_sparse, boot_ini=lambda _: XP,
                                setup=lambda _, default=None: remote.commands.append(f'setup {default}'),
                                patched_ntldr=lambda data: (data, 2)), contextlib.redirect_stdout(io.StringIO()):
                xp.resident(remote, boot_bin, g2ldr, g2ldr_mbr, data)

    def test_refuses_a_d_drive_with_the_users_files(self):
        remote = self.Volume(['RECYCLER', 'System Volume Information', 'Photos'])
        with self.assertRaises(RuntimeError) as refused:
            self.resident(remote)
        self.assertIn('Photos', str(refused.exception))
        self.assertFalse([c for c in remote.commands if 'mkdir' in c or 'copy' in c])

    def test_refuses_a_d_drive_that_is_not_ntfs(self):
        with self.assertRaises(RuntimeError):
            self.resident(self.Volume(['RECYCLER'], fs='FAT32'))

    def test_first_time_copies_cs_data_disk_and_makes_the_slots(self):
        remote = self.Volume(['RECYCLER', 'System Volume Information'], {xp.FILES['data.img']: 64 << 20})
        self.resident(remote)
        self.assertEqual(remote.files[xp.D_DATA], 64 << 20)
        self.assertEqual(remote.files[xp.FILES['data.img']], 64 << 20)
        self.assertEqual(remote.files[xp.SLOTS_IMG], (3 << 20) + 3)
        self.assertIn(f'copy /y /b {xp.FILES["data.img"]} {xp.D_DATA}.new', remote.commands)
        self.assertEqual(remote.commands[-1], 'setup dross')
        self.assertEqual(set(remote.sent), {xp.FILES['g2ldr'], xp.FILES['g2ldr.mbr'], xp.FILES['grub.cfg'],
                                            xp.SAVED_BOOT_INI})

    def test_again_keeps_both_images_on_d(self):
        remote = self.Volume(['RECYCLER', 'System Volume Information', 'dross'],
                             {xp.FILES['data.img']: 64 << 20, xp.D_DATA: 80 << 20, xp.SLOTS_IMG: 256 << 20,
                              xp.SAVED_BOOT_INI: len(XP)})
        self.resident(remote)
        self.assertEqual((remote.files[xp.D_DATA], remote.files[xp.SLOTS_IMG]), (80 << 20, 256 << 20))
        self.assertFalse([c for c in remote.commands if 'D:\\dross\\' in c and ('copy' in c or 'ren ' in c)])

    def test_sparse_put_sends_only_what_is_not_zeros(self):
        data = b'\0' * (2 << 20) + b'x' * 10 + b'\0' * ((1 << 20) - 10) + b'\0' * (1 << 20)
        self.assertEqual(xp.runs(data), [(0, 2 << 20, True), (2 << 20, 1 << 20, False), (3 << 20, 1 << 20, True)])
        remote = FakeEnv()
        remote.whole['D:\\x.img'] = len(data)
        with tempfile.TemporaryDirectory() as scratch:
            (Path(scratch) / 'x.img').write_bytes(data)
            with remote.patched(), contextlib.redirect_stdout(io.StringIO()):
                xp.put_sparse(remote, Path(scratch) / 'x.img', 'D:\\x.img')
        self.assertEqual(set(remote.sent), {'D:\\x.img.1'})
        self.assertEqual(len(remote.sent['D:\\x.img.1']), 1 << 20)
        self.assertIn('fsutil file createnew D:\\x.img.0 2097152', remote.commands)
        self.assertIn('fsutil file createnew D:\\x.img.2 1048576', remote.commands)
        self.assertIn('copy /y /b D:\\x.img.0+D:\\x.img.1+D:\\x.img.2 D:\\x.img', remote.commands)


class Unattended(unittest.TestCase):
    """setup's and boot's pieces: XP's menus, NTLDR's copy, GRUB's environment block and the watchdog's value."""

    def test_xp_menu_is_the_default_entry_alone_at_once(self):
        self.assertEqual(xp.xp_ini(XP), '[boot loader]\r\ntimeout=0\r\ndefault=multi(0)disk(0)rdisk(0)partition(1)'
                         '\\WINDOWS\r\n[operating systems]\r\nmulti(0)disk(0)rdisk(0)partition(1)\\WINDOWS='
                         '"Microsoft Windows XP Professional" /noexecute=optin /fastdetect\r\n')

    def test_grub_becomes_the_default_and_the_rest_stays(self):
        changed = xp.grub_default(xp.add_entry(XP))
        self.assertIn('\r\ndefault=C:\\g2ldr.mbr\r\n', changed)
        self.assertIn('\r\ntimeout=3\r\n', changed)
        self.assertIn('\\WINDOWS="Microsoft Windows XP Professional" /noexecute=optin /fastdetect\r\n', changed)
        self.assertEqual(xp.grub_default(changed), changed)

    # As in XP SP2's NTLDR: the two file names side by side, and messages in capitals.
    LOADER = (b'osloader=\0\0\0\\boot.ini\0\0\0boot.ini\0\0\0\0/fastdetect\0'
              b'NTLDR: BOOT.INI file not found.\r\n\0Invalid BOOT.INI file\r\n\0')

    def test_ntldr_opens_another_menu_name_of_the_same_length(self):
        patched, count = xp.patched_ntldr(self.LOADER)
        self.assertEqual(count, 2)
        self.assertEqual(patched, self.LOADER.replace(b'\\boot.ini\0', b'\\boot.xpi\0').replace(b'\0boot.ini\0', b'\0boot.xpi\0'))
        self.assertIn(b'NTLDR: BOOT.INI file not found.', patched)

    def test_an_unknown_loader_is_not_patched(self):
        for loader in (b'no menu name here', self.LOADER + b'b\0o\0o\0t\0.\0i\0n\0i\0',
                       self.LOADER + b'\0boot.ini\0', b'\0\\boot.ini\0'):
            with self.assertRaises(RuntimeError):
                xp.patched_ntldr(loader)

    def test_environment_block_is_grubs_size(self):
        block = xp.grubenv(dross_default='xp', dross_once=1, dross_args='end-hold=2')
        self.assertEqual(len(block), 1024)
        self.assertTrue(block.startswith(b'# GRUB Environment Block\ndross_default=xp\ndross_once=1\n'))
        with self.assertRaises(ValueError):
            xp.grubenv(dross_args='two\nlines')

    def test_watchdog_units_as_linux_sets_them(self):
        self.assertEqual(xp.watchdog_value(30), '0200005e')    # 30 seconds
        self.assertEqual(xp.watchdog_value(600), '0200008a')   # 10 minutes
        self.assertEqual(xp.watchdog_value(7200), '020000d8')  # 24 five-minute units
        for seconds in (0, 18000):
            with self.assertRaises(ValueError):
                xp.watchdog_value(seconds)

    def test_restart_driver_is_a_service_started_on_demand(self):
        # XP's sc.exe ends with status 0 whatever happens; only its output says it failed.
        class Telnet:
            def __init__(self, installed):
                self.commands, self.installed, self.running = [], installed, False

            def run(self, command, seconds=60):
                self.commands.append(command)
                if not self.installed and not command.startswith('sc create'):
                    return '[SC] OpenService FAILED 1060:\r\n\r\nThe specified service does not exist.\r\n', 0
                if command.startswith('sc create'):
                    self.installed = True
                    return '[SC] CreateService SUCCESS\r\n', 0
                if command.startswith('sc stop'):
                    return '[SC] ControlService FAILED 1062:\r\n\r\nThe service has not been started.\r\n', 0
                if command.startswith('sc start'):
                    self.running = True
                return f'SERVICE_NAME: DrossRestart\r\n        STATE              : {4 if self.running else 1}  ' \
                       f'{"RUNNING" if self.running else "STOPPED"}\r\n', 0
        saved = xp.put
        xp.put = lambda telnet, files: telnet.commands.append(('put', *files.values()))
        try:
            fresh = Telnet(installed=False)
            xp.load_restart_driver(fresh, Path('drossrst.sys'))
            self.assertEqual(fresh.commands, [
                'sc stop DrossRestart', ('put', 'C:\\dross\\drossrst.sys'), 'sc query DrossRestart',
                'sc create DrossRestart type= kernel start= demand error= ignore binPath= C:\\dross\\drossrst.sys '
                'DisplayName= "Dross: restart by switching off and on"',
                'sc start DrossRestart', 'sc query DrossRestart'])
            again = Telnet(installed=True)
            xp.load_restart_driver(again, Path('drossrst.sys'))
            self.assertFalse(any(isinstance(c, str) and c.startswith('sc create') for c in again.commands))
            self.assertIn('sc config DrossRestart type= kernel start= demand error= ignore binPath= '
                          'C:\\dross\\drossrst.sys DisplayName= "Dross: restart by switching off and on"',
                          again.commands)
        finally:
            xp.put = saved

    def test_sc_failure_is_read_from_its_output(self):
        class Telnet:
            def run(self, command, seconds=60):
                return '[SC] StartService FAILED 2:\r\n\r\nThe system cannot find the file specified.\r\n', 0
        with self.assertRaises(RuntimeError):
            xp.sc(Telnet(), 'start DrossRestart')
        self.assertIn('FAILED 2', xp.sc(Telnet(), 'start DrossRestart', allowed=(2,)))

    def test_a_kit_goes_beside_the_installed_system(self):
        # A kit's run puts its files at their own names and has GRUB start those; the installed kernel and bundle stay
        # as `install` left them, for the next `cargo xtask run vaio` (which passes None) to start.
        class Telnet:
            def check(self, command, seconds=60):
                self.restart = command

            def close(self):
                pass
        put, sent = [], {}
        saved = xp.put, xp.put_bytes, xp.boot_ini, xp.size, xp.link_up
        xp.put = lambda telnet, files: put.append(dict(files))
        xp.put_bytes = lambda telnet, data, remote: sent.__setitem__(remote, data)
        xp.boot_ini = lambda telnet: f'[boot loader]\r\ndefault={xp.ENTRY.split("=", 1)[0]}\r\n'
        xp.size = lambda telnet, remote: None if remote == xp.GRUBENV else 1
        xp.link_up = lambda: False
        try:
            xp.start(Telnet(), Path('kit-kernel'), Path('kit-bundle'), watchdog_minutes=0, restart_driver=None)
            self.assertEqual(put[0][Path('kit-kernel')], 'C:\\dross\\kit.kernel')
            self.assertEqual(put[0][Path('kit-bundle')], 'C:\\dross\\kit.bundle')
            self.assertNotIn(xp.FILES['kernel'], put[0].values())
            self.assertNotIn(xp.FILES['bundle'], put[0].values())
            env = sent[xp.GRUBENV].decode()
            self.assertIn('\ndross_once=1\n', env)
            self.assertIn('\ndross_kernel=kit.kernel\ndross_bundle=kit.bundle\n', env)

            xp.start(Telnet(), None, None, watchdog_minutes=0, restart_driver=None)
            self.assertEqual(list(put[1].values()), [xp.FILES['grub.cfg']])
            self.assertIn('\ndross_kernel=kernel\ndross_bundle=bundle\n', sent[xp.GRUBENV].decode())
        finally:
            xp.put, xp.put_bytes, xp.boot_ini, xp.size, xp.link_up = saved

    def test_boot_wants_the_driver_built(self):
        with self.assertRaises(RuntimeError):
            xp.boot(None, Path('k'), Path('b'), restart_driver=Path('/nonexistent/drossrst.sys'))

    def test_probe_values_and_what_they_say(self):
        cmos = bytes(range(128))
        boot = b'BOOT' + (40).to_bytes(4, 'little') + b'\x01\x00PTLTD $SBFTBL$' + bytes(12) + b'\x36\x00\x00\x00'
        export = ('Windows Registry Editor Version 5.00\r\n\r\n'
                  '[HKEY_LOCAL_MACHINE\\SYSTEM\\CurrentControlSet\\Services\\DrossProbe]\r\n'
                  '"Type"=dword:00000001\r\n'
                  f'"Cmos"=hex:{",".join(f"{b:02x}" for b in cmos[:40])},\\\r\n'
                  f'  {",".join(f"{b:02x}" for b in cmos[40:])}\r\n'
                  f'"Tables"=hex:{",".join(f"{b:02x}" for b in boot)}\r\n')
        values = xp.probe_values(export)
        self.assertEqual(values, {'Cmos': cmos, 'Tables': boot})
        self.assertIn('ACPI table BOOT: 40 bytes', xp.describe_probe(values))
        # CMOS byte 0x36 reads 0x36: BOOTING and DIAG, PNPOS clear.
        self.assertIn('the boot flag is CMOS byte 0x36, which reads 0x36 (BOOTING DIAG)', xp.describe_probe(values))

    def test_menu_takes_one_run_then_xp(self):
        menu = xp.grub_cfg()
        self.assertIn("menuentry 'Dross, once' --id once {\n    multiboot /dross/${dross_kernel} end=reset restart=cycle "
                      "font=large ${dross_args}\n    module /dross/${dross_bundle}\n", menu)
        # The installed files unless the environment block names a kit's, which it can only once they're set.
        defaults = menu.index('set dross_kernel=kernel\nset dross_bundle=bundle\n')
        self.assertLess(defaults, menu.index('load_env -f /dross/grubenv dross_once dross_args dross_watchdog '
                                             'dross_default dross_next dross_kernel dross_bundle '))
        self.assertIn('save_env -f /dross/grubenv dross_once', menu)
        self.assertIn('ntldr /dross/xpldr', menu)

    def test_trial_from_d_is_tried_once_then_the_previous_image(self):
        menu = xp.grub_cfg()
        self.assertIn('search --no-floppy --file --set=dross_slots /dross/boot.img', menu)
        tried = menu.index('set dross_tried="${dross_trial}"')
        # Tried and armed only once GRUB has the trial's kernel and bundle: one it can't load is neither.
        self.assertLess(menu.index('if module (dross_image)/bundle; then'), tried)
        self.assertLess(menu.index('if multiboot (dross_image)/kernel restart=cycle dross-boot-slot=${dross_slot}; then'),
                        menu.index('if module (dross_image)/bundle; then'))
        previous = menu[menu.index("--id dross-previous {"):]
        self.assertLess(previous.index('setpci -d 10b9:7101 cc.l=0:020000ff'), previous.index('multiboot'))
        self.assertLess(tried, menu.index('save_env -f /dross/grubenv dross_tried'))
        self.assertLess(menu.index('save_env -f /dross/grubenv dross_tried'),
                        menu.index('setpci -d 10b9:7101 cc.l=02000085:020000ff'))
        self.assertEqual(xp.watchdog_value(xp.TRIAL_WATCHDOG_SECONDS), '02000085')
        self.assertIn('if [ "${dross_tried}" = "${dross_trial}" ]; then', menu)
        self.assertIn('multiboot (dross_image)/kernel restart=cycle dross-boot-slot=${dross_slot}', menu)
        self.assertIn('set fallback=dross-previous', menu)
        # Dross's request for XP once: a number GRUB hasn't acted on, saved before the start it gives.
        self.assertIn('load_env -f (dross_slots)/dross/other-once dross_other', menu)
        self.assertLess(menu.index('save_env -f /dross/grubenv dross_xp_seen'), menu.index('set dross_slot=boot'))
        self.assertIn(' dross_xp_seen\n', menu[menu.index('load_env -f /dross/grubenv'):])
        # A kit's run is followed by XP even where Dross from D: is the default.
        self.assertLess(menu.index('if [ "${dross_next}" = "xp" ]'), menu.index('elif [ "${dross_default}" = "dross" ]'))


class LargeFetch(unittest.TestCase):
    def transfer(self, blocks, size, fail=None):
        from unittest import mock
        from urllib.request import Request, urlopen
        from urllib.error import HTTPError
        remote = mock.Mock()
        remote.socket.getpeername.return_value = ('127.0.0.1', 23)

        def run(line, *_):
            if not line.startswith('cscript'):
                return
            url = line.split()[-2]
            for n, data, expected in blocks:
                try:
                    with urlopen(Request(url+str(n), data=data), timeout=5) as result:
                        status = result.status
                except HTTPError as e:
                    status = e.code
                self.assertEqual(status, expected)

        remote.check.side_effect = run
        with tempfile.TemporaryDirectory() as tmp, mock.patch.object(xp, 'put'), \
                mock.patch.object(xp, 'FETCH_CHUNK', 4), mock.patch.object(xp, 'SELF', '127.0.0.1'):
            dest = Path(tmp)/'image'
            if fail:
                with self.assertRaisesRegex(RuntimeError, fail):
                    xp.fetch_large(remote, xp.D_DATA, dest, size)
                self.assertFalse(dest.exists())
                self.assertEqual(list(Path(tmp).iterdir()), [])
            else:
                xp.fetch_large(remote, xp.D_DATA, dest, size)
                self.assertEqual(dest.read_bytes(), b'abcdef')
                self.assertEqual(dest.stat().st_mode & 0o777, 0o600)
                with self.assertRaises(FileExistsError):
                    xp.fetch_large(remote, xp.D_DATA, dest, size)

    def test_atomic_private_backup_in_order_with_short_final_chunk(self):
        self.transfer([(1, b'ef', 400), (0, b'abcd', 200), (0, b'abcd', 400),
                       (1, b'efg', 400), (1, b'ef', 200)], 6)

    def test_incomplete_transfer_leaves_no_backup_or_partial(self):
        self.transfer([(0, b'abcd', 200)], 6, 'short image')


if __name__ == '__main__':
    unittest.main()
