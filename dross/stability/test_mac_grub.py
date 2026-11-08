import unittest
import base64
from pathlib import Path
import tempfile
import hashlib
import stat
from unittest.mock import patch
import mac_grub

ROOT = '8500a2ba-78d3-4fda-a420-6312c2cf22c5'
KERNEL = '7.3.0-rc7-p2p'
DEFAULT = 'gnulinux-advanced-'+ROOT+'>gnulinux-'+KERNEL+'-advanced-'+ROOT
CFG = '''if [ "${next_entry}" ]; then
 set default="${next_entry}"
else
 set default="DEFAULT"
fi
submenu 'Advanced' ${menuentry_id_option} 'gnulinux-advanced-ROOT' {
 menuentry 'Current Linux' --id 'gnulinux-KERNEL-advanced-ROOT' {
  linux /boot/vmlinuz-KERNEL root=UUID=ROOT ro quiet
  initrd /boot/initrd.img-KERNEL
 }
}
menuentry 'Other' --id other {
 chainloader +1
}
'''.replace('DEFAULT', DEFAULT).replace('KERNEL', KERNEL).replace('ROOT', ROOT)

class GrubTests(unittest.TestCase):
    def test_indite_network_custom_requires_exact_one_shot_cohort(self):
        selector=DEFAULT
        snapshot={'path':mac_grub.CUSTOM_PATH,'resolved_path':mac_grub.CUSTOM_PATH,'present':True,'readlink':None,
                  'lstat':{'mode':stat.S_IFREG|0o644,'uid':0,'gid':0,'bytes':856},'bytes':856,'sha256':mac_grub.INDITE_CUSTOM_SHA}
        cfg,defaults=mac_grub.INDITE_CFG_SHA,mac_grub.INDITE_DEFAULTS_SHA
        with patch.object(mac_grub,'read_custom_snapshot',return_value=snapshot):
            result=mac_grub.current_custom_cfg_state(cfg,defaults,selector,KERNEL,ROOT)
            self.assertIn('boot-once-network-guard',result['validation_policy'])
            for a,b in [('changed',defaults),(cfg,'changed')]:
                with self.assertRaises(AssertionError):mac_grub.current_custom_cfg_state(a,b,selector,KERNEL,ROOT)
            with self.assertRaises(ValueError):mac_grub.current_custom_cfg_state(cfg,defaults,'dross',KERNEL,ROOT)
            with self.assertRaises(AssertionError):mac_grub.validate_custom(snapshot,cfg,defaults,selector)
        for change in ({'sha256':'changed'},{'bytes':855},{'readlink':'other'},{'lstat':{**snapshot['lstat'],'uid':1000}}):
            with patch.object(mac_grub,'read_custom_snapshot',return_value={**snapshot,**change}):
                with self.assertRaises(AssertionError):mac_grub.current_custom_cfg_state(cfg,defaults,selector,KERNEL,ROOT)

    def test_exact_audited_mismatch_exception_is_hash_bounded(self):
        defaults='GRUB_DEFAULT=other'
        with patch.object(mac_grub,'AUDITED_CFG_SHA',hashlib.sha256(CFG.encode()).hexdigest()),patch.object(mac_grub,'AUDITED_DEFAULTS_SHA',hashlib.sha256(defaults.encode()).hexdigest()),patch.object(mac_grub,'AUDITED_FALLBACK',DEFAULT):
            self.assertEqual(mac_grub.default_entry(defaults,CFG,{},KERNEL,ROOT)['selector'],DEFAULT)
            with self.assertRaises(ValueError):mac_grub.default_entry(defaults,CFG+'\n',{},KERNEL,ROOT)
    def test_unknown_includes_and_unreviewed_custom_cfg_are_rejected(self):
        mac_grub.audit_includes('source $prefix/custom.cfg')
        for text in ('source /tmp/custom.cfg','configfile /boot/grub/other.cfg','source $other'):
            with self.assertRaises(ValueError):mac_grub.audit_includes(text)
        snapshot={'path':mac_grub.CUSTOM_PATH,'resolved_path':mac_grub.CUSTOM_PATH,'present':True,'readlink':None,
                  'lstat':{'mode':stat.S_IFREG|0o644,'uid':0,'gid':0,'bytes':649},'bytes':649,'sha256':mac_grub.AUDITED_CUSTOM_SHA}
        mac_grub.validate_custom(snapshot,mac_grub.AUDITED_CFG_SHA,mac_grub.AUDITED_DEFAULTS_SHA,mac_grub.AUDITED_FALLBACK)
        with self.assertRaises(AssertionError):mac_grub.validate_custom({**snapshot,'sha256':'bad'},mac_grub.AUDITED_CFG_SHA,mac_grub.AUDITED_DEFAULTS_SHA,mac_grub.AUDITED_FALLBACK)

    def test_custom_snapshot_retains_exact_bytes_and_refuses_symlinks(self):
        with tempfile.TemporaryDirectory() as tmp:
            path=Path(tmp)/'custom.cfg';data=b'# original\r\nmenuentry \"test\" {}\n'
            path.write_bytes(data)
            snapshot=mac_grub.read_custom_snapshot(path)
            self.assertEqual(base64.b64decode(snapshot['base64']),data)
            self.assertEqual(snapshot['sha256'],hashlib.sha256(data).hexdigest())
            link=Path(tmp)/'link';link.symlink_to(path)
            with self.assertRaises(AssertionError):mac_grub.read_custom_snapshot(link)

    def test_current_one_shot_keeps_exact_audited_custom_byte_checks(self):
        root='f5ad8741-67fd-4764-94cb-ef3889feef03';kernel='7.3.0-rc7-p2p-s2'
        selector='gnulinux-advanced-'+root+'>gnulinux-'+kernel+'-advanced-'+root
        snapshot={'path':mac_grub.CUSTOM_PATH,'resolved_path':mac_grub.CUSTOM_PATH,'present':True,'readlink':None,
                  'lstat':{'mode':stat.S_IFREG|0o644,'uid':0,'gid':0,'bytes':649},'bytes':649,'sha256':mac_grub.AUDITED_CUSTOM_SHA}
        with self.assertRaises(AssertionError):mac_grub.validate_custom(snapshot,mac_grub.AUDITED_CFG_SHA,mac_grub.AUDITED_DEFAULTS_SHA,selector)
        with patch.object(mac_grub,'read_custom_snapshot',return_value=snapshot):
            result=mac_grub.current_custom_cfg_state(mac_grub.AUDITED_CFG_SHA,mac_grub.AUDITED_DEFAULTS_SHA,selector,kernel,root)
            self.assertIn('current-kernel-one-shot',result['validation_policy'])
            with self.assertRaises(AssertionError):mac_grub.current_custom_cfg_state('changed',mac_grub.AUDITED_DEFAULTS_SHA,selector,kernel,root)
            with self.assertRaises(AssertionError):mac_grub.current_custom_cfg_state(mac_grub.AUDITED_CFG_SHA,'changed',selector,kernel,root)
            with self.assertRaises(ValueError):mac_grub.current_custom_cfg_state(mac_grub.AUDITED_CFG_SHA,mac_grub.AUDITED_DEFAULTS_SHA,'tbd-iommu',kernel,root)
        with patch.object(mac_grub,'read_custom_snapshot',return_value={**snapshot,'sha256':'changed'}):
            with self.assertRaises(AssertionError):mac_grub.current_custom_cfg_state(mac_grub.AUDITED_CFG_SHA,mac_grub.AUDITED_DEFAULTS_SHA,selector,kernel,root)
    def test_generated_selector_must_resolve_uniquely(self):
        roots=mac_grub.menus(CFG);roots[0]['children'].append(roots[0]['children'][0])
        with self.assertRaisesRegex(ValueError,'ambiguous'):mac_grub.selected(roots,DEFAULT)
        with self.assertRaises(ValueError):mac_grub.current_entry(CFG,KERNEL+'-s2',ROOT)

    def test_current_and_default_resolve_current_kernel(self):
        self.assertEqual(mac_grub.current_entry(CFG, KERNEL, ROOT)['selector'], DEFAULT)
        self.assertEqual(mac_grub.default_entry('GRUB_DEFAULT="'+DEFAULT+'"\n', CFG, {}, KERNEL, ROOT)['selector'], DEFAULT)
    def test_reject_wrong_root_kernel_and_rescue(self):
        for cfg in (CFG.replace('root=UUID='+ROOT, 'root=UUID=other'), CFG.replace('vmlinuz-'+KERNEL, 'vmlinuz-other'), CFG.replace('ro quiet', 'ro single'), CFG.replace('initrd /boot/initrd.img-'+KERNEL, 'initrd /boot/initrd.img-other')):
            with self.assertRaises(ValueError): mac_grub.current_entry(cfg, KERNEL, ROOT)
    def test_reject_pending_or_unrelated_default(self):
        with self.assertRaises(ValueError): mac_grub.default_entry('GRUB_DEFAULT="'+DEFAULT+'"', CFG, {'next_entry':'other'}, KERNEL, ROOT)
        with self.assertRaises(ValueError): mac_grub.default_entry('GRUB_DEFAULT=other', CFG, {}, KERNEL, ROOT)
        cfg = CFG.replace('set default="'+DEFAULT+'"', 'set default="other"')
        with self.assertRaises(ValueError): mac_grub.default_entry('GRUB_DEFAULT=other', cfg, {}, KERNEL, ROOT)

if __name__ == '__main__': unittest.main()
