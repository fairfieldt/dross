import json
from pathlib import Path
import tempfile
import types
import unittest
from unittest.mock import Mock, patch

import platform_session as session
import hallow_gate


class FailedInstall(unittest.TestCase):
    def exercise(self, recovery_failure):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            tools = root / 'tools'
            tools.mkdir()
            (tools / 'host-tools.json').write_text(json.dumps({'dtb_sha256': 'test'}))
            args = types.SimpleNamespace(out=root / 'evidence', build='host:build', source='a' * 40)
            lease = Mock(id=123)
            lease.wait.return_value = True
            timeline = []
            def restore(*args):
                timeline.append('restore')
                if recovery_failure:
                    raise RuntimeError('unreachable installed image')
                return {'safe_to_release': True, 'restored_installed_host': 'test', 'restored_source': 'b' * 40}
            lease.end.side_effect = lambda *args: timeline.append('release')
            with patch.object(session, 'TOOLS', tools), \
                 patch.object(session, 'build_files', return_value=root), \
                 patch.object(session.subprocess, 'run'), \
                 patch.object(session, 'Lease', return_value=lease), \
                 patch.object(session, 'ram_boot', side_effect=RuntimeError('allocation failed')), \
                 patch.object(session, 'restore_installed', side_effect=restore), \
                 patch.dict('sys.modules', {'ship_boot': types.SimpleNamespace(ship_boot=Mock())}):
                with self.assertRaisesRegex(RuntimeError, 'allocation failed'):
                    session.install(args)
            state = json.loads((args.out / 'result.json').read_text())
            return state, timeline

    def test_pre_handoff_failure_restores_before_release(self):
        state, timeline = self.exercise(False)
        self.assertEqual(timeline, ['restore', 'release'])
        self.assertEqual(state['status'], 'fail')
        self.assertTrue(state['safe_to_release'])

    def test_unknown_machine_state_retains_lease(self):
        state, timeline = self.exercise(True)
        self.assertEqual(timeline, ['restore'])
        self.assertTrue(state['lease_held'])
        self.assertFalse(state['safe_to_release'])
        self.assertIn('unreachable', state['recovery_error'])


class RamProxyRecovery(unittest.TestCase):
    def test_recovers_ram_proxy_without_trying_ssh(self):
        descriptors = {hallow_gate.PRIMARY: 'm1n1 uartproxy cf37927-dirty',
                       hallow_gate.SECONDARY: 'm1n1 uartproxy cf37927-dirty'}
        with patch.object(hallow_gate, 'proxy_up', return_value=False), \
             patch.object(hallow_gate, 'ports', return_value=descriptors), \
             patch.object(hallow_gate, 'restart_ram_proxy') as restart, \
             patch.object(hallow_gate, 'claim_when_up', return_value=True), \
             patch.object(hallow_gate, 'restart_dross') as ssh:
            self.assertEqual(hallow_gate.ensure_proxy(Path('/test')), 'restarted RAM proxy')
            restart.assert_called_once()
            ssh.assert_not_called()

    def test_wrong_chip_is_never_restarted(self):
        interface, proxy = Mock(), Mock()
        proxy.get_chipid.return_value = 0x8103
        module = types.SimpleNamespace(UartInterface=Mock(return_value=interface),
                                       M1N1Proxy=Mock(return_value=proxy))
        with patch.dict('sys.modules', {'m1n1.proxy': module}):
            with self.assertRaisesRegex(RuntimeError, 'not T8112'):
                hallow_gate.restart_ram_proxy(Path('/test'), '/test/port')
        proxy.reboot.assert_not_called()
        interface.dev.close.assert_called_once()


class StopVerdict(unittest.TestCase):
    def test_failed_recovery_exposes_active_custody(self):
        with tempfile.TemporaryDirectory() as temp:
            out = Path(temp)
            (out / 'prepared.json').write_text(json.dumps({'build': temp, 'source': 'a' * 40, 'seconds': 0}))
            lease = Mock(id=123)
            lease.wait.return_value = True
            with patch.object(session, 'Lease', return_value=lease), \
                 patch.object(session, 'ram_boot', side_effect=RuntimeError('failed load')), \
                 patch.object(hallow_gate, 'proxy_up', return_value=True), \
                 patch.object(session, 'restore_installed', side_effect=RuntimeError('failed restore')):
                session.supervise(out)
            state = json.loads((out / 'result.json').read_text())
            self.assertEqual(state['phase'], 'finished')
            self.assertFalse(state['safe_to_release'])
            self.assertTrue(state['lease_held'])
            lease.end.assert_not_called()

    def test_missing_disk_drain_fails_but_restored_desktop_releases_lease(self):
        with tempfile.TemporaryDirectory() as temp:
            out = Path(temp)
            (out / 'prepared.json').write_text(json.dumps({'build': temp, 'source': 'a' * 40, 'seconds': 0}))
            lease = Mock(id=123)
            lease.wait.return_value = True
            with patch.object(session, 'Lease', return_value=lease), \
                 patch.object(session, 'ram_boot'), \
                 patch.object(session, 'reach', return_value=('native', 20)), \
                 patch.object(session, 'Follow'), \
                 patch.object(session, 'wait_ready'), \
                 patch.object(session, 'end_session', return_value={'end_problems': ['missing: disk drain']}), \
                 patch.object(session, 'restore_installed', return_value={'safe_to_release': True}):
                session.supervise(out)
            state = json.loads((out / 'result.json').read_text())
            self.assertEqual(state['status'], 'fail')
            self.assertEqual(state['error'], 'missing: disk drain')
            self.assertTrue(state['safe_to_release'])
            lease.end.assert_called_once()


if __name__ == '__main__':
    unittest.main()
