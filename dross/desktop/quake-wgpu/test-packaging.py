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
 def test_hardware_profile_devices_are_explicit(self):
  src=(D.parent/'deck/build-desktop.py').read_text()
  self.assertIn('%gpu-hardware=1 %gpu-backend=vulkan %gpu-bus=4',src)
  self.assertIn('%gpu-hardware=1 %gpu-backend=vulkan %gpu-bus=6',src)
  self.assertIn("GPUD_SOCKET='/run/gpud/gpu1.sock'",src)
  rv=(D.parent/'user/rv-desktop/src/main.rs').read_text()
  self.assertIn('seed.value("gpu-backend","gles").value("gpu-hardware",if gpu{"1"}else{"0"})',rv)
 def test_rv_keeps_classic_and_packages_both_children(self):
  src=(D.parent/'rv64/build-desktop.py').read_text()
  for name in ['oscar-quakegl','oscar-quake-wgpu','oscar-quake-wgpusession','oscar-quakeserver']:
   self.assertIn(name,src)
  self.assertIn("DROSS_MUSL_LIBC=str(OUTPUT / 'root/lib/ld-musl-riscv64.so.1')",src)
if __name__=='__main__':unittest.main()
