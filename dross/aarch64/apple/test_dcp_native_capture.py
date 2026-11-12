"""Exercise the actual native adapter with fake transports only. Never opens a port."""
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
import types
import unittest
from unittest import mock

import dcp_native_capture as m
from test_dcp_handoff import fixture, boot, BASE, RAM


def config():
    return {'normal_ram':RAM,'deadline_seconds':20,'port':'/dev/FAKE_PRIVATE_PORT',
            'tools':'PRIVATE_TOOLS','source_identity':'a'*40,'session_receipt':'PRIVATE_RECEIPT'}


def verify(config,directory):
    return Path('/PRIVATE_FAKE_SOURCE')


class Fake:
    def __init__(self,mode='normal',events=None,clock=None):
        self.mode,self.events,self.clock=mode,events if events is not None else [],clock
        raw=fixture()
        if mode=='large':
            n=(m.handoff.MAX_TREE-len(raw)-36)&~3
            raw=struct.pack('<I',struct.unpack_from('<I',raw)[0]+1)+raw[4:8]+b'bulk'.ljust(32,b'\0')+struct.pack('<I',n)+bytes(n)+raw[8:]
            assert len(raw)==m.handoff.MAX_TREE
        if mode=='parse-fail':raw=raw.replace(b'Mac14,2',b'Bad14,2')
        self.adt=raw;self.ba=boot(raw)
        if mode=='bad-boot':
            b=bytearray(self.ba);struct.pack_into('<Q',b,96,1);self.ba=bytes(b)
        if mode=='unknown-revision':
            b=bytearray(self.ba);struct.pack_into('<H',b,0,4);self.ba=bytes(b)
        self.blocks={BASE:self.ba,BASE+0x4000:raw}
    def transport_nop(self):
        self.events.append('transport_nop')
        if self.mode=='feature-exception':raise RuntimeError('PRIVATE_TRANSPORT_FEATURE_EXCEPTION')
        if self.mode=='feature-slow':self.clock[0]+=4
    def nop(self):
        self.events.append('nop')
        if self.mode=='exception':raise RuntimeError('PRIVATE_EXCEPTION_SERIAL_CALIBRATION')
        if self.mode=='hang':time.sleep(30)
        if self.mode=='call-slow':self.clock[0]+=4
    def get_chipid(self):self.events.append('get_chipid');return 0 if self.mode=='wrong-chip' else 0x8112
    def get_bootargs(self):self.events.append('get_bootargs');return 0x231c00000 if self.mode=='mmio' else BASE
    def readmem(self,address,size):
        self.events.append(('read',address,size))
        for base,value in self.blocks.items():
            if base<=address and address+size<=base+len(value):
                data=value[address-base:address-base+size]
                return data[:-1] if self.mode=='short' else data
        raise AssertionError('unplanned read')
    def close(self):self.events.append('close')


def fake_worker(path,mode):
    print('PRIVATE_CHILD_STDOUT',flush=True)
    os.write(2,b'PRIVATE_CHILD_STDERR\n')
    def noisy_verify(config,directory):
        print('PRIVATE_IMPORT_DIAGNOSTIC',flush=True)
        return verify(config,directory)
    return m.worker_main(path,lambda source,port:Fake(mode),noisy_verify)


