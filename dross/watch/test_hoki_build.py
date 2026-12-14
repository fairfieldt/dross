#!/usr/bin/env python3
"""Unit tests for Fossil Gen 6 (hoki) DTB compilation, Android v0 boot image packing, and init.conf."""
import gzip
import struct
import tempfile
import unittest
from pathlib import Path
import sys

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import build_hoki  # noqa: E402
import run_hoki  # noqa: E402


class HokiBuildTests(unittest.TestCase):
    def test_hoki_dts_compiles_with_required_nodes(self):
        with tempfile.TemporaryDirectory() as td:
            dtb = Path(td) / 'hoki.dtb'
            build_hoki.compile_dtb(HERE / 'hoki.dts', dtb)
            blob = dtb.read_bytes()
            self.assertEqual(blob[:4], b'\xd0\x0d\xfe\xed')
            for marker in (
                b'fossil,hoki',
                b'qcom,sdm429w',
                b'qcom,msm-qgic2',
                b'simple-framebuffer',
                b'x8r8g8b8',
                b'usb_dma_region',
                b'smem_region',
                b'tz_region',
                b'modem_region',
                b'adsp_fw_region',
                b'wcnss_fw_region',
                b'dsi_dma_region',
                b'audio_dma_region',
            ):
                self.assertIn(marker, blob)

    def test_pack_android_v0_header_and_payload(self):
        fake_img = bytearray(4096)
        fake_img[56:60] = b'ARM\x64'
        fake_dtb = b'\xd0\x0d\xfe\xed' + b'\x00' * 124
        fake_bundle = b'DROSSRZ1' + b'\xaa' * 100
        out = build_hoki.pack_android_v0(bytes(fake_img), fake_dtb, fake_bundle)
        self.assertEqual(out[:8], b'ANDROID!')
        ksize, kaddr, rsize, raddr, _, _, tags, page, ver, _ = struct.unpack_from('<10I', out, 8)
        self.assertEqual((kaddr, raddr, tags, page, ver), (0x8000_8000, 0x8100_0000, 0x8000_0100, 2048, 0))
        self.assertEqual(rsize, len(fake_bundle))
        self.assertEqual(len(out) % 2048, 0)
        # Verify kernel payload is gzip(Image) + dtb
        kblob = out[2048:2048 + ksize]
        self.assertTrue(kblob.endswith(fake_dtb))
        self.assertEqual(gzip.decompress(kblob[:-len(fake_dtb)]), bytes(fake_img))

    def test_init_conf_hw_and_qemu(self):
        hw = build_hoki.init_conf(qemu=False)
        self.assertIn('service hoki-pmicd', hw)
        self.assertIn('service hoki-inputd', hw)
        self.assertIn('service hoki-usbd', hw)
        self.assertIn('service hoki-audiod', hw)
        self.assertIn('service oscar-watch', hw)
        self.assertIn('@audio=audio', hw)
        self.assertIn('@resource/hoki-spmi-core=resource/hoki-spmi-core', hw)
        self.assertIn('@resource/hoki-gpio35=resource/hoki-gpio35', hw)
        self.assertIn('@resource/hoki-usb-core=resource/hoki-usb-core', hw)
        self.assertIn('@resource/hoki-usb-dma=resource/hoki-usb-dma', hw)
        self.assertIn('@resource/hoki-adsp-pas=resource/hoki-adsp-pas', hw)
        self.assertIn('@resource/hoki-lpass-mux=resource/hoki-lpass-mux', hw)
        self.assertIn('@resource/hoki-dsi0=resource/hoki-dsi0', hw)
        self.assertIn('@resource/hoki-dsi-dma=resource/hoki-dsi-dma', hw)
        self.assertIn('@resource/hoki-rpm-msg=resource/hoki-rpm-msg', hw)
        self.assertIn('@resource/hoki-pronto-pmu=resource/hoki-pronto-pmu', hw)
        self.assertIn('@resource/hoki-i2c2=resource/hoki-i2c2', hw)
        self.assertIn('@resource/hoki-wcnss-fw=resource/hoki-wcnss-fw', hw)
        self.assertIn('@resource/hoki-wcnss-mmio=resource/hoki-wcnss-mmio', hw)
        self.assertIn('@resource/hoki-wlan-dma=resource/hoki-wlan-dma', hw)
        self.assertIn('@resource/hoki-uart6=resource/hoki-uart6', hw)
        self.assertIn('@resource/hoki-mss-q6=resource/hoki-mss-q6', hw)
        self.assertIn('@resource/hoki-modem-fw=resource/hoki-modem-fw', hw)
        self.assertIn('native unix-netd', hw)
        self.assertIn('service hoki-chatd', hw)
        self.assertIn('@wifi=wifi', hw)
        self.assertIn('@bt=bt', hw)
        self.assertIn('@gps=gps', hw)
        self.assertIn('@chat=chat', hw)

        vm = build_hoki.init_conf(qemu=True)
        self.assertIn('native virtiod', vm)
        self.assertIn('service hoki-usbd', vm)
        self.assertIn('service hoki-audiod', vm)
        self.assertIn('service oscar-watch', vm)
        self.assertNotIn('hoki-spmi-core', vm)
        self.assertNotIn('hoki-usb-dma', vm)
        self.assertNotIn('hoki-adsp-pas', vm)

    def test_ppm_stats(self):
        with tempfile.TemporaryDirectory() as td:
            ppm = Path(td) / 't.ppm'
            ppm.write_bytes(b'P6\n2 2\n255\n' + bytes([0, 0, 0, 255, 0, 0, 0, 255, 0, 0, 0, 255]))
            self.assertEqual(run_hoki.ppm_stats(ppm), (2, 2, 3, 4))

    def test_init_conf_openai_key_injected(self):
        hw = build_hoki.init_conf(qemu=False, openai_key='sk-test-dev-key')
        self.assertIn('%openai-api-key=sk-test-dev-key', hw)

    def test_resolve_host_prefixed_image_path(self):
        with tempfile.TemporaryDirectory() as td:
            img = Path(td) / 'dross-hoki.img'
            img.write_bytes(b'ANDROID!')
            self.assertEqual(run_hoki.resolve_image_path(Path(f'pinkerton:{img}')), img)


if __name__ == '__main__':
    unittest.main()
