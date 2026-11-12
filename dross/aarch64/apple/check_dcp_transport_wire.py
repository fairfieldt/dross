#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-or-later
"""Host wire regression using the hash-pinned actual m1n1 transport and fake RAM.

Uses a fake serial object, never serial.Serial or a device path. No setup,
ProxyUtils, target, ports, lease or hardware. Requires pinned Python deps.
"""
import argparse
import hashlib
import json
from pathlib import Path
import struct
import sys
import tempfile
import unittest

sys.dont_write_bytecode = True
import dcp_native_capture as adapter
import ans_native_capture as ans_adapter
from test_dcp_handoff import fixture, boot, BASE, RAM

SOURCE = None
PROXY = None


class Wire:
    """Target starts with checksum-disable state left by a prior host session.

    Every write requires the prior reply/data/sentinel fully drained. This
    deliberately disallows silently hiding stale end-sentinel bytes in a later
    reply's resynchronization loop. Normal transport replies stay checksummed.
    """
    def __init__(self, supported=1, corrupt_sentinel=False):
        self.supported = supported
        self.enabled = supported
        self.corrupt_sentinel = corrupt_sentinel
        self.rx = bytearray()
        self.commands = []
        self.adt = fixture()
        self.ba = boot(self.adt)
        self.interface = None
        self.closed = False

    def flushOutput(self):
        pass

    def flushInput(self):
        pass

    def close(self):
        self.closed = True

    def checksum(self, raw):
        return PROXY.UartInterface.checksum(None, raw)

    def reply(self, command, payload):
        frame = struct.pack('<Ii24s', command, 0, payload)
        self.rx.extend(frame + struct.pack('<I', self.checksum(frame)))

    def memory(self, address, size):
        for base, value in [(BASE,self.ba),(BASE+0x4000,self.adt)]:
            if base <= address and address+size <= base+len(value):
                return value[address-base:address-base+size]
        raise AssertionError('wire model rejected non-metadata RAM request')

    def write(self, raw):
        assert not self.closed
        assert not self.rx, 'previous data-end sentinel/reply was not drained'
        assert self.interface.debug is False and self.interface.tty_enable is False
        assert self.timeout == 3 and self.write_timeout == 3
        assert len(raw) == 64
        assert struct.unpack_from('<I',raw,60)[0] == self.checksum(raw[:60])
        command, = struct.unpack_from('<I',raw)
        payload = raw[4:60]
        if command == PROXY.UartInterface.REQ_NOP:
            features, = struct.unpack_from('<Q',payload)
            assert features == int(PROXY.Feature.get_all())
            self.enabled = features & self.supported
            self.commands.append(('transport-nop', self.enabled))
            self.reply(command,struct.pack('<QQQ',self.enabled,0,0))
        elif command == PROXY.UartInterface.REQ_PROXY:
            opcode,*args = struct.unpack('<7Q',payload)
            assert args == [0]*6
            returns = {PROXY.M1N1Proxy.P_NOP:0, PROXY.M1N1Proxy.P_GET_CHIPID:0x8112,
                       PROXY.M1N1Proxy.P_GET_BOOTARGS:BASE}
            assert opcode in returns, 'non-admitted proxy operation'
            self.commands.append(('proxy',opcode))
            self.reply(command,struct.pack('<QqQ',opcode,0,returns[opcode]))
        elif command == PROXY.UartInterface.REQ_MEMREAD:
            address,size = struct.unpack_from('<QQ',payload)
            assert 0 < size <= adapter.CHUNK
            self.commands.append(('read',address,size))
            data = self.memory(address,size)
            checksum = PROXY.UartInterface.CHECKSUM_SENTINEL if self.enabled else self.checksum(data)
            self.reply(command,struct.pack('<I',checksum))
            self.rx.extend(data)
            if self.enabled:
                sentinel = PROXY.UartInterface.DATA_END_SENTINEL ^ int(self.corrupt_sentinel)
                self.rx.extend(struct.pack('<I',sentinel))
        else:
            raise AssertionError('non-admitted wire command')
        return len(raw)

    def read(self, size):
        assert self.rx, 'unexpected wire read'
        # Fragment frames/data to exercise real readfull(), not a packet shortcut.
        n = min(size,len(self.rx),7)
        value = bytes(self.rx[:n]); del self.rx[:n]
        return value


def transport(wire, stale=False):
    cls = adapter.NativeTransport
    if stale:
        class Stale(cls):
            # Negative control reproduces ef793: proxy NOP does not sync flags.
            def transport_nop(self):
                pass
        cls = Stale
    value = cls(SOURCE,wire)
    wire.interface = value.interface
    assert value.interface.enabled_features == 0
    return value


def config():
    return {'normal_ram':RAM,'deadline_seconds':20,'port':'not-a-device',
            'tools':'unused','source_identity':'synthetic','session_receipt':'unused'}


