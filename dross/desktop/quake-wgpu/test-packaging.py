#!/usr/bin/env python3
"""Source-only catalog and supported-profile closure checks; no build/network."""
from pathlib import Path
import importlib.util,sys,unittest
D=Path(__file__).resolve().parents[1];sys.path.insert(0,str(D/'tools'))
import ship
class Packaging(unittest.TestCase):
 def test_two_named_games_and_real_programs(self):
  lines=[x.split() for x in (D/'oscar/apps.conf').read_text().splitlines() if x and not x.startswith('#')]
  self.assertEqual(len(lines),11)
  games={x[0]:x for x in lines if x[0].startswith('quake')}
  self.assertEqual(games['quake'][1],'oscar-quake')
  self.assertEqual(games['quake-wgpu'][1],'oscar-quake-wgpusession')
  self.assertNotEqual(games['quake'][5:],games['quake-wgpu'][5:])
  self.assertTrue({x[1] for x in lines}<=ship.PROGRAMS.keys())
  for name in ['oscar-quake-wgpu','oscar-quake-wgpusession','oscar-quakeserver']:
   self.assertIn(name,ship.PROGRAMS)
   recipe,output=ship.PROGRAMS[name]
   if recipe is not None:self.assertTrue(recipe.is_file())
   self.assertTrue(output.is_relative_to(D))
if __name__=='__main__':unittest.main()
