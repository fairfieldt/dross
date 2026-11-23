"""Explicit native GPU authority and ordinary full-app check closure."""
import importlib.util
from pathlib import Path
import sys
import tempfile
import types
import re
import unittest
from unittest.mock import patch

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
spec = importlib.util.spec_from_file_location('native_desktop_builder', HERE/'build-desktop.py')
builder = importlib.util.module_from_spec(spec)
spec.loader.exec_module(builder)

def desktop_lines(module, **options):
    """A desktop image's init.conf lines from desktop_conf, for a Deck unless `profile` says otherwise."""
    fields = dict(profile='deck', display_core=False, wifi_credentials=None, sd_data=False, source_sha='a' * 40, check=False, bench=False,
                  s3_cycles=None, webb3=module.WEBB3_SERVER, webb3_at=None, proxy=None, data=True, trashcan=None,
                  trashcan_in_place=False)
    fields.update(options)
    with patch.object(module, 'native_gpu_grants', return_value='@acpi-vfct=vfct'):
        return module.desktop_conf(types.SimpleNamespace(**fields))


def launcher(module, **options):
    return next(line for line in desktop_lines(module, **options) if line.startswith('service oscar-launcher ')) + ' '


class NativeGraphicsBuilder(unittest.TestCase):
    def test_existing_model_server_preserves_check_and_platform_admission(self):
        def args(**overrides):
            return types.SimpleNamespace(**dict(profile='indite', data=True, check=False,
                trashcan=None, trashcan_in_place=False) | overrides)
        self.assertFalse(builder.mac_trashcan_enabled(args()))
        self.assertTrue(builder.mac_trashcan_enabled(args(trashcan_in_place=True)))
        self.assertTrue(builder.mac_trashcan_enabled(args(check=True)))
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
        self.assertTrue(granted[2].endswith(grant + ' %graphics-provider=gpud-vulkan %vulkan-driver=vulkan-radv'))

    def test_wired_link_takes_dhcp_under_the_machine_name(self):
        for profile, options, name in [('deck', {}, 'deck'), ('indite', {}, 'indite'), ('indite', {'hostname': 'enlight'}, 'enlight')]:
            [netd] = [line for line in desktop_lines(builder, profile=profile, **options) if ' unix-netd ' in f' {line}']
            self.assertIn(f' %dhcp=1 %hostname={name}', netd)
            for word in ('%ip=', '%prefix=', '%gateway=', '%dns-server='):
                self.assertNotIn(word, netd)

    def test_model_server_owns_its_bootstrap_and_private_stop_contract(self):
        environment = 'LD_LIBRARY_PATH=/usr/lib LD_PRELOAD=/usr/lib/libgpud_drm.so GPUD_CHANNEL=bootstrap'
        line = builder.trashcan_line(environment, '@gpu0-trash=gpu @gpu1-trash=gpu')
        self.assertIn('%graphics-owner=trashcan', line)
        self.assertIn('@gpu0-trash=gpu @gpu1-trash=gpu', line)
        self.assertIn('LD_PRELOAD=/usr/lib/libgpud_drm.so', line)
        self.assertNotIn('GPUD_CHANNEL=bootstrap', line)
        self.assertIn('GPUD_CHANNEL=bootstrap', environment)
        # Every address: the wired one is from DHCP, and Oscar asks it on the machine itself.
        self.assertIn('--host 0.0.0.0 --port 8000', line)
        # init starts a managed graphics owner only from the path it names (user/init/src/graphics.rs MODEL_SERVER).
        init = (Path(__file__).resolve().parents[1]/'user/init/src/graphics.rs').read_text()
        server = re.search(r'pub const MODEL_SERVER: &str = "([^"]+)";', init).group(1)
        self.assertIn(f' {server} serve ', line)
        lines = desktop_lines(builder, profile='indite', trashcan_in_place=True)
        line = next(line for line in lines if line.startswith('service oscar-launcher '))
        self.assertIn('%server=127.0.0.1:8000', line.split())
        trashcan = next(line for line in lines if 'trashcan' in line and line.startswith('start busybox'))
        self.assertIn('/disk/' + builder.TRASHCAN, trashcan)
        self.assertIn('%graphics-provider=gpud-vulkan', line.split())
        self.assertIn('%gpu-bus=6', line.split())
        self.assertIn('@+gpu-launcher=gpu', line.split())
        self.assertIn('@module/vulkan-radv=vulkan-driver', line.split())
        gpu0 = next(line for line in lines if line.startswith('native gpud serve 0000:02:00.0 '))
        gpu1 = next(line for line in lines if line.startswith('service gpud %service=gpud1 serve 0000:06:00.0 '))
        self.assertIn('@gpu0-trash=client', gpu0.split())
        self.assertIn('@gpu1-trash=client', gpu1.split())
        self.assertIn('@gpu-launcher=factory', gpu1.split())
        self.assertIn('@gpu0-trash=gpu @gpu1-trash=gpu', trashcan)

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

if __name__ == '__main__':
    unittest.main()
