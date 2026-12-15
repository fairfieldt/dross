"""Host-only authority checks for the generated VAIO desktop and its isolated rollback variant."""
import sys
from pathlib import Path
import unittest

HERE = Path(__file__).resolve().parent
DROSS = HERE.parents[2]
sys.path[:0] = [str(HERE), str(DROSS / 'desktop/tools')]
import desktop_graph
import init_conf_check


def graph(name, guarded=False, qualify=False, writer=False, authorized=False):
    features = set()
    if guarded:
        features.add('cms-rollback-guard')
    if qualify:
        features.add('cms-rollback-qualify')
    if writer:
        features.add('cms-first-write-withheld')
    if authorized:
        features.add('cms-first-write-authorized')
    return desktop_graph.init_conf(name, source_sha='a' * 40, catalog='vaio', packs=True, toolkit=True,
                                   tailscale=False, features=features)


class Guardian(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.conf = graph('vaio', True)

    def test_ordinary_graph_has_neither_guard_nor_saver(self):
        for name in ('vaio', 'vaio-vm'):
            text = graph(name)
            self.assertNotIn('transmeta-', text)
            self.assertNotIn('pre-pci-check', text)
            self.assertEqual(init_conf_check.check(text, move_only={}), [])
        with self.assertRaises(ValueError):
            graph('vaio-vm', True)

    def test_ordinary_trial_owners_follow_a_successful_save(self):
        self.assertEqual(init_conf_check.check(self.conf, move_only={}), [])
        points = ['pre-pci-check transmeta-romctl ', 'service ali-watchdog ', 'service fsd ', 'wait fsready ',
                  'native-check transmeta-guard-save ', 'require cms-saved 10000 7361766564', 'native oscar-session ',
                  'service boot-update ', 'check /bin/busybox 0 sh /etc/booted-ok.sh', 'send trialbooted ok']
        positions = [self.conf.index(p) for p in points]
        self.assertEqual(positions, sorted(positions))
        for point in points:
            wrong = '\n'.join(line for line in self.conf.splitlines() if not line.startswith(point))
            self.assertTrue(init_conf_check.check(wrong, move_only={}), point)

    def test_qualification_saves_then_withholds_confirmation(self):
        conf = graph('vaio', qualify=True)
        lines = [(n, line.split()) for n, line in enumerate(conf.splitlines(), 1) if line.split()]
        self.assertEqual(init_conf_check.guardian_routes(lines, 'init.conf', required=True, mode='qualify'), [])
        self.assertTrue(init_conf_check.guardian_routes(lines, 'init.conf', required=True, mode='resident'))
        self.assertEqual(init_conf_check.check(conf, move_only={}), [])
        points = ['pre-pci-check transmeta-romctl ', 'native-check transmeta-guard-save ',
                  'require cms-saved 10000 7361766564', 'native oscar-session ', 'sleep 120000',
                  'reboot powersystem']
        positions = [conf.index(point) for point in points]
        self.assertEqual(positions, sorted(positions))
        for forbidden in ['service boot-update ', 'send trialbooted ok', 'require sessiondone ']:
            self.assertNotIn(forbidden, conf)
        for old, new in [('sleep 120000', 'sleep 0120000'),
                         ('sleep 120000', 'sleep 120000\nreboot powersystem'),
                         ('sleep 120000', 'service boot-update @+bootslots=block\nsleep 120000')]:
            wrong = conf.replace(old, new)
            lines = [(n, line.split()) for n, line in enumerate(wrong.splitlines(), 1) if line.split()]
            self.assertTrue(init_conf_check.guardian_routes(lines, 'init.conf', required=True, mode='qualify'))

    def test_writer_withheld_is_one_exact_unconfirmed_route(self):
        conf = graph('vaio', writer=True)
        lines = [(n, line.split()) for n, line in enumerate(conf.splitlines(), 1) if line.split()]
        self.assertEqual(init_conf_check.guardian_routes(
            lines, 'init.conf', required=True, mode='writer-withheld'), [])
        self.assertEqual(init_conf_check.check(conf, move_only={}), [])
        self.assertIn('%operation=first-write %writer-mode=writer-withheld', conf)
        for forbidden in ['writer-authorized', 'write-authorization', 'service boot-update ',
                          'send trialbooted ok', 'require sessiondone ']:
            self.assertNotIn(forbidden, conf)
        for old, new in [
            ('%writer-mode=writer-withheld', '%writer-mode=writer-authorized'),
            ('%writer-mode=writer-withheld', '%writer-mode=writer-withheld %write-authorization=anything'),
            ('%operation=first-write', '%operation=rollback-guard'),
            ('require cms-saved 10000 7361766564', 'wait cms-saved'),
            ('sleep 120000', 'sleep 120000\nservice boot-update @+bootslots=block'),
        ]:
            wrong = conf.replace(old, new)
            lines = [(n, line.split()) for n, line in enumerate(wrong.splitlines(), 1) if line.split()]
            self.assertTrue(init_conf_check.guardian_routes(
                lines, 'init.conf', required=True, mode='writer-withheld'), (old, new))

    def test_writer_authorized_is_one_exact_unconfirmed_route(self):
        conf = graph('vaio', authorized=True)
        lines = [(n, line.split()) for n, line in enumerate(conf.splitlines(), 1) if line.split()]
        self.assertEqual(init_conf_check.guardian_routes(
            lines, 'init.conf', required=True, mode='writer-authorized'), [])
        self.assertEqual(init_conf_check.check(conf, move_only={}), [])
        self.assertIn('%operation=first-write %writer-mode=writer-authorized', conf)
        for forbidden in ['writer-withheld', 'write-authorization', 'service boot-update ',
                          'send trialbooted ok', 'require sessiondone ']:
            self.assertNotIn(forbidden, conf)
        for old, new in [
            ('%writer-mode=writer-authorized', '%writer-mode=writer-withheld'),
            ('%writer-mode=writer-authorized', '%writer-mode=writer-authorized %write-authorization=anything'),
            ('%operation=first-write', '%operation=rollback-guard'),
            ('require cms-saved 10000 7361766564', 'wait cms-saved'),
            ('sleep 120000', 'sleep 120000\nservice boot-update @+bootslots=block'),
        ]:
            wrong = conf.replace(old, new)
            lines = [(n, line.split()) for n, line in enumerate(wrong.splitlines(), 1) if line.split()]
            self.assertTrue(init_conf_check.guardian_routes(
                lines, 'init.conf', required=True, mode='writer-authorized'), (old, new))

    def test_rejects_borrowed_grants_aliases_and_duplicate_owners(self):
        for line in ['ioport overlap 0xcf7 2', 'physical alias 0xfff7f000 8192', 'channel cms-evidence',
                     'service other @+cms-saved=x', 'service other @!resource/ioport=raw',
                     'native other @+resource/physical=raw', 'send trialok ok', 'send trialbooted ok',
                     'native-check boot-update 0', 'service ali-watchdog @trialok=trial',
                     'send cms-saved saved', 'include /disk/other.conf',
                     'pre-pci-check transmeta-romctl cms-evidence %operation=rollback-guard']:
            self.assertTrue(init_conf_check.check(self.conf + line, move_only={}), line)

    def test_no_saver_privileges_or_confirmation_shortcuts(self):
        for old, new in [('%operation=rollback-guard', '%operation=probe'),
                         ('%operation=rollback-guard', '%operation=rollback-guard @x=files'),
                         ('@cms-saved=done %pci=none', '@cms-saved=done %pci=firmware'),
                         ('@cms-saved=done', '@cms-saved=done @+bootslots=block'),
                         ('@trialbooted=booted', ''), ('require cms-saved', 'wait cms-saved'),
                         ('7361766564', '6f6b'), ('7361766564', '736176656400'),
                         ('@trialok=trial', '@+trialok=trial')]:
            self.assertTrue(init_conf_check.check(self.conf.replace(old, new), move_only={}), (old, new))

    def test_boot_slot_storage_and_return_routes_are_exact(self):
        for old, new in [
            ('channel trialrestart\n', ''),
            ('%file2=/dross/boot.img', '%file2=/dross/not-boot.img'),
            ('%partition2=5', '%partition2=4'),
            ('%writable2=1', '%writable2=0'),
            ('%file4=/dross/boot.img', '%file4=/dross/not-boot.img'),
            ('%window4=65536', '%window4=32768'),
            ('@+bootimage2=boot-image', '@bootimage2=other'),
            ('@trialrestart=restart', '@trialrestart=other'),
            ('reboot powersystem', 'poweroff powersystem'),
        ]:
            self.assertTrue(init_conf_check.check(self.conf.replace(old, new), move_only={}), (old, new))

    def test_conflicting_protected_options_and_aliases_are_rejected(self):
        for guarded in (self.conf, graph('vaio', qualify=True)):
            for anchor, extra in [
                ('%file=/dross/data.img', '%file=/wrong.img '),
                ('%file2=/dross/boot.img', '%file2=/wrong.img '),
                ('%writable=1', '%writable=0 '),
                ('%slot=$dross-boot-slot', '%slot=boot '),
                ('%files-channel-root=/', '%files-channel-root=/wrong '),
                ('@bootslots=disk2', '@other=bootslots '),
                ('@bootslots=disk2', '@+seat=disk2 '),
                ('@disk=block', '@+seat=block '),
                ('@bootfiles=files', '@+seat=files '),
                ('@bootimage2=serve2', '@+seat=serve2 '),
            ]:
                self.assertTrue(init_conf_check.check(guarded.replace(anchor, extra + anchor), move_only={}),
                                (extra, anchor))

    def test_bootstrap_is_explicit_and_first(self):
        source = (DROSS / 'user/init/src/main.rs').read_text()
        at = source.index('guardian::pre_pci(')
        for later in ['bootstrap::spawn(image, "unixd"', 'bootstrap::spawn(pcid, "pcid"', 'ok &= start_broker(']:
            self.assertLess(at, source.index(later))
        producer = (DROSS / 'user/init/src/guardian.rs').read_text()
        self.assertIn('0xcf8, 8', producer)
        self.assertIn('0xfff8_0000, 0x80000', producer)
        seed = producer.split('let seed = Builder::default()')[1].split(';')[0]
        self.assertEqual(seed.count('.handle('), 3)
        for handle in ['pci-config', 'system-rom', 'evidence']:
            self.assertIn(f'.handle("{handle}"', seed)
        self.assertIn('(guardian_report::Mode::Qualify, Some("trial"))', producer)
        qualify = (DROSS / 'user/pcid/src/bin/transmeta-romctl.rs').read_text()
        self.assertIn('vaio-cms-flash-qualify', qualify)
        self.assertIn('rollback_guard_refused_nonstock_qualification', qualify)
        saver = (DROSS / 'user/pcid/src/bin/transmeta-guard-save.rs').read_text()
        for authority in ('ali_watchdog', 'transmeta_flash', 'mem_physical', 'pci-config', 'bootslots'):
            self.assertNotIn(authority, saver)
        phases = ['CREATE | WRITE | EXCLUSIVE', 'out.write_all(', 'out.sync(', 'files.sync(',
                  'files.open(&name, READ', 'file.read_to_end(', 'sys::channel_write(done, b"saved"']
        positions = [saver.index(x) for x in phases]
        self.assertEqual(positions, sorted(positions))


if __name__ == '__main__':
    unittest.main()
