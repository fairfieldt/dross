#!/usr/bin/env python3
"""Host-only path/source-selection tests; never runs Cargo or a guest."""
import importlib.util
from pathlib import Path
import tempfile
import sys
sys.dont_write_bytecode=True
import unittest
HERE=Path(__file__).resolve().parent
spec=importlib.util.spec_from_file_location('memory_retirement_cpu_tool',HERE/'check-cpu.py')
tool=importlib.util.module_from_spec(spec);spec.loader.exec_module(tool)
def populated(root):
 groups=['kernel','abi','bootinfo','pmm','acpi','acpi-runtime','user/deck-power','user/rt','user/init']
 for group in groups:
  base=root/'dross'/group;(base/'src').mkdir(parents=True);(base/'Cargo.toml').write_text('manifest');(base/'src/source.rs').write_text('source')
 explicit=['dross/Cargo.toml','dross/Cargo.lock','dross/.cargo/config.toml','dross/kernel/aarch64.ld','dross/kernel/rv64.ld','dross/kernel/link.ld','dross/aarch64/image.py','dross/rv64/pack.py','dross/rv64/module.py','dross/user/user.ld']
 for name in explicit:
  f=root/name;f.parent.mkdir(parents=True,exist_ok=True);f.write_text(name)
 native=root/'dross/kernel/tools/memory-retirement-check/native';(native/'src').mkdir(parents=True)
 for name in ['Cargo.toml','Cargo.lock','build.rs','src/main.rs']:(native/name).write_text(name)
 return explicit
class Paths(unittest.TestCase):
 def test_new_local_work_owns_its_own_cache(self):
  with tempfile.TemporaryDirectory()as d:
   root=Path(d)/'source';root.mkdir();work=root/'target/task/run'
   actual,cache=tool.validated_work(root,work)
   self.assertEqual(actual,work.resolve());self.assertEqual(cache,work.resolve()/'cargo')
   self.assertFalse(actual.exists());self.assertFalse(cache.exists())
 def test_target_word_elsewhere_is_not_authority(self):
  with tempfile.TemporaryDirectory()as d:
   root=Path(d)/'source';root.mkdir()
   for work in [Path(d)/'unrelated/target/run',root/'other/target/run',root/'target']:
    with self.assertRaises(ValueError):tool.validated_work(root,work)
 def test_existing_or_escaped_work_is_rejected(self):
  with tempfile.TemporaryDirectory()as d:
   root=Path(d)/'source';target=root/'target';target.mkdir(parents=True)
   existing=target/'existing';existing.mkdir();other=Path(d)/'other';other.mkdir();(target/'escape').symlink_to(other,target_is_directory=True)
   for work in [existing,target/'escape/run']:
    with self.assertRaises(ValueError):tool.validated_work(root,work)
 def test_relevant_groups_include_build_inputs_without_whole_tree_scan(self):
  with tempfile.TemporaryDirectory()as d:
   root=Path(d);explicit=populated(root)
   unwanted=root/'unrelated/generated';unwanted.mkdir(parents=True);(unwanted/'secret').write_text('not a compiler input')
   cache=root/'dross/kernel/src/target/cache';cache.mkdir(parents=True);(cache/'generated.rs').write_text('not source')
   got=tool.frozen_sources(root)
   self.assertIn('dross/kernel/src/source.rs',got);self.assertIn('dross/abi/src/source.rs',got)
   self.assertIn('dross/kernel/tools/memory-retirement-check/native/src/main.rs',got)
   self.assertNotIn('unrelated/generated/secret',got);self.assertNotIn('dross/kernel/src/target/cache/generated.rs',got)
   self.assertTrue(set(explicit)<=got.keys())
 def test_source_symlink_outside_root_is_rejected(self):
  with tempfile.TemporaryDirectory()as d:
   root=Path(d)/'source';populated(root);outside=Path(d)/'external.rs';outside.write_text('external')
   (root/'dross/kernel/src/escape.rs').symlink_to(outside)
   with self.assertRaisesRegex(ValueError,'source input leaves ROOT'):tool.frozen_sources(root)
if __name__=='__main__':unittest.main()
