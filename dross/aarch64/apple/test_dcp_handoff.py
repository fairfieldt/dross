"""Synthetic normal-RAM fixtures only; no proxy or device modules."""
import importlib.util
import json
import os
from pathlib import Path
import struct
import subprocess
import sys
import tempfile
import unittest

PATH = Path(__file__).with_name('dcp_handoff.py')
spec = importlib.util.spec_from_file_location('dcp_handoff', PATH)
m = importlib.util.module_from_spec(spec)
spec.loader.exec_module(m)
ROOT = PATH.resolve().parents[3]
BASE = 0x800000000
RAM = [(BASE, 0x10000000)]


def adt_node(name, props=(), children=()):
    props = [('name', name.encode() + b'\0'), *props]
    out = bytearray(struct.pack('<II', len(props), len(children)))
    for key, value in props:
        out += key.encode().ljust(32, b'\0') + struct.pack('<I', len(value)) + value
        out += bytes(-len(out) % 4)
    return bytes(out) + b''.join(children)


def fixture(firmware=b'iBoot-8422.141.2\0', system_firmware=None):
    nub = adt_node('iop-dcp-nub', [('segment-ranges', struct.pack('<QQQII', BASE+0x100000, 0x8000000000, 0, 0x4000, 0))])
    dcp = adt_node('dcp', [('reg', struct.pack('<QQ', 0x231c00000, 0x4000)), ('calibration', b'PRIVATE_CALIBRATION')], [nub])
    arm = adt_node('arm-io', children=[dcp, adt_node('dcpext')])
    maps = adt_node('carveout-memory-map', [('region-id-49', struct.pack('<QQ', BASE+0x100000, 0x4000))])
    chosen_props=[('firmware-version', firmware), ('serial-number', b'PRIVATE_SERIAL'), ('mac-address', b'PRIVATE_MAC')]
    if system_firmware is not None:chosen_props.append(('system-firmware-version',system_firmware))
    chosen = adt_node('chosen',chosen_props,[maps])
    return adt_node('device-tree', [('model', b'Mac14,2\0'), ('target-type', b'J413\0')], [arm,chosen])


def allocation_fixture(structural_size=374804, padding=2028):
    # Synthetic fixture matching the reported structural/allocation lengths;
    # no native metadata is used. One counted root blob fills the tree.
    raw=fixture();size=structural_size-len(raw)-36
    assert size>=0 and size%4==0
    prop=b'allocation-fixture'.ljust(32,b'\0')+struct.pack('<I',size)+bytes(size)
    tree=struct.pack('<I',struct.unpack_from('<I',raw)[0]+1)+raw[4:8]+prop+raw[8:]
    assert len(tree)==structural_size
    return tree+bytes(padding)


def boot(raw_adt, revision=3):
    raw = bytearray(m.BOOT_SIZES[revision])
    struct.pack_into('<HH', raw, 0, revision, 2)
    virt = 0xfffffe0000000000
    struct.pack_into('<4Q', raw, 8, virt, BASE, RAM[0][1], BASE+0x200000)
    struct.pack_into('<6Q', raw, 40, BASE+0x300000, 1, 10240, 2560, 1600, 30)
    struct.pack_into('<QI', raw, 96, virt+0x4000, len(raw_adt))
    raw[108:108+len(b'PRIVATE_CMDLINE')] = b'PRIVATE_CMDLINE'
    struct.pack_into('<Q', raw, len(raw)-8, RAM[0][1])
    return bytes(raw)


def fdt(internal=False):
    spec = importlib.util.spec_from_file_location('fixture_fdt', PATH.resolve().parents[2] / 'phone/fdt.py')
    f = importlib.util.module_from_spec(spec); spec.loader.exec_module(f)
    root = f.Node('')
    chosen = f.Node('chosen'); chosen.props['serial-number'] = b'PRIVATE_SERIAL\0';root.children.append(chosen)
    if internal:
        n = f.Node('dcp@231c00000');n.props['compatible']=b'apple,t8112-dcp\0apple,dcp\0'
        n.props['apple,firmware-version']=struct.pack('>III',13,5,0)
        n.props['apple,firmware-compat']=struct.pack('>III',13,5,0);root.children.append(n)
    return f.Fdt(root).pack()


