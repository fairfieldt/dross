#!/usr/bin/env python3
"""Synthetic analysis controls only: no native observations, builds or hardware."""
import hashlib
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
sys.dont_write_bytecode=True
sys.path.insert(0,str(Path(__file__).resolve().parent))
from observations import decode,receipt,normalize
import classify

BODY=b'URGENT_LOW_WINDOW_OBSERVED epoch=1 due=100 pc=0x1000 pstate=0x385 irq=101 action=102 readback=103 frozen=104 copies=1'
def framed(body=BODY,seq=41,usec=100):return f'6,{seq},{usec},-;'.encode()+body+b'\n'

class ObservationTests(unittest.TestCase):
    def reject(self,data):
        with self.assertRaises((ValueError,UnicodeError)):
            kind,records=decode(data);receipt(records)
    def test_raw_LF_and_CRLF(self):
        for suffix in [b'\n',b'\r\n']:
            kind,rows=decode(b'ordinary\n'+BODY+suffix);row,values=receipt(rows)
            self.assertEqual(kind,'raw');self.assertEqual(row['body'],BODY);self.assertEqual(values['epoch'],1)
    def test_kmsg_canonical_first_sequence_arbitrary(self):
        kind,rows=decode(framed(b'boot',40)+framed()+framed(b'init: done',42));row,v=receipt(rows)
        self.assertEqual(kind,'kmsg');self.assertEqual(row['header'],dict(level=6,seq=41,usec=100,flags='-'));self.assertEqual(row['body'],BODY)
    def test_nonmonotonic_record_clock_not_used_as_irq_clock(self):
        _,rows=decode(framed(b'boot',40,200)+framed(usec=100));self.assertEqual(receipt(rows)[1]['irq'],101)
    def test_duplicate_raw(self):self.reject((BODY+b'\n')*2)
    def test_duplicate_kmsg(self):self.reject(framed()+framed(seq=42))
    def test_replayed_sequence(self):self.reject(framed()+framed(b'other'))
    def test_gap_and_reorder(self):
        for seq in [40,43]:self.reject(framed()+framed(b'other',seq))
    def test_mixed_raw_and_kmsg(self):
        self.reject(framed()+b'raw diagnostic\n');self.reject(BODY+b'\n'+framed(b'other'))
    def test_wrong_level_flags_and_header(self):
        for data in [framed().replace(b'6,',b'5,',1),framed().replace(b',-;',b',c;'),framed().replace(b',-;',b',-,'),framed().replace(b'6,41,',b'6,041,'),framed().replace(b',100,',b',0100,'),framed().replace(b'6,41,',b'6,-1,'),framed().replace(b',100,',b',18446744073709551616,')]:self.reject(data)
    def test_incomplete_record(self):self.reject(framed()[:-1]);self.reject(BODY)
    def test_incomplete_unrelated_tail_is_not_filtered(self):
        self.reject(BODY+b"\npartial");self.reject(framed()+b"6,42,100,-;partial")
    def test_program_prefix(self):
        for body in [b'client: '+BODY,b'init: '+BODY]:self.reject(framed(body));self.reject(body+b'\n')
    def test_embedded_and_quoted_marker(self):
        for body in [b'x '+BODY,b'"'+BODY+b'"',BODY+b' suffix',BODY.replace(b' copies=1',b' copies=1 copies=2'),BODY.replace(b' due=100',b' due=100 junk=0')]:self.reject(framed(body));self.reject(body+b'\n')
    def test_good_plus_bad_marker_never_filtered(self):
        for body in [b'client: '+BODY,b'x '+BODY,BODY+b' corrupt']:
            self.reject(framed()+framed(body,42));self.reject(BODY+b'\n'+body+b'\n')
    def test_record_controls_and_unicode_separator(self):
        self.reject(framed(BODY+b'\0'));self.reject(framed().replace(b'\n',b'\r\n'));self.reject(b'other\xe2\x80\xa8'+BODY+b'\n')
    def test_noncanonical_receipt_numbers(self):
        for old,new in [(b'epoch=1',b'epoch=01'),(b'pc=0x1000',b'pc=0X1000'),(b'copies=1',b'copies=18446744073709551616')]:self.reject(framed(BODY.replace(old,new)))
    def test_normalization_preserves_all_bodies_and_headers(self):
        data=framed(b'boot',40)+framed()+framed(b'client: ordinary',42)
        output,proof=normalize(data,'kmsg');self.assertEqual(output,b'boot\n'+BODY+b'\nclient: ordinary\n');self.assertEqual(proof['input_sha256'],hashlib.sha256(data).hexdigest());self.assertEqual(proof['output_sha256'],hashlib.sha256(output).hexdigest());self.assertEqual([x['removed_header']['seq']for x in proof['transformations']],[40,41,42])
    def test_normalization_never_synthesizes(self):
        output,_=normalize(framed(b'ordinary control'),'kmsg');self.assertEqual(output,b'ordinary control\n')
        with self.assertRaises(ValueError):receipt(decode(output)[1])
        for data in [framed(b'client: '+BODY),framed()+framed(seq=42),framed()[:-1]]:
            with self.assertRaises(ValueError):normalize(data,'kmsg')
    def test_cli_preserves_raw_and_refuses_overwrite(self):
        with tempfile.TemporaryDirectory()as d:
            d=Path(d);source=d/'raw';out=d/'bodies';proof=d/'proof.json';data=framed();source.write_bytes(data);cmd=[sys.executable,'-B',str(Path(__file__).with_name('observations.py')),'--input',str(source),'--output',str(out),'--provenance',str(proof),'--format','kmsg']
            subprocess.run(cmd,check=True,capture_output=True);self.assertEqual(source.read_bytes(),data);self.assertEqual(out.read_bytes(),BODY+b'\n');self.assertNotEqual(subprocess.run(cmd,capture_output=True).returncode,0)
    def test_classifier_keeps_existing_ELF_and_PC_checks(self):
        with tempfile.TemporaryDirectory()as d:
            d=Path(d);elf=d/'kernel.elf';elf.write_bytes(b'synthetic ELF DROSS_APPLE_URGENT_LOW_QUALIFICATION_V1')
            audit=dict(normal_elf_sha256=hashlib.sha256(elf.read_bytes()).hexdigest(),pt_load_comparison={'all_PT_LOAD_equal':True},static_extraction_completed=True,full_function_union_no_fp_simd_sve_or_state=True,urgent_helper_union_no_indirect_or_unresolved_calls=True,stack={'normal_low_peak_extra_below_interrupted_sp':784,'scope_guard_bytes':784},guarded_scope_cfg=[{'function':'<dross::memory::Memory>::read','visited_pcs':['0x1000']},*({'function':'other'}for _ in range(6))],zero_stack_leaf_bodies={'memcpy':{'calls':[],'sp_changes':[],'address':'0x2000','instruction_count_full_function':2}})
            (d/'audit.json').write_text(json.dumps(audit));a=classify.classify(d,elf,BODY+b'\n');b=classify.classify(d,elf,framed());self.assertEqual(a['pc'],b['pc']);self.assertEqual(b['observation']['header']['seq'],41)
            with self.assertRaises(AssertionError):classify.classify(d,elf,framed(BODY.replace(b'pc=0x1000',b'pc=0x9999')))
            # The split backed-page copy and sparse-page zero-fill may both remain
            # open across a leaf. Only the former is evidence for this copy probe.
            scopes = audit['guarded_scope_cfg']
            scopes[0]['calls_under_open_f'] = ['memcpy']
            scopes.append(dict(function='<dross::memory::Memory>::read',
                               calls_under_open_f=['memset'], visited_pcs=['0x3000']))
            audit['stack'].update(normal_low_peak_extra_below_interrupted_sp=816, scope_guard_bytes=816)
            (d/'audit.json').write_text(json.dumps(audit))
            self.assertEqual(classify.classify(d,elf,framed())['pc'],0x1000)
            with self.assertRaises(AssertionError):
                classify.classify(d,elf,framed(BODY.replace(b'pc=0x1000',b'pc=0x3000')))
            audit['stack']['scope_guard_bytes'] = 784
            (d/'audit.json').write_text(json.dumps(audit))
            with self.assertRaises(AssertionError):
                classify.classify(d,elf,framed())
            elf.write_bytes(elf.read_bytes()+b'wrong')
            with self.assertRaises(AssertionError):classify.classify(d,elf,framed())
if __name__=='__main__':unittest.main()
