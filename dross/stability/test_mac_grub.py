import unittest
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
    def test_current_and_default_resolve_current_kernel(self):
        self.assertEqual(mac_grub.current_entry(CFG, KERNEL, ROOT)['selector'], DEFAULT)
        self.assertEqual(mac_grub.default_entry('GRUB_DEFAULT="'+DEFAULT+'"\n', CFG, {}, KERNEL, ROOT)['selector'], DEFAULT)
    def test_reject_wrong_root_kernel_and_rescue(self):
        for cfg in (CFG.replace('root=UUID='+ROOT, 'root=UUID=other'), CFG.replace('vmlinuz-'+KERNEL, 'vmlinuz-other'), CFG.replace('ro quiet', 'ro single')):
            with self.assertRaises(ValueError): mac_grub.current_entry(cfg, KERNEL, ROOT)
    def test_reject_pending_or_unrelated_default(self):
        with self.assertRaises(ValueError): mac_grub.default_entry('GRUB_DEFAULT="'+DEFAULT+'"', CFG, {'next_entry':'other'}, KERNEL, ROOT)
        with self.assertRaises(ValueError): mac_grub.default_entry('GRUB_DEFAULT=other', CFG, {}, KERNEL, ROOT)
        cfg = CFG.replace('set default="'+DEFAULT+'"', 'set default="other"')
        with self.assertRaises(ValueError): mac_grub.default_entry('GRUB_DEFAULT=other', cfg, {}, KERNEL, ROOT)

if __name__ == '__main__': unittest.main()