class Handoff(unittest.TestCase):
    def test_boot_all_revisions(self):
        adt=fixture()
        for rev in m.BOOT_SIZES:
            b=m.boot_metadata(boot(adt,rev),rev,m.ram_ranges(RAM))
            self.assertEqual(b['adt'],[BASE+0x4000,len(adt)])
            self.assertTrue(b['framebuffer']['bounded_in_ram'])
            self.assertEqual(b['version'],2)
            for raw in [boot(adt,rev)[:-1],boot(adt,rev)+b'\0']:
                with self.assertRaises(m.Invalid): m.boot_metadata(raw,rev,m.ram_ranges(RAM))

    def test_tree_distinction_and_privacy(self):
        adt=fixture();b=m.boot_metadata(boot(adt),3,m.ram_ranges(RAM))
        for raw,expected in [(None,False),(fdt(),False),(fdt(True),True)]:
            d=m.describe(b,adt,raw)
            self.assertTrue(d['adt_internal_dcp_present'])
            self.assertEqual(d['fdt_internal_dcp_present'],expected)
            self.assertFalse(d['ownership_open']);self.assertFalse(d['fdt_resources_resolved'])
            self.assertEqual(d['fdt_stage'],'unattested')
            self.assertEqual(d['carveouts'][0]['region_id'],49)
            self.assertEqual(len(d['segments']),1)
            public=json.dumps(m.receipt(d))
            self.assertNotIn('PRIVATE_',public);self.assertNotIn('sha256',public)
            self.assertNotIn('PRIVATE_',json.dumps(d))

    def test_adt_malformed_and_bounds(self):
        adt=fixture()
        for i in range(len(adt)):
            with self.assertRaises(m.Invalid): m.parse_adt(adt[:i])
        for raw in [adt+b'\1',b'\xff'*8,adt_node('x',[('name',b'x\0')])]:
            with self.assertRaises(m.Invalid):m.parse_adt(raw)
        deep=adt_node('end')
        for _ in range(34):deep=adt_node('x',children=[deep])
        with self.assertRaises(m.Invalid):m.parse_adt(deep)
        b=m.boot_metadata(boot(adt),3,m.ram_ranges(RAM))
        for raw in [b'',b'\0'*40,fdt()[:-1]]:
            with self.assertRaises(m.Invalid):m.describe(b,adt,raw)
        bad=bytearray(boot(adt));struct.pack_into('<Q',bad,96,0xffffffffffffffff)
        with self.assertRaises(m.Invalid):m.boot_metadata(bad,3,m.ram_ranges(RAM))
        with self.assertRaises(m.Invalid):m.ram_ranges([(BASE,0x100),(BASE,0x100)])

    def test_zero_allocation_suffix_only_after_complete_tree(self):
        tree=fixture();expected=m.parse_adt(tree)
        for size in [1,3,2028,m.MAX_TREE-len(tree)]:
            self.assertEqual(m.parse_adt(tree+bytes(size)),expected)
        large=allocation_fixture()
        self.assertEqual(len(large),376832)
        b=m.boot_metadata(boot(large,2),2,m.ram_ranges(RAM))
        descriptor=m.describe(b,large)
        self.assertTrue(descriptor['adt_internal_dcp_present'])
        self.assertFalse(descriptor['ownership_open'])
        self.assertEqual(descriptor['boot']['adt'][1],376832)
        for offset in [0,1,1014,2027]:
            bad=bytearray(tree+bytes(2028));bad[len(tree)+offset]=1
            with self.assertRaises(m.Invalid):m.parse_adt(bad)
        # A complete second tree is not allocation padding. Existing duplicate,
        # malformed and every-prefix truncation tests also remain in force.
        for tail in [tree,adt_node('second'),b'\0'*7+b'\xff']:
            with self.assertRaises(m.Invalid):m.parse_adt(tree+tail)
        with self.assertRaises(m.Invalid):m.parse_adt(tree+bytes(m.MAX_TREE-len(tree)+1))
        # Truncate the counted filler payload, before its declared end. Padding
        # acceptance must not manufacture an otherwise incomplete tree.
        with self.assertRaises(m.Invalid):m.parse_adt(large[:100])

    def test_os_firmware_cstring_padding_unknown_and_malformed(self):
        known=b'iBoot-8422.141.2\0';expected=known[:-1]
        for value in [known,known.ljust(256,b'\0')]:
            self.assertTrue(m.firmware_cstring_exact(value,expected))
            raw=fixture(value,b'unknown-system\0')
            d=m.describe(m.boot_metadata(boot(raw),3,m.ram_ranges(RAM)),raw)
            self.assertTrue(d['adt_os_13_5_exact'])
            self.assertIn(value,raw)  # No normalization/replacement of retained raw data.
        for value in [None,b'unknown\0',b'unknown\0'.ljust(256,b'\0'),b'iBoot-8422.141.20\0',b'\0'*256]:
            self.assertFalse(m.firmware_cstring_exact(value,expected))
        raw=fixture(b'unknown-os\0',known.ljust(256,b'\0'))
        self.assertFalse(m.describe(m.boot_metadata(boot(raw),3,m.ram_ranges(RAM)),raw)['adt_os_13_5_exact'])
        for value in [b'',expected,known+b'X',known+b'X\0',known.ljust(257,b'\0')]:
            with self.assertRaises(m.Invalid):m.firmware_cstring_exact(value,expected)
            raw=fixture(value)
            with self.assertRaises(m.Invalid):m.describe(m.boot_metadata(boot(raw),3,m.ram_ranges(RAM)),raw)

    def test_reserved_extents_are_validated_without_payload_reads(self):
        original=fixture()
        bad=original.replace(struct.pack('<QQ',BASE+0x100000,0x4000),struct.pack('<QQ',0x231c00000,0x4000))
        with self.assertRaises(m.Invalid):
            m.describe(m.boot_metadata(boot(bad),3,m.ram_ranges(RAM)),bad)
        bad=original.replace(struct.pack('<QQQII',BASE+0x100000,0x8000000000,0,0x4000,0),
                             struct.pack('<QQQII',BASE+0x100000,0x8000000000,0,0,0))
        with self.assertRaises(m.Invalid):
            m.describe(m.boot_metadata(boot(bad),3,m.ram_ranges(RAM)),bad)
        for address,size in [(0,0),((1<<64)-1,2),(-1,1)]:
            with self.assertRaises(m.Invalid):m.extent(address,size)
        raw=bytearray(boot(original));struct.pack_into('<Q',raw,len(raw)-8,0x20000000)
        with self.assertRaises(m.Invalid):m.boot_metadata(raw,3,m.ram_ranges(RAM))

    def test_capture_only_metadata_reads(self):
        adt=fixture();ba=boot(adt);dt=fdt(True)
        blocks={BASE:ba,BASE+0x4000:adt,BASE+0x8000:dt};calls=[]
        def read(addr,size):
            calls.append((addr,size));return blocks[addr][:size]
        result=m.capture_normal_ram(read,BASE,3,RAM,BASE+0x8000)
        self.assertTrue(result['descriptor']['fdt_internal_dcp_present'])
        self.assertEqual(calls,[(BASE,1152),(BASE+0x4000,len(adt)),(BASE+0x8000,40),
            (BASE+0x8000,len(dt)),(BASE+0x8000,len(dt)),(BASE,1152),(BASE+0x4000,len(adt))])
        calls.clear()
        for addr,rev in [(0x231c00000,3),(BASE,4)]:
            with self.assertRaises(m.Invalid):m.capture_normal_ram(read,addr,rev,RAM)
        self.assertEqual(calls,[])
        with self.assertRaises(m.Invalid):m.capture_normal_ram(lambda a,n:b'',BASE,3,RAM)
        with self.assertRaises(m.Invalid):m.capture_normal_ram(lambda a,n:n,BASE,3,RAM)
        count=0
        def changing(addr,size):
            nonlocal count
            count+=1
            data=blocks[addr][:size]
            return data if count<3 else bytes(len(data))
        with self.assertRaises(m.Invalid):m.capture_normal_ram(changing,BASE,3,RAM)

    def test_cli_private_permissions_and_redacted_error(self):
        with tempfile.TemporaryDirectory() as tmp:
            tmp=Path(tmp);adt=fixture();(tmp/'ba').write_bytes(boot(adt));(tmp/'adt').write_bytes(adt)
            command=[sys.executable,str(PATH),'--bootargs',str(tmp/'ba'),'--adt',str(tmp/'adt'),
                '--revision','3','--normal-ram',f'{BASE:#x}:{RAM[0][1]:#x}','--private-out',str(tmp/'private')]
            p=subprocess.run(command,capture_output=True,text=True)
            self.assertEqual(p.returncode,0,p.stderr);self.assertNotIn('PRIVATE_',p.stdout+p.stderr)
            self.assertFalse(json.loads(p.stdout)['ownership_open'])
            self.assertEqual(os.stat(tmp/'private').st_mode&0o777,0o700)
            for path in (tmp/'private').iterdir():self.assertEqual(path.stat().st_mode&0o777,0o600)
            p=subprocess.run(command,capture_output=True,text=True)
            self.assertEqual(p.returncode,1);self.assertNotIn(str(tmp),p.stderr)
            self.assertNotIn('PRIVATE_',p.stdout+p.stderr)


if __name__ == '__main__':unittest.main()
