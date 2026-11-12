#!/usr/bin/env python3
"""Actual ANS adapter over injected transports/processes only; no serial device."""
import contextlib
import io
import json
import os
from pathlib import Path
import struct
import subprocess
import sys
import tempfile
import time
import unittest
from unittest import mock

import ans_native_capture as m
from test_dcp_native_capture import Fake, verify
from test_dcp_handoff import adt_node, boot, BASE


def config():
    return {'normal_ram':m.NORMAL_RAM,'deadline_seconds':20,'port':'/dev/PRIVATE_FAKE_PORT',
            'tools':'PRIVATE_TOOLS','source_identity':'a'*40,'session_receipt':'PRIVATE_RECEIPT'}


class AnsFake(Fake):
    def __init__(self,mode='normal',events=None,clock=None):
        super().__init__(mode,events,clock)
        if mode not in ['normal','parse-fail','changed','outside-adt']:
            return
        ans=adt_node('ans',[('reg',struct.pack('<QQ',0x7bcc0000,0x40000)),
                            ('calibration',b'PRIVATE_CALIBRATION')])
        sart=adt_node('sart-ans',[('reg',struct.pack('<QQ',0x7bc50000,0x10000))])
        arm=adt_node('arm-io',children=[ans,sart])
        chosen=adt_node('chosen',[('serial-number',b'PRIVATE_SERIAL'),('mac-address',b'PRIVATE_MAC')])
        self.adt=adt_node('device-tree',[('model',b'Mac14,2\0'),('target-type',b'J413\0')],[arm,chosen])
        if mode=='parse-fail':self.adt=self.adt.replace(b'Mac14,2',b'Bad14,2')
        self.ba=boot(self.adt)
        if mode=='outside-adt':
            b=bytearray(self.ba);struct.pack_into('<QI',b,96,0xfffffe0000000000+(24<<30),len(self.adt));self.ba=bytes(b)
        self.blocks={BASE:self.ba,BASE+0x4000:self.adt}
    def readmem(self,address,size):
        raw=super().readmem(address,size)
        if self.mode=='changed' and address==BASE+0x4000 and len([e for e in self.events if isinstance(e,tuple) and e[1]==address])>1:
            return bytes([raw[0]^1])+raw[1:]
        return raw


def fake_worker(path,mode):
    print('PRIVATE_CHILD_STDOUT',flush=True);os.write(2,b'PRIVATE_CHILD_STDERR\n')
    def noisy_verify(c,d):
        print('PRIVATE_SOURCE_IMPORT',flush=True);return verify(c,d)
    return m.worker_main(path,lambda s,p:AnsFake(mode),noisy_verify)


