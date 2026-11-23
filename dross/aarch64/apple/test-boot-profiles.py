#!/usr/bin/env python3
"""Host fixtures for the production J413 graph and qualification profiles."""
import importlib.util
from pathlib import Path
import sys
import unittest

import boot_profiles as profiles
from boot_profiles import Profile
from power_checklist import BUNDLE_CONF

HERE = Path(__file__).resolve().parent


def load(filename):
    spec = importlib.util.spec_from_file_location(filename, HERE / (filename + '.py'))
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


class Profiles(unittest.TestCase):
    def test_hallow_graph_exact_wire_bytes(self):
        desktop = load('desktop')
        graph = desktop.configuration('', 'terminal', mic_check=1500, boot_update=True).splitlines()
        expected = b'DRPROF\x01\x00\x03\x01\x02\x03'
        self.assertEqual(profiles.from_graph(graph), expected)
        graph += [
            ' # native apple-sio-admac-deny-probe @!hardware/apple-sio-admac-deny=descriptor',
            'service apple-sio-admac-deny-probe-extra %word=hardware/apple-sio-admac-deny=deny',
            'native other @hardware/apple-sio-admac-deny-extra=descriptor',
            'native-check hardware/apple-sio-admac-deny=descriptor 0',
        ]
        self.assertEqual(profiles.from_graph(reversed(graph)), expected)

    def test_only_complete_grant_arguments_request_profiles(self):
        self.assertEqual(profiles.from_graph([
            'native apple-aop', 'service apple-audio2', '# @hardware/apple-aop=hardware',
            'service apple-aop-profile @hardware/apple-aop=',
            'native-check apple-aop 0 %hardware=hardware/apple-aop=hardware',
        ]), profiles.encode(()))
        self.assertEqual(profiles.from_graph(['native /checked/actor @!hardware/apple-sio-admac-deny=deny']),
                         profiles.encode((Profile.SID2_DENY,)))

    def test_conflict_duplicate_and_wrong_qualification(self):
        play = 'service apple-audio @hardware/apple-audio-playback=playback'
        deny = 'native apple-pmgr @!hardware/apple-sio-admac-deny=deny'
        for graph in ([play, deny], [deny, play], [deny, deny]):
            with self.assertRaises(ValueError):
                profiles.from_graph(graph)
        with self.assertRaises(ValueError):
            profiles.qualification(play, (Profile.SID2_DENY,))
        with self.assertRaises(ValueError):
            profiles.encode((9,))
        with self.assertRaises(ValueError):
            profiles.require_kernel(b'older AArch64 Image')

    def test_explicit_qualification_graphs(self):
        muted = load('build-audio-muted-init')
        for mode in muted.AUDIO:
            with self.subTest(mode=mode):
                expected = Profile.JACK if mode == 'codec' else Profile.PLAYBACK
                conf = muted.configuration(mode)
                self.assertTrue(all(check(conf) for _, check in BUNDLE_CONF))
                self.assertEqual(profiles.qualification(conf, muted.PROFILES[mode]),
                                 profiles.encode((expected,)))
        drivers = load('prepare-native-driver-cohorts')
        reference = drivers.LOW_SOURCE.read_text()
        for mode in drivers.PROBES:
            with self.subTest(mode=mode):
                expected = () if mode in drivers.WIFI_MODES else (Profile.SID2_DENY,)
                profiles.qualification(drivers.configuration(mode, reference), expected)
        urgent = load('urgent_low_qualification')
        self.assertEqual(urgent.profiles(reference.encode()), b'DRPROF\x01\x00\x01\x04')
        sys.path.insert(0, str(HERE.parents[1] / 'stability'))
        import prepare_persistence_native as persistence
        for phase in ('seed', 'cold'):
            profiles.qualification(persistence.configuration(phase, '0' * 32), (Profile.SID2_DENY,))


if __name__ == '__main__':
    unittest.main()
