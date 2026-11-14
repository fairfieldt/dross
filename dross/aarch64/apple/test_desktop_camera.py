#!/usr/bin/env python3
"""desktop.py --camera: apple-isp serves the camera; only the launcher's view and the check's can reach it."""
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

BASE = '''channel seat
channel netadmin
native virtiod @disk=disk @ethernet=ethernet
native fsd @disk=block @root=service %writable=1 %files-root=/home %source-root=/home
broker @services=view/desktop %rules/desktop=files:files,source:files,net/connect:network
native unix-netd @ethernet=ethernet @netadmin=services @netready=ready %dns-server=10.0.2.3
native oscar-session @display=display
native oscar-launcher @services=services %start=terminal %source-path=/disk/home @module/oscar-browser-window=module/oscar-browser-window
sleep 604800000
reboot
'''


def configure(**options):
    return desktop.configuration(BASE, ipaddress.IPv4Interface('192.168.0.206/24'),
                                 ipaddress.IPv4Address('192.168.0.1'), ipaddress.IPv4Address('192.168.0.1'),
                                 'terminal', **options)


def line(text, prefix):
    [found] = [l for l in text.splitlines() if l.startswith(prefix)]
    return found


class Camera(unittest.TestCase):
    def test_service_registers_with_the_broker_and_the_launcher_gets_the_program(self):
        text = configure()
        # A service: init restarts it, and a shipped driver replaces it on the running machine.
        driver = line(text, 'service apple-isp ')
        self.assertNotIn('%shipped', driver)
        self.assertIn(' @camadmin=services', driver)
        self.assertIn(' @resource/apple-isp-dma=dma %device=$apple-isp-dma ', driver)
        self.assertIn(' @resource/apple-isp-irq=irq %irq=$apple-isp-irq ', driver)
        self.assertIn(' @/usr/lib/dross/firmware/isp-imx558.dat=calibration', driver)
        self.assertNotIn('%frames', driver)
        broker = line(text, 'broker ')
        rules = next(w for w in broker.split() if w.startswith('%rules/desktop=')).split('=', 1)[1].split(',')
        self.assertLessEqual({'camera:camera', 'camera/status:camera', 'power:power', 'files:files'}, set(rules))
        self.assertIn(' @camadmin=admin/camera', broker)
        self.assertIn('channel camadmin\n', text)
        self.assertNotIn('camera-check', text)

    def test_check_gets_one_view_with_the_camera_and_one_without(self):
        text = configure(camera_check='%frames=60')
        broker = line(text, 'broker ')
        self.assertIn(' @camcheck=view/camcheck %rules/camcheck=camera:camera,camera/status:camera', broker)
        self.assertIn(' @camdenied=view/camdenied %rules/camdenied=camera/status:camera', broker)
        self.assertEqual(line(text, 'service camera-check '), 'service camera-check @camcheck=view @camdenied=denied %run-from-start=2 %frames=60')
        self.assertLess(text.index('service apple-isp '), text.index('service camera-check '))

    def test_check_reaches_files_only_with_writable_storage(self):
        text = configure(camera_check='%save=still.nv12', writable_root='/home',
                         filesystem_uuid='5427c868-97ce-40d8-8ada-0cab94b35735')
        self.assertIn('%rules/camcheck=camera:camera,camera/status:camera,files:files ', line(text, 'broker '))
        self.assertNotIn('files:files @camdenied', line(configure(camera_check=''), 'broker '))

    def test_capture_test_serves_nothing(self):
        text = configure(camera_test='%frames=8 %sessions=2')
        self.assertTrue(line(text, 'native apple-isp ').endswith('=calibration %frames=8 %sessions=2'))
        self.assertNotIn('camadmin', text)
        self.assertNotIn('camera:camera', text)

    def test_every_image_serves_the_camera(self):
        # No option leaves the camera out; --camera-test puts the driver's own capture in the service's place.
        text = configure()
        for word in ['apple-isp', 'camera:camera', 'camadmin']:
            self.assertIn(word, text)
        self.assertNotIn('camera-check', text)


class Packing(unittest.TestCase):
    def test_calibration_is_packed_where_init_reads_it(self):
        # It was lost once in a merge (ab8ab407 booted with "no file .../isp-imx558.dat"); keep it in the root archive.
        source = (HERE / 'desktop.py').read_text()
        self.assertIn('archive.addfile(entry, io.BytesIO(camera_calibration))', source)
        self.assertIn("CAMERA_CALIBRATION = '/usr/lib/dross/firmware/isp-imx558.dat'", source)


if __name__ == '__main__':
    unittest.main()
