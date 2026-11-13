"""Explicit native GPU authority and ordinary full-app check closure."""
import importlib.util
import ipaddress
from pathlib import Path
import sys
import tempfile
import types
import unittest
from unittest.mock import patch

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
spec = importlib.util.spec_from_file_location('native_desktop_builder', HERE/'build-desktop.py')
builder = importlib.util.module_from_spec(spec)
spec.loader.exec_module(builder)

def desktop_lines(module, **options):
    """A desktop image's init.conf lines from desktop_conf, for a Deck unless `profile` says otherwise."""
    fields = dict(profile='deck', address=ipaddress.IPv4Interface('192.168.0.206/24'), gateway=ipaddress.IPv4Address('192.168.0.1'),
                  display_core=False, wifi_credentials=None, sd_data=False, source_sha='a' * 40, check=False, bench=False,
                  s3_cycles=None, webb3=module.WEBB3_SERVER, webb3_at=None, proxy=None, data=True, trashcan=None,
                  trashcan_in_place=False, full_check=False)
    fields.update(options)
    with patch.object(module, 'native_gpu_grants', return_value='@acpi-vfct=vfct'):
        return module.desktop_conf(types.SimpleNamespace(**fields))


def launcher(module, **options):
    return next(line for line in desktop_lines(module, **options) if line.startswith('service oscar-launcher ')) + ' '


class NativeGraphicsBuilder(unittest.TestCase):
    def test_existing_model_server_preserves_check_and_platform_admission(self):
        def args(**overrides):
            return types.SimpleNamespace(**dict(profile='indite', data=True, check=False,
                full_check=False, trashcan=None, trashcan_in_place=False) | overrides)
        self.assertFalse(builder.mac_trashcan_enabled(args()))
        self.assertTrue(builder.mac_trashcan_enabled(args(trashcan_in_place=True)))
        self.assertTrue(builder.mac_trashcan_enabled(args(check=True)))
        self.assertFalse(builder.mac_trashcan_enabled(args(check=True, full_check=True)))
        for overrides in [dict(profile='deck'), dict(data=False), dict(check=True),
                          dict(trashcan=Path('/input'))]:
            with self.assertRaises(ValueError):
                builder.mac_trashcan_enabled(args(trashcan_in_place=True, **overrides))

    def test_native_gpu_programs_get_the_driver_module(self):
        grant = ' @module/vulkan-radv=vulkan-driver'
        conf = ['check-timeout 240000',
                'native oscar-session @display=display @gpu1-session=gpu @module/oscar-windowd-gpu=module/oscar-windowd-gpu',
                'native oscar-launcher @gpu1-launcher=gpu %gpu-bus=6',
                'native-check oscar-vkcheck-native 0 @gpu1-nvkcheck=gpu',
                'check oscar-scanoutcheck 0 @display=display @gpu-scanoutcheck=gpu @module/oscar-windowd-gpu=windowd-gpu',
                'check busybox 0 @gpu1-vkcheck=gpu env LD_PRELOAD=/usr/lib/libgpud_drm.so /usr/bin/oscar-vkcheck',
                'start busybox env @gpu0-trash=gpu trashcan',
                'native gpud serve 0000:06:00.0 @gpu1-session=client',
                'native usbd @seat=seat']
        granted = builder.grant_vulkan_driver(conf)
        self.assertEqual([grant in line for line in granted],
                         [False, True, True, True, True, False, False, False, False])
        self.assertTrue(granted[2].endswith(grant + ' %vulkan-driver=vulkan-radv'))

    def test_model_server_owns_its_bootstrap_and_private_stop_contract(self):
        environment = 'LD_LIBRARY_PATH=/usr/lib LD_PRELOAD=/usr/lib/libgpud_drm.so GPUD_CHANNEL=bootstrap'
        line = builder.trashcan_line(environment, '@gpu0-trash=gpu @gpu1-trash=gpu', '192.168.0.66')
        self.assertIn('%graphics-owner=trashcan', line)
        self.assertIn('@gpu0-trash=gpu @gpu1-trash=gpu', line)
        self.assertIn('LD_PRELOAD=/usr/lib/libgpud_drm.so', line)
        self.assertNotIn('GPUD_CHANNEL=bootstrap', line)
        self.assertIn('GPUD_CHANNEL=bootstrap', environment)
        self.assertIn('--host 192.168.0.66 --port 8000', line)
        lines = desktop_lines(builder, profile='indite', trashcan_in_place=True,
                              address=ipaddress.IPv4Interface('192.168.0.66/24'))
        line = next(line for line in lines if line.startswith('service oscar-launcher '))
        self.assertIn('%server=192.168.0.66:8000', line.split())
        trashcan = next(line for line in lines if 'trashcan' in line and line.startswith('start busybox'))
        self.assertIn('/disk/' + builder.TRASHCAN, trashcan)

    def test_native_deck_driver_has_exact_memory_inputs(self):
        with tempfile.TemporaryDirectory() as directory:
            directory = Path(directory)
            for index, name in enumerate(builder.FW_NAMES):
                (directory/f'vangogh_{name}.bin').write_bytes(bytes(index + 1))
            grants = builder.native_gpu_grants(types.SimpleNamespace(profile='deck', firmware=directory))
            self.assertIn('@acpi-vfct=vfct', grants)
            self.assertIn('@/discovery.bin=discovery', grants)
            for index, name in enumerate(builder.FW_NAMES):
                self.assertIn(f'@/lib/firmware/amdgpu/vangogh_{name}.bin=firmware/amdgpu/vangogh_{name}.bin', grants)
                self.assertIn(f'%firmware-size/amdgpu/vangogh_{name}.bin={index+1}', grants)

    def test_full_check_uses_real_launcher_apps_and_private_gpu_connections(self):
        args = types.SimpleNamespace(full_check=True)
        lines = builder.full_check_lines(args, '%gpu-bus=4 %width=1280 %height=800', 'gpu-check')
        text = '\n'.join(lines)
        self.assertIn('native oscar-session ', text)
        self.assertIn('native-check dross-quake-launcher-fixture 0 ', text)
        self.assertIn('@gpu-check-windowd=gpu', text)
        self.assertIn('@gpu-check-launcher=gpu', text)
        self.assertIn('@module/oscar-quake-wgpu=module/oscar-quake-wgpu', text)
        self.assertNotIn('oscar-wgpu-service', text)
        self.assertIn('%quake=/disk/quake', text)
        self.assertIn('channel launch', builder.full_check_channels(args))
        self.assertEqual(len(builder.full_check_channels(args)), 4)
        self.assertNotIn('channel launch', builder.full_check_channels(types.SimpleNamespace(full_check=True, profile='indite')))
        self.assertIn('%rules/check-first=assets:files,net/datagram:network', builder.full_check_views(args))
        self.assertEqual(builder.full_check_lines(types.SimpleNamespace(full_check=False), '', ''), [])
        mac = builder.full_check_lines(types.SimpleNamespace(full_check=True, profile='indite'), '', 'gpu1-check')
        self.assertNotIn('require fsready', '\n'.join(mac))
        self.assertIn('@+seat=input', builder.session_check_line('', '', True))
        self.assertIn('@seat=input', builder.session_check_line('', '', False))

if __name__ == '__main__':
    unittest.main()
