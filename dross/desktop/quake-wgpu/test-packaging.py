#!/usr/bin/env python3
"""Source-only catalog and supported-profile closure checks; no build/network."""
from pathlib import Path
import importlib.util,sys,unittest
D=Path(__file__).resolve().parents[1];sys.path.insert(0,str(D/'tools'))
import ship
import app_catalog
class Packaging(unittest.TestCase):
 def test_two_named_games_and_real_programs(self):
  lines=[x.split() for x in (D/'oscar/apps.conf').read_text().splitlines() if x and not x.startswith('#')]
  self.assertEqual(len(lines),12)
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
 def test_target_catalogs_preserve_classic_and_software_subset(self):
  for arch,classic,count in [('x86_64','oscar-quake',12),('riscv64','oscar-quakegl',12),('aarch64','oscar-quakegl',11)]:
   rows=app_catalog.entries(app_catalog.catalog(arch));self.assertEqual(len(rows),count)
   if arch=='riscv64':self.assertEqual(next(r[1:5] for r in rows if r[0]=='quake-wgpu'),['oscar-quake-session','native','640x400','assets,datagram'])
   self.assertEqual(next(r[1]for r in rows if r[0]=='quake'),classic)
   programs={r[1]:b'ELF fixture'for r in rows};programs.update({n:b'helper'for n in ['six-run','oscar-terminal','oscar-quake-wgpu','oscar-quakeserver','oscar-wgpu-service']})
   m=app_catalog.manifest(programs,'a'*40,3,arch)
   self.assertEqual(len(m['software_apps']),11)
   self.assertEqual(len(m['hardware_only_apps']),int(arch!='aarch64'))
   if arch!='aarch64':
    if arch == 'riscv64':
     del programs['oscar-wgpu-service']
     with self.assertRaises(ValueError):app_catalog.manifest(programs,'a'*40,3,arch)
     programs['oscar-wgpu-service']=b'helper'
    if arch=='x86_64':
     del programs['oscar-wgpu-service']
     app_catalog.manifest(programs,'a'*40,3,arch)
    del programs['oscar-quakeserver']
    with self.assertRaises(ValueError):app_catalog.manifest(programs,'a'*40,3,arch)
if __name__=='__main__':unittest.main()
