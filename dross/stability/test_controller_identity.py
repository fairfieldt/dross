import json
import importlib.util
import os
from pathlib import Path
import socket
import subprocess
import sys
import tempfile
import types
import unittest
from unittest.mock import patch

import controller_identity
import run_prepared


MACHINE = {'controller': True, 'ssh': 'controller.example'}
ADDRESS = '100.64.0.1'
REGISTERED = [(socket.AF_INET, socket.SOCK_STREAM, 6, '', (ADDRESS, 0))]


class ControllerIdentityTests(unittest.TestCase):
    def test_vm_network_probe_forces_cli_before_binding_or_boot(self):
        guest = types.ModuleType('guest')
        guest.Guest, guest.ROOT, guest.UNIX, guest.VIRTIOD = object, Path('/fixture'), Path('/fixture'), ''
        guest.NATIVE = Path('/fixture')
        path = Path(__file__).parents[1]/'aarch64/test-virtio.py'
        spec = importlib.util.spec_from_file_location('virtio_cli_probe', path)
        module = importlib.util.module_from_spec(spec)
        with patch.dict(sys.modules, {'guest': guest}):
            spec.loader.exec_module(module)

        class ProbeStopped(Exception):
            pass

        def probe(command, **kwargs):
            self.assertEqual(command, ['tailscale', 'ip', '-4'])
            self.assertEqual(kwargs['env']['TAILSCALE_BE_CLI'], '1')
            self.assertNotIn('TERM', kwargs['env'])
            self.assertEqual(kwargs['timeout'], 10)
            raise ProbeStopped

        with patch.dict(os.environ, {'PATH': '/fixture', 'TAILSCALE_BE_CLI': '0'}, clear=True), \
                patch.object(module, 'disk', return_value=Path('/fixture/disk.img')), \
                patch.object(module.shutil, 'which', return_value='/fixture/tailscale'), \
                patch.object(module.subprocess, 'check_output', side_effect=probe), \
                patch.object(module.socket, 'socket') as bind, patch.object(module, 'Guest') as boot:
            with self.assertRaises(ProbeStopped):
                module.network(Path('/fixture'), 'hvf')
            self.assertEqual(os.environ['TAILSCALE_BE_CLI'], '0')
        bind.assert_not_called()
        boot.assert_not_called()

    def test_background_process_forces_cli_and_preserves_child_environment(self):
        calls = []

        def run(command, **kwargs):
            calls.append(command)
            if command[0] == 'gpuq':
                return subprocess.CompletedProcess(command, 0, json.dumps({'machine': MACHINE}))
            self.assertEqual(command, ['tailscale', 'ip', '-4'])
            self.assertEqual(kwargs['env']['TAILSCALE_BE_CLI'], '1')
            self.assertEqual(kwargs['env']['PATH'], '/test/bin')
            self.assertNotIn('TERM', kwargs['env'])
            self.assertTrue(kwargs['check'])
            self.assertEqual(kwargs['timeout'], 15)
            return subprocess.CompletedProcess(command, 0, ADDRESS + '\n')

        with patch.dict(os.environ, {'PATH': '/test/bin', 'TAILSCALE_BE_CLI': '0'}, clear=True), \
                patch.object(controller_identity.subprocess, 'run', side_effect=run), \
                patch.object(controller_identity.socket, 'getaddrinfo', return_value=REGISTERED):
            result = controller_identity.inspect('deck')
            self.assertEqual(os.environ['TAILSCALE_BE_CLI'], '0')
        self.assertEqual(result['local_tailnet_ips'], [ADDRESS])
        self.assertEqual(calls, [['gpuq', '--on', 'deck', '--json', 'status'], ['tailscale', 'ip', '-4']])

    def test_cli_failure_stops_before_manifest_or_lease_acquisition(self):
        calls = []

        def run(command, **kwargs):
            calls.append(command)
            if command[0] == 'gpuq':
                return subprocess.CompletedProcess(command, 0, json.dumps({'machine': MACHINE}))
            self.assertEqual(command, ['tailscale', 'ip', '-4'])
            self.assertEqual(kwargs['env']['TAILSCALE_BE_CLI'], '1')
            raise subprocess.CalledProcessError(1, command, stderr='identity unavailable')

        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            with patch.object(controller_identity.subprocess, 'run', side_effect=run), \
                    patch.object(controller_identity.socket, 'getaddrinfo') as resolve:
                with self.assertRaises(subprocess.CalledProcessError):
                    run_prepared.run_hardware(root/'missing-manifest.json', root/'out', 'deck')
            resolve.assert_not_called()
            self.assertFalse((root/'out').exists())
        self.assertEqual(calls, [['gpuq', '--on', 'deck', '--json', 'status'], ['tailscale', 'ip', '-4']])

    def test_read_only_identity_subprocess_uses_only_hermetic_cli_stubs(self):
        # Exercise a real background subprocess with no terminal variables. The
        # installed Tailscale app and gpuq are never invoked by this test.
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            gui = root/'gui-branch-entered'
            observed = root/'tailscale-call.json'
            gpuq = root/'gpuq'
            gpuq.write_text('#!' + sys.executable + '\nimport json\nprint(' + repr(json.dumps({'machine': MACHINE})) + ')\n')
            tailscale = root/'tailscale'
            tailscale.write_text('#!' + sys.executable + '\n' +
                'import json, os, sys\nfrom pathlib import Path\n' +
                f'Path({str(observed)!r}).write_text(json.dumps(dict(args=sys.argv[1:], cli=os.environ.get("TAILSCALE_BE_CLI"))))\n' +
                'if os.environ.get("TAILSCALE_BE_CLI") != "1":\n' +
                f'    Path({str(gui)!r}).touch()\n    sys.exit(86)\n' +
                'assert sys.argv[1:] == ["ip", "-4"]\n' +
                f'print({ADDRESS!r})\n')
            gpuq.chmod(0o700)
            tailscale.chmod(0o700)
            with patch.dict(os.environ, {'PATH': str(root)}, clear=True), \
                    patch.object(controller_identity.socket, 'getaddrinfo', return_value=REGISTERED):
                result = controller_identity.inspect('deck')
            self.assertEqual(result['registered_controller_ips'], [ADDRESS])
            self.assertEqual(json.loads(observed.read_text()), {'args': ['ip', '-4'], 'cli': '1'})
            self.assertFalse(gui.exists())


if __name__ == '__main__':
    unittest.main()
