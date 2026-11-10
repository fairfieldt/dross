import json
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch

import pi_data
import pi_data_remote

sys.path.insert(0,str(pi_data.TOOLS))
import test_pi_runtime


class PreservedPiData(unittest.TestCase):
    def setUp(self):
        self.temp=tempfile.TemporaryDirectory();self.addCleanup(self.temp.cleanup)
        self.base=Path(self.temp.name);self.tree=self.base/'data';self.tree.mkdir()
        self.runtime=test_pi_runtime.PiRuntimeTest().package(self.base)
        for name in ('home/.pi/agent/auth.json','home/.config/webb3/account','models/model.gguf','trashcan/trashcan','var/keep'):
            path=self.tree/name;path.parent.mkdir(parents=True,exist_ok=True);path.write_bytes(b'private fixture unchanged')
        self.before=pi_data_remote.protected(self.tree)

    def test_commits_only_package_roots_and_preserves_private_contents(self):
        result=pi_data_remote.install_tree(self.runtime,self.tree,'a'*32)
        self.assertTrue(result['protected_unchanged']);self.assertEqual(result['protected_before'],self.before)
        self.assertEqual(pi_data_remote.protected(self.tree),self.before)
        self.assertTrue((self.tree/'usr/bin/webb3-daemon').is_symlink())
        pi_data_remote.verify_package(self.tree,pi_data_remote.package_manifest(self.runtime))
        self.assertFalse((self.tree/('.dross-pi-'+'a'*32)).exists())

    def test_existing_package_or_parent_symlink_is_refused_before_staging(self):
        for name,link in [('opt/pi',False),('usr',True)]:
            with self.subTest(name=name):
                path=self.tree/name;path.parent.mkdir(parents=True,exist_ok=True)
                if link:path.symlink_to(self.base,target_is_directory=True)
                else:path.mkdir()
                with self.assertRaises(ValueError):pi_data_remote.install_tree(self.runtime,self.tree,'a'*32)
                self.assertEqual(pi_data_remote.protected(self.tree),self.before)
                self.assertFalse((self.tree/('.dross-pi-'+'a'*32)).exists())
                if link:path.unlink()
                else:path.rmdir()

    def test_partial_commit_rolls_back_only_new_paths_and_retains_failed_stage(self):
        actual=Path.replace
        def replace(path,destination):
            if '.dross-pi-' in str(path) and str(destination).endswith('/usr/bin/pi'):
                raise OSError('injected second-root failure')
            return actual(path,destination)
        with patch.object(Path,'replace',replace):
            with self.assertRaisesRegex(OSError,'second-root'):pi_data_remote.install_tree(self.runtime,self.tree,'a'*32)
        for name in pi_data_remote.ROOTS:self.assertFalse((self.tree/name).exists() or (self.tree/name).is_symlink())
        self.assertEqual(pi_data_remote.protected(self.tree),self.before)
        stage=self.tree/('.dross-pi-'+'a'*32)
        pi_data_remote.verify_package(stage,pi_data_remote.package_manifest(self.runtime))

    def test_postcopy_corruption_is_detected_before_publication(self):
        actual=self.runtime.install
        def install(tree):actual(tree);(tree/'opt/pi/node').write_bytes(b'corrupt')
        with patch.object(self.runtime,'install',side_effect=install):
            with self.assertRaisesRegex(ValueError,'differs'):pi_data_remote.install_tree(self.runtime,self.tree,'a'*32)
        self.assertFalse((self.tree/'opt/pi').exists());self.assertEqual(pi_data_remote.protected(self.tree),self.before)

    def test_cleanup_failure_recreates_private_parents_and_rolls_back_all_roots(self):
        stage=self.tree/('.dross-pi-'+'a'*32);actual=Path.rmdir;failed=[False]
        def rmdir(path):
            if path==stage/'usr' and not failed[0]:
                failed[0]=True;raise OSError('injected staging cleanup failure')
            return actual(path)
        with patch.object(Path,'rmdir',rmdir):
            with self.assertRaisesRegex(OSError,'staging cleanup'):pi_data_remote.install_tree(self.runtime,self.tree,'a'*32)
        self.assertTrue(failed[0])
        for name in pi_data_remote.ROOTS:self.assertFalse((self.tree/name).exists() or (self.tree/name).is_symlink())
        pi_data_remote.verify_package(stage,pi_data_remote.package_manifest(self.runtime))
        self.assertEqual(pi_data_remote.protected(self.tree),self.before)

    def test_source_program_is_bounded_below_linux_argument_limit(self):
        program=pi_data.program();compile(program,'remote','exec')
        self.assertLess(len(program.encode()),120000)

    def test_retry_verifies_existing_package_without_installing_or_overwriting(self):
        pi_data_remote.install_tree(self.runtime,self.tree,'a'*32)
        with patch.object(self.runtime,'install',side_effect=AssertionError('verification must not extract')):
            result=pi_data_remote.verify_tree(self.runtime,self.tree)
        self.assertTrue(result['verified']);self.assertEqual(result['protected_before'],self.before)
        (self.tree/'opt/pi/node').write_bytes(b'foreign package change')
        with self.assertRaisesRegex(ValueError,'differs'):pi_data_remote.verify_tree(self.runtime,self.tree)
        self.assertEqual((self.tree/'opt/pi/node').read_bytes(),b'foreign package change')
        self.assertEqual(pi_data_remote.protected(self.tree),self.before)

    def test_install_and_verify_never_open_protected_file_contents(self):
        actual=Path.open
        def open_file(path,*args,**kwargs):
            if any(path.is_relative_to(self.tree/name) for name in pi_data_remote.PROTECTED):
                raise AssertionError('protected contents must not be read')
            return actual(path,*args,**kwargs)
        with patch.object(Path,'open',open_file):
            installed=pi_data_remote.install_tree(self.runtime,self.tree,'a'*32)
            verified=pi_data_remote.verify_tree(self.runtime,self.tree)
        for result in (installed,verified):
            self.assertEqual(result['protected_check'],'metadata-only')
            self.assertFalse(result['protected_contents_hashed']);self.assertTrue(result['package_contents_hashed'])


if __name__=='__main__':unittest.main()
