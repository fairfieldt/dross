#!/usr/bin/env python3
"""local_inputs finds an input that leads under /Volumes/ through links, and never touches anything there."""
import os
from pathlib import Path
import tempfile
import unittest

import local_inputs

# A volume that doesn't exist, so a mistaken access fails instead of prompting.
VOLUME = '/Volumes/NoSuchDisk-local-inputs-test'


class LocalInputs(unittest.TestCase):
    def setUp(self):
        self.dir = Path(tempfile.mkdtemp())

    def tearDown(self):
        for path in sorted(self.dir.rglob('*'), reverse=True):
            path.unlink() if path.is_symlink() or path.is_file() else path.rmdir()
        self.dir.rmdir()

    def test_start_up_disk_paths_pass(self):
        (self.dir / 'data').mkdir()
        os.symlink('data', self.dir / 'relative')
        for path in [self.dir / 'data', self.dir / 'relative', self.dir / 'missing/file', Path('/tmp')]:
            self.assertIsNone(local_inputs.external(path), path)

    def test_a_volume_path_is_found(self):
        self.assertEqual(local_inputs.external(f'{VOLUME}/id1'), Path(f'{VOLUME}/id1'))

    def test_a_link_into_a_volume_is_found_through_the_parent(self):
        os.symlink(f'{VOLUME}/backup/results', self.dir / 'results')
        self.assertEqual(local_inputs.external(self.dir / 'results/quake/id1'), Path(f'{VOLUME}/backup/results/quake/id1'))

    def test_a_chain_of_links_is_followed(self):
        os.symlink(VOLUME, self.dir / 'disk')
        os.symlink('disk/pak', self.dir / 'pak')
        self.assertEqual(local_inputs.external(self.dir / 'pak'), Path(f'{VOLUME}/pak'))

    def test_parent_after_a_link_goes_through_its_target(self):
        os.symlink(f'{VOLUME}/backup/results/quake', self.dir / 'quake')
        place = local_inputs.external(self.dir / 'quake/../other')
        self.assertIsNotNone(place)
        self.assertTrue(str(place).startswith(VOLUME), place)

    def test_a_link_loop_is_refused(self):
        os.symlink('b', self.dir / 'a')
        os.symlink('a', self.dir / 'b')
        with self.assertRaises(local_inputs.TooManyLinks):
            local_inputs.external(self.dir / 'a')
        with self.assertRaises(SystemExit):
            local_inputs.refuse_external(self.dir / 'a/x', 'QUAKE_DATA')

    def test_other_spellings_of_volumes_are_found(self):
        for spelling in ['/volumes', '/VOLUMES', '/System/Volumes/Data/Volumes', '/system/volumes/data/volumes']:
            self.assertIsNotNone(local_inputs.external(f'{spelling}/NoSuchDisk-local-inputs-test/id1'), spelling)
        self.assertIsNone(local_inputs.external('/System/Volumes/Data/Users'))

    def test_refusal_names_the_input(self):
        os.symlink(VOLUME, self.dir / 'disk')
        with self.assertRaises(SystemExit) as stop:
            local_inputs.refuse_external(self.dir / 'disk/id1', 'QUAKE_DATA')
        self.assertIn('QUAKE_DATA', str(stop.exception))
        self.assertIn(VOLUME, str(stop.exception))
        local_inputs.refuse_external(None, 'unset')


if __name__ == '__main__':
    unittest.main()