class Collector(unittest.TestCase):
    def test_shared_handshake_and_checked_pointer_before_any_ram_read(self):
        with tempfile.TemporaryDirectory() as tmp:
            events=[];fake=AnsFake(events=events)
            result=m.capture(config(),Path(tmp),lambda s,p:fake,verify)
            self.assertEqual(events[:4],['transport_nop','nop','get_chipid','get_bootargs'])
            self.assertEqual(events[4],('read',BASE,2));self.assertEqual(events[-1],'close')
            reads=[e for e in events if isinstance(e,tuple)]
            self.assertEqual([(e[1],e[2]) for e in reads],[(BASE,2),(BASE,len(fake.ba)),(BASE+0x4000,len(fake.adt)),(BASE,len(fake.ba)),(BASE+0x4000,len(fake.adt))])
            self.assertTrue(result['adt_ans_present']);self.assertTrue(result['adt_sart_present'])
            self.assertFalse(result['ownership_open']);self.assertFalse(result['fdt_supplied'])
            self.assertNotIn('PRIVATE_',json.dumps(result))
            self.assertIn(b'PRIVATE_SERIAL',(Path(tmp)/'adt.bin').read_bytes())
            self.assertTrue(all(p.stat().st_mode&0o777==0o600 for p in Path(tmp).iterdir()))
            descriptor=json.loads((Path(tmp)/'descriptor.json').read_text())['descriptor']
            self.assertNotIn('PRIVATE_',json.dumps(descriptor))
            self.assertEqual(descriptor['selected_adt_nodes']['/arm-io/ans']['parent_space_registers'],[[0x7bcc0000,0x40000]])

    def test_no_fdt_mode_or_widened_ram_envelope(self):
        for key,value in [('prepared_fdt_address',BASE),('final_fdt_address',BASE),('normal_ram',[(BASE,25<<30)])]:
            c=config();c[key]=value;opened=[]
            with tempfile.TemporaryDirectory() as tmp:
                with self.assertRaises(m.handoff.Invalid):m.capture(c,Path(tmp),lambda s,p:opened.append(True),verify)
            self.assertEqual(opened,[])

    def test_invalid_pointer_and_header_stop_before_following_data(self):
        for mode,maximum in [('mmio',0),('wrong-chip',0),('unknown-revision',1),('short',1),('outside-adt',2)]:
            with tempfile.TemporaryDirectory() as tmp:
                fake=AnsFake(mode)
                with self.assertRaises(m.handoff.Invalid):m.capture(config(),Path(tmp),lambda s,p:fake,verify)
                self.assertLessEqual(len([e for e in fake.events if isinstance(e,tuple)]),maximum)
                self.assertEqual(fake.events[-1],'close')
        for pointer in [-1,True,BASE+(24<<30),0xffffffffffffffff]:
            with tempfile.TemporaryDirectory() as tmp:
                fake=AnsFake();fake.get_bootargs=lambda:pointer
                with self.assertRaises(m.handoff.Invalid):m.capture(config(),Path(tmp),lambda s,p:fake,verify)
                self.assertFalse(any(isinstance(e,tuple) for e in fake.events))

    def test_feature_failure_or_deadline_permits_no_proxy_or_memory(self):
        for mode in ['feature-exception','feature-slow']:
            with tempfile.TemporaryDirectory() as tmp:
                clock=[0.0];fake=AnsFake(mode,clock=clock)
                with self.assertRaises((RuntimeError,m.handoff.Invalid)):
                    m.capture(config(),Path(tmp),lambda s,p:fake,verify,lambda:clock[0])
                self.assertEqual(fake.events,['transport_nop','close'])

    def test_stability_and_semantic_failures_preserve_private_raw(self):
        for mode in ['changed','parse-fail']:
            with tempfile.TemporaryDirectory() as tmp:
                fake=AnsFake(mode)
                with self.assertRaises(m.handoff.Invalid):m.capture(config(),Path(tmp),lambda s,p:fake,verify)
                self.assertEqual((Path(tmp)/'adt.bin').read_bytes(),fake.adt)
                self.assertFalse((Path(tmp)/'descriptor.json').exists())

    def test_supervisor_uses_ans_worker_private_streams_and_process_deadline(self):
        for mode,status in [('normal','complete'),('parse-fail','rejected'),('exception','rejected'),('hang','timed-out')]:
            with tempfile.TemporaryDirectory() as tmp:
                out=Path(tmp)/'private';c=config();c['deadline_seconds']=0.5 if mode=='hang' else 10
                command=lambda path:[sys.executable,'-B',str(Path(__file__).resolve()),'--fake-worker',str(path),mode]
                started=time.monotonic()
                result=m.common.supervise(c,out,command,worker_module='ans_native_capture',receipt_hook=m.public_receipt)
                self.assertEqual(result['capture'],status);self.assertNotIn('PRIVATE_',json.dumps(result))
                self.assertEqual(result['fdt_stage'],'not-captured');self.assertFalse(result['ownership_open'])
                log=(out/'transport.log').read_text()
                for token in ['PRIVATE_CHILD_STDOUT','PRIVATE_CHILD_STDERR','PRIVATE_SOURCE_IMPORT']:self.assertIn(token,log)
                self.assertEqual(out.stat().st_mode&0o777,0o700)
                self.assertTrue(all(p.stat().st_mode&0o777==0o600 for p in out.iterdir()))
                if mode=='hang':self.assertLess(time.monotonic()-started,2.5)
        with tempfile.TemporaryDirectory() as tmp:
            # Production subprocess import/ANS worker path; source verification fails before opening serial.
            stdout=io.StringIO();stderr=io.StringIO()
            with contextlib.redirect_stdout(stdout),contextlib.redirect_stderr(stderr):
                status=m.main(['--tools','/PRIVATE_MISSING_TOOLS','--port','/dev/PRIVATE_FAKE',
                               '--source-identity','a'*40,'--session-receipt','/PRIVATE_RECEIPT',
                               '--private-out',str(Path(tmp)/'private')])
            self.assertEqual(status,1);self.assertNotIn('PRIVATE_',stdout.getvalue()+stderr.getvalue())
            self.assertIn('ans_native_capture', (Path(tmp)/'private/transport.log').read_text())

    def test_receipt_rejects_nonboolean_or_fdt_authority(self):
        for bad in [{'adt_ans_present':'PRIVATE_SERIAL','adt_sart_present':True},
                    {'adt_ans_present':True,'adt_sart_present':True,'ownership_open':True,'fdt_supplied':False},
                    {'adt_ans_present':True,'adt_sart_present':True,'ownership_open':False,'fdt_supplied':True}]:
            with self.assertRaises(m.handoff.Invalid):m.public_receipt('complete',bad)

if __name__=='__main__':
    if len(sys.argv)>1 and sys.argv[1]=='--fake-worker':raise SystemExit(fake_worker(Path(sys.argv[2]),sys.argv[3]))
    unittest.main()
