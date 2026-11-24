"""The opt-in native AArch64 catalog has an exact executable/grant closure."""
import sys
import unittest
import app_catalog
import desktop_graph

sys.path[:0] = [str(app_catalog.DROSS / name) for name in ('aarch64', 'phone')]
import phone
import shell_image


class NativeGpuCatalog(unittest.TestCase):
    def test_architecture_lists_are_their_reference_platforms(self):
        for arch,name in app_catalog.ARCH_PLATFORM.items():
            self.assertEqual(app_catalog.catalog(arch),app_catalog.apps_conf(name))

    def test_native_apps_request_gpu_and_have_no_remote_graphics_helper(self):
        text=app_catalog.catalog('aarch64',native_gpu=True)
        rows=app_catalog.entries(text)
        gpu={row[0]:row for row in rows if 'gpu' in row[4].split(',')}
        # The browser asks for the GPU too, but renders on the CPU without one: it is no hardware-only app.
        self.assertEqual(set(gpu),{'wgpudraw','browser','ladybird'})
        self.assertEqual(gpu['wgpudraw'][1:5],['oscar-wgpudraw','native','480x320','gpu'])
        programs={row[1]:b'fixture image' for row in rows}
        programs.update({name:b'fixture helper' for name in ['six-run','oscar-terminal','oscar-native-supervisor']})
        programs.update({name:b'fixture helper' for name in app_catalog.LADYBIRD_PROGRAMS[1:]})
        manifest=app_catalog.manifest(programs,'a'*40,3,'aarch64',native_gpu=True)
        self.assertEqual(manifest['hardware_only_apps'],['oscar-wgpudraw'])
        self.assertEqual(len(manifest['software_apps']),len(app_catalog.entries(app_catalog.apps_conf('aarch64'))))
        missing=dict(programs);del missing['oscar-wgpudraw']
        with self.assertRaisesRegex(ValueError,'oscar-wgpudraw'):
            app_catalog.manifest(missing,'a'*40,3,'aarch64',native_gpu=True)

    def test_graph_providers_follow_grants_on_the_same_isa(self):
        graphs = {
            'aarch64': desktop_graph.init_conf('aarch64', source_sha='a' * 40, tailscale=False),
            'phone': shell_image.configuration('fajita', probe_ms=None),
            'phone-vm': phone.configuration(1080, 2340, 3),
        }
        for name, conf in graphs.items():
            with self.subTest(platform=name):
                self.assertEqual(desktop_graph.platform_data(name)['arch'], 'aarch64')
                [launcher] = [line.split() for line in conf.splitlines() if line.startswith('service oscar-launcher ')]
                self.assertIn('%graphics-provider=software', launcher)
                self.assertFalse(any(word.endswith(('=gpu', '=vulkan-driver')) for word in launcher))

    def test_cedar_graph_passes_a_renderer_connection_and_no_vulkan_module(self):
        conf = desktop_graph.init_conf('five', source_sha='a' * 40, features={'gpu'}, tailscale=False)
        [launcher] = [line.split() for line in conf.splitlines() if line.startswith('service oscar-launcher ')]
        self.assertIn('%graphics-provider=gpud-gles', launcher)
        self.assertIn('@gpu-launcher=gpu', launcher)
        self.assertIn('%gpu-backend=gles', launcher)
        self.assertFalse(any('vulkan-driver' in word for word in launcher))
        self.assertIn('@gpu-launcher=client', next(line for line in conf.splitlines() if line.startswith('service gpud ')).split())

    def test_native_catalog_is_not_silently_selected_on_other_targets(self):
        for arch in ['x86_64','riscv64','unknown']:
            with self.assertRaises(ValueError):app_catalog.catalog(arch,native_gpu=True)


if __name__=='__main__':unittest.main()