class Adapter(unittest.TestCase):
    def test_exact_operations_and_bounds(self):
        for mode in ['normal','large']:
            with tempfile.TemporaryDirectory() as tmp:
                tmp=Path(tmp);events=[];fake=Fake(mode,events)
                result=m.capture(config(),tmp,lambda source,port:fake,verify)
                self.assertFalse(result['ownership_open']);self.assertFalse(result['fdt_supplied'])
                self.assertEqual(events[:4],['transport_nop','nop','get_chipid','get_bootargs']);self.assertEqual(events[-1],'close')
                reads=[x for x in events if isinstance(x,tuple)]
                self.assertEqual(reads[0],('read',BASE,2))
                self.assertLessEqual(len(reads),m.MAX_READS);self.assertLessEqual(sum(r[2] for r in reads),m.MAX_BYTES)
                self.assertTrue(all(0<r[2]<=65536 for r in reads))
                if mode=='large':self.assertEqual(len(reads),67);self.assertEqual(sum(r[2] for r in reads),m.MAX_BYTES)
                allowed=[(BASE,len(fake.ba)),(BASE+0x4000,len(fake.adt))]
                self.assertTrue(all(any(a<=r[1] and r[1]+r[2]<=a+n for a,n in allowed) for r in reads))
                self.assertEqual((tmp/'adt.bin').read_bytes(),fake.adt)
                self.assertEqual((tmp/'bootargs.bin').read_bytes(),fake.ba)
                self.assertTrue(all(p.stat().st_mode&0o777==0o600 for p in tmp.iterdir()))

    def test_invalid_addresses_chip_header_and_schedule_stop(self):
        for mode,metadata_count in [('mmio',3),('wrong-chip',2),('bad-boot',3),('short',3),('unknown-revision',3)]:
            with tempfile.TemporaryDirectory() as tmp:
                events=[];fake=Fake(mode,events)
                with self.assertRaises(m.handoff.Invalid):m.capture(config(),Path(tmp),lambda s,p:fake,verify)
                self.assertEqual(len([x for x in events if isinstance(x,str) and x not in ['close','transport_nop']]),metadata_count)
                reads=[x for x in events if isinstance(x,tuple)]
                self.assertLessEqual(len(reads),2 if mode=='bad-boot' else 1 if mode in ['short','unknown-revision'] else 0)
                if mode=='short':self.assertEqual((Path(tmp)/'revision-header.bin').stat().st_size,1)
        with tempfile.TemporaryDirectory() as tmp:
            events=[];fake=Fake(events=events)
            def wrong(reader,address,revision,ranges):reader(address+8,m.handoff.BOOT_SIZES[revision])
            with mock.patch.object(m.handoff,'capture_normal_ram',wrong):
                with self.assertRaises(m.handoff.Invalid):m.capture(config(),Path(tmp),lambda s,p:fake,verify)
            self.assertEqual(len([x for x in events if isinstance(x,tuple)]),1)

    def test_feature_handshake_failure_stops_before_proxy_or_ram(self):
        for mode in ['feature-exception','feature-slow']:
            with tempfile.TemporaryDirectory() as tmp:
                events=[];clock=[0.0];fake=Fake(mode,events,clock)
                with self.assertRaises((m.handoff.Invalid,RuntimeError)):
                    m.capture(config(),Path(tmp),lambda s,p:fake,verify,lambda:clock[0])
                self.assertEqual(events,['transport_nop','close'])
                self.assertFalse((Path(tmp)/'revision-header.bin').exists())
                journal=(Path(tmp)/'operations.jsonl').read_text()
                self.assertIn('feature-nop',journal)
                self.assertNotIn('metadata_operation',journal)

    def test_raw_retained_after_semantic_parse_failure(self):
        with tempfile.TemporaryDirectory() as tmp:
            tmp=Path(tmp);fake=Fake('parse-fail')
            with self.assertRaises(m.handoff.Invalid):m.capture(config(),tmp,lambda s,p:fake,verify)
            self.assertEqual((tmp/'adt.bin').read_bytes(),fake.adt)
            self.assertEqual((tmp/'adt-repeat.bin').read_bytes(),fake.adt)
            self.assertEqual((tmp/'bootargs.bin').read_bytes(),fake.ba)
            self.assertIn(b'PRIVATE_SERIAL',fake.adt)
            self.assertFalse((tmp/'descriptor.json').exists())

    def test_deadlines_stop_further_calls(self):
        with tempfile.TemporaryDirectory() as tmp:
            clock=[0.0];events=[];fake=Fake('call-slow',events,clock)
            with self.assertRaises(m.handoff.Invalid):m.capture(config(),Path(tmp),lambda s,p:fake,verify,lambda:clock[0])
            self.assertEqual(events,['transport_nop','nop','close'])
        with tempfile.TemporaryDirectory() as tmp:
            clock=[0.0];opened=[]
            def slow_verify(c,d):clock[0]=21;return Path('/fake')
            with self.assertRaises(m.handoff.Invalid):m.capture(config(),Path(tmp),lambda s,p:opened.append(True),slow_verify,lambda:clock[0])
            self.assertEqual(opened,[])
        started=time.monotonic()
        with self.assertRaises(m.CallTimeout):m.TimedCalls(time.monotonic()+10).invoke(lambda:time.sleep(4))
        self.assertLess(time.monotonic()-started,3.8)

    def test_supervisor_redaction_failure_and_kill(self):
        for mode,status in [('normal','complete'),('parse-fail','rejected'),('exception','rejected'),('hang','timed-out')]:
            with tempfile.TemporaryDirectory() as tmp:
                out=Path(tmp)/'capture';c=config();c['deadline_seconds']=0.6 if mode=='hang' else 10
                command=lambda path:[sys.executable,'-B',str(Path(__file__).resolve()),'--fake-worker',str(path),mode]
                start=time.monotonic();result=m.supervise(c,out,command)
                self.assertEqual(result['capture'],status)
                self.assertNotIn('PRIVATE_',json.dumps(result))
                log=(out/'transport.log').read_text()
                self.assertIn('PRIVATE_CHILD_STDOUT',log);self.assertIn('PRIVATE_CHILD_STDERR',log)
                self.assertIn('PRIVATE_IMPORT_DIAGNOSTIC',log)
                if mode=='exception':self.assertIn('PRIVATE_EXCEPTION',log)
                if mode=='parse-fail':self.assertTrue((out/'adt.bin').is_file())
                if mode=='hang':self.assertLess(time.monotonic()-start,2.5)
                self.assertEqual(out.stat().st_mode&0o777,0o700)
                self.assertTrue(all(p.stat().st_mode&0o777==0o600 for p in out.iterdir()))

    def test_supervisor_reaps_its_worker_on_interruption(self):
        with tempfile.TemporaryDirectory() as tmp:
            child=mock.Mock();child.pid=12345;child.wait.side_effect=[KeyboardInterrupt(),0];child.poll.return_value=None
            with mock.patch.object(m.subprocess,'Popen',return_value=child), mock.patch.object(m.os,'killpg') as kill:
                with self.assertRaises(KeyboardInterrupt):m.supervise(config(),Path(tmp)/'capture')
                kill.assert_called_once_with(12345,m.signal.SIGKILL)

    def test_production_constructor_flags_without_opening_port(self):
        events=[];iface=types.SimpleNamespace(dev=types.SimpleNamespace(),tty_enable=True,debug=True)
        def interface(port,**kwargs):events.append(('interface',port,kwargs));return iface
        def proxy(i,**kwargs):events.append(('proxy',kwargs));return object()
        fake_module=types.ModuleType('m1n1.proxy');fake_module.__file__='/fake/proxyclient/m1n1/proxy.py'
        fake_module.UartInterface=interface;fake_module.M1N1Proxy=proxy
        package=types.ModuleType('m1n1');package.proxy=fake_module
        with mock.patch.dict(sys.modules,{'m1n1':package,'m1n1.proxy':fake_module}):
            old=sys.path[:]
            try:m.NativeTransport(Path('/fake'),'/dev/FAKE')
            finally:sys.path[:]=old
        self.assertEqual(events,[('interface','/dev/FAKE',{'debug':False}),('proxy',{'debug':False})])
        self.assertFalse(iface.tty_enable);self.assertFalse(iface.debug)
        self.assertEqual(iface.dev.timeout,3);self.assertEqual(iface.dev.write_timeout,3)

    def test_cli_source_failure_is_private(self):
        with tempfile.TemporaryDirectory() as tmp:
            out=Path(tmp)/'private';stdout=io.StringIO();stderr=io.StringIO()
            with contextlib.redirect_stdout(stdout),contextlib.redirect_stderr(stderr):
                result=m.main(['--tools','/PRIVATE_MISSING_TOOLS','--port','/dev/FAKE',
                    '--normal-ram',f'{BASE:#x}:{RAM[0][1]:#x}','--source-identity','a'*40,
                    '--session-receipt','/PRIVATE_MISSING_RECEIPT','--private-out',str(out)])
            self.assertEqual(result,1);self.assertNotIn('PRIVATE_',stdout.getvalue()+stderr.getvalue())
            self.assertEqual(json.loads(stdout.getvalue())['capture'],'rejected')
            self.assertTrue((out/'transport.log').stat().st_size>0)
        with self.assertRaises(m.handoff.Invalid):m.public_receipt('complete',{'adt_internal_dcp_present':'PRIVATE_'})


if __name__=='__main__':
    if len(sys.argv)>1 and sys.argv[1]=='--fake-worker':raise SystemExit(fake_worker(Path(sys.argv[2]),sys.argv[3]))
    unittest.main()
