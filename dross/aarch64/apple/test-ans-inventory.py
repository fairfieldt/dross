#!/usr/bin/env python3
"""CPU-only bounds tests; importing collector never opens a serial connection."""
import ast
import importlib.util
from pathlib import Path
import struct
import unittest
SOURCE=Path(__file__).with_name('ans-inventory.py')
spec=importlib.util.spec_from_file_location('ans_inventory',SOURCE)
collector=importlib.util.module_from_spec(spec);spec.loader.exec_module(collector)
class Bounds(unittest.TestCase):
    def test_captured_j413_ram_boundaries(self):
        # gpu-inventory-2.json captured 24 GiB at 0x800000000, revision 2.
        base,size=0x800000000,24<<30
        self.assertTrue(collector.in_ram_span(base,size,base,size))
        for addr,count in [(base-1,1),(base+size,1),(base,0),(base,size+1),((1<<64)-8,16)]:
            self.assertFalse(collector.in_ram_span(addr,count,base,size))
    def test_bounded_fdt_header(self):
        base,size=0x800000000,24<<30
        def header(magic,count):return struct.pack('>II',magic,count)+bytes(32)
        self.assertEqual(collector.fdt_size(header(0xd00dfeed,40),base,base,size),40)
        for magic,count,at in [(0,40,base),(0xd00dfeed,39,base),(0xd00dfeed,(2<<20)+1,base),(0xd00dfeed,40,base+1),(0xd00dfeed,40,base+size-8)]:
            with self.assertRaises(ValueError):collector.fdt_size(header(magic,count),at,base,size)
    def test_proxy_operation_allowlist(self):
        calls={(n.func.value.id,n.func.attr) for n in ast.walk(ast.parse(SOURCE.read_text())) if isinstance(n,ast.Call) and isinstance(n.func,ast.Attribute) and isinstance(n.func.value,ast.Name) and n.func.value.id in ('proxy','interface')}
        self.assertEqual(calls,{('proxy','get_chipid'),('proxy','get_bootargs_rev'),('interface','readstruct'),('interface','readmem')})
if __name__=='__main__':unittest.main()
