#!/usr/bin/env python3
"""Source-only catalog and supported-profile closure checks; no build/network."""
from pathlib import Path
import sys,unittest
D=Path(__file__).resolve().parents[1];sys.path.insert(0,str(D/'tools'))
import ship
import app_catalog
class Packaging(unittest.TestCase):
 def test_two_named_games_and_real_programs(self):
  lines=app_catalog.entries(app_catalog.apps_conf('deck'))
  games={x[0]:x for x in lines if x[0].startswith('quake')}
  self.assertEqual(games['quake'][1],'oscar-quake')
  self.assertEqual(games['quake-wgpu'][1:5],['oscar-quake-session','native','640x400','assets,datagram'])
  self.assertNotEqual(games['quake'][5:],games['quake-wgpu'][5:])
  self.assertTrue({x[1] for x in lines}<=ship.PROGRAMS.keys())
  for name in ['oscar-quake-wgpu','oscar-quake-session','oscar-quakeserver']:
   self.assertIn(name,ship.PROGRAMS)
   recipe,output=ship.PROGRAMS[name]
   if recipe is not None:self.assertTrue(recipe.is_file())
   self.assertTrue(output.is_relative_to(D))
 def test_quake_wgpu_closure_per_platform(self):
  for name,classic,wgpu in [('deck','oscar-quake',True),('five','oscar-quakegl',True),('aarch64','oscar-quakegl',False)]:
   rows=app_catalog.entries(app_catalog.apps_conf(name))
   self.assertEqual(next(r[1]for r in rows if r[0]=='quake'),classic)
   self.assertEqual(any(r[0]=='quake-wgpu' for r in rows),wgpu)
   shipped=app_catalog.platform(name)
   programs={n:b'fixture' for n in shipped.programs}
   app_catalog.record(name,programs,'a'*40,3)
   if wgpu:
    self.assertEqual('oscar-wgpu-service' in shipped.programs,name=='five')
    del programs['oscar-quakeserver']
    with self.assertRaises(ValueError):app_catalog.record(name,programs,'a'*40,3)
if __name__=='__main__':unittest.main()