class Regression(unittest.TestCase):
    def test_stale_flags_reproduce_first_header_failure_and_pending_sentinel(self):
        wire = Wire()
        with tempfile.TemporaryDirectory() as tmp:
            tmp = Path(tmp)
            with self.assertRaises(PROXY.UartChecksumError):
                adapter.capture(config(),tmp,lambda source,port:transport(wire,stale=True),lambda c,d:SOURCE)
            self.assertEqual((tmp/'revision-header.bin').stat().st_size,0)
            self.assertFalse((tmp/'bootargs.bin').exists())
        self.assertEqual(wire.commands[:3],[('proxy',PROXY.M1N1Proxy.P_NOP),
                         ('proxy',PROXY.M1N1Proxy.P_GET_CHIPID),('proxy',PROXY.M1N1Proxy.P_GET_BOOTARGS)])
        self.assertEqual(wire.rx,struct.pack('<I',PROXY.UartInterface.DATA_END_SENTINEL))
        self.assertEqual(wire.commands[3],('read',BASE,2))

    def test_negotiation_drains_first_read_sentinel_before_next_proxy_command(self):
        wire = Wire()
        value = transport(wire)
        value.transport_nop()
        value.nop()
        self.assertEqual(value.get_chipid(),0x8112)
        self.assertEqual(value.get_bootargs(),BASE)
        self.assertEqual(value.readmem(BASE,2),wire.ba[:2])
        self.assertEqual(wire.rx,b'')
        # Following metadata RPC succeeds only after the end sentinel was drained.
        self.assertEqual(value.get_chipid(),0x8112)
        self.assertEqual(wire.rx,b'')
        self.assertEqual(value.interface.enabled_features,PROXY.Feature.DISABLE_DATA_CSUMS)
        self.assertEqual(wire.commands[0],('transport-nop',1))
        value.close()

    def test_actual_adapter_negotiates_and_captures_both_feature_modes(self):
        for supported in [0,1]:
            with self.subTest(supported=supported),tempfile.TemporaryDirectory() as tmp:
                wire = Wire(supported)
                result = adapter.capture(config(),Path(tmp),lambda source,port:transport(wire),lambda c,d:SOURCE)
                self.assertFalse(result['ownership_open'])
                self.assertFalse(result['fdt_supplied'])
                self.assertEqual(wire.commands[:4],[('transport-nop',supported),('proxy',PROXY.M1N1Proxy.P_NOP),
                                 ('proxy',PROXY.M1N1Proxy.P_GET_CHIPID),('proxy',PROXY.M1N1Proxy.P_GET_BOOTARGS)])
                self.assertEqual(wire.rx,b'')
                self.assertEqual((Path(tmp)/'adt.bin').read_bytes(),wire.adt)
                journal=[json.loads(x) for x in (Path(tmp)/'operations.jsonl').read_text().splitlines()]
                self.assertEqual(journal[0],{'transport_operation':'feature-nop'})

    def test_corrupt_data_end_sentinel_still_fails_closed(self):
        wire=Wire(corrupt_sentinel=True)
        with tempfile.TemporaryDirectory() as tmp:
            with self.assertRaises(PROXY.UartChecksumError):
                adapter.capture(config(),Path(tmp),lambda source,port:transport(wire),lambda c,d:SOURCE)
            self.assertEqual((Path(tmp)/'revision-header.bin').stat().st_size,0)
            self.assertFalse((Path(tmp)/'adt.bin').exists())

    def test_ans_adapter_uses_same_negotiated_wire_and_checked_header(self):
        for supported in [0,1]:
            with self.subTest(supported=supported),tempfile.TemporaryDirectory() as tmp:
                wire=Wire(supported)
                c=config();c['normal_ram']=ans_adapter.NORMAL_RAM
                result=ans_adapter.capture(c,Path(tmp),lambda s,p:transport(wire),lambda c,d:SOURCE)
                self.assertFalse(result['ownership_open']);self.assertFalse(result['fdt_supplied'])
                self.assertEqual(wire.commands[:4],[('transport-nop',supported),('proxy',PROXY.M1N1Proxy.P_NOP),
                                 ('proxy',PROXY.M1N1Proxy.P_GET_CHIPID),('proxy',PROXY.M1N1Proxy.P_GET_BOOTARGS)])
                self.assertEqual(wire.commands[4],('read',BASE,2))
                self.assertEqual(wire.rx,b'')
                self.assertEqual((Path(tmp)/'adt.bin').read_bytes(),wire.adt)
        wire=Wire(corrupt_sentinel=True)
        with tempfile.TemporaryDirectory() as tmp:
            c=config();c['normal_ram']=ans_adapter.NORMAL_RAM
            with self.assertRaises(PROXY.UartChecksumError):
                ans_adapter.capture(c,Path(tmp),lambda s,p:transport(wire),lambda c,d:SOURCE)
            self.assertEqual((Path(tmp)/'revision-header.bin').stat().st_size,0)
            self.assertFalse((Path(tmp)/'bootargs.bin').exists())


def main():
    global SOURCE,PROXY
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--m1n1',type=Path,required=True)
    args=parser.parse_args()
    SOURCE=args.m1n1.resolve()
    pins=json.loads(Path(__file__).with_name('dcp-handoff-sources.json').read_text())
    path=SOURCE/'proxyclient/m1n1/proxy.py'
    assert hashlib.sha256(path.read_bytes()).hexdigest()==pins['m1n1']['proxyclient/m1n1/proxy.py']
    sys.path.insert(0,str(SOURCE/'proxyclient'))
    import m1n1.proxy as module
    assert Path(module.__file__).resolve()==path
    PROXY=module
    suite=unittest.defaultTestLoader.loadTestsFromTestCase(Regression)
    result=unittest.TextTestRunner(verbosity=2).run(suite)
    assert 'm1n1.setup' not in sys.modules and 'm1n1.proxyutils' not in sys.modules
    return 0 if result.wasSuccessful() else 1


if __name__=='__main__':raise SystemExit(main())
