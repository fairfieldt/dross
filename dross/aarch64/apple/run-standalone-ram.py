#!/usr/bin/env python3
"""Root-owned RAM qualification: before/failure/after controls, then actual boot.bin.

Invoke under an already granted hallow controller lease. This file never requests
or changes a lease, installs, changes boot selection, or provisions private keys.
"""
import argparse
import json
import os
from pathlib import Path
import subprocess
import sys
import threading
import time
from m1n1_installed import installed_proxy
from ram_guard import admit,sha,timer,preserved,installed_matches,CASES


def cycle(io,case,phase,baseline,guard_sha):
    result={'case':case,'phase_observed':False,'installed_recovered':False,'native_boot_accepted':False}
    samples=[]
    try:
        armed=io.launch(case);result['arm']=armed
        previous=armed['timer'];start=armed['monotonic']
        while io.now()<start+90:
            if io.now()-start<5 or not io.ports_ready():io.pause();continue
            try:sample=io.snapshot(io.primary)
            except Exception as error:samples.append({'error':str(error)[:256]});io.pause();continue
            elapsed=io.now()-start;samples.append(dict(elapsed=elapsed,**sample))
            if installed_matches(baseline[io.primary],sample):
                if elapsed<55:raise RuntimeError('installed proxy returned before the unchanged 60s guard deadline')
                io.stop_capture()
                recovered={port:io.snapshot(port) for port in (io.primary,io.secondary)}
                if len({row['base'] for row in recovered.values()})!=1:raise RuntimeError('ports belong to different boot instances')
                if not all(installed_matches(baseline[port],recovered[port]) for port in recovered):raise RuntimeError('both installed proxies/NOP fingerprints must match')
                if phase is not None and not result['phase_observed']:raise RuntimeError('reset observed without required native failure-control phase')
                result.update(installed_recovered=True,recovery_seconds=elapsed,recovered=recovered)
                if phase is None and 'native_proxy_returned_phase' in result:raise RuntimeError('boot.bin returned to guarded proxy instead of automatic native handoff')
                return result
            if sample['guard_probe_sha256']==guard_sha:
                if not preserved(previous,sample['timer']):raise RuntimeError('guard cleared, changed or counter rewound during loader preparation/failure')
                previous=sample['timer']
                if phase is not None and sample['phase']==phase:result['phase_observed']=True
                if phase is None:result['native_proxy_returned_phase']=sample['phase']
            io.pause()
        raise RuntimeError('installed proxy/both ports/NOP recovery deadline exceeded')
    finally:
        io.stop_capture();result['samples']=samples;io.save_cycle(result)


class DeviceIO:
    def __init__(self,args,host,guard_sha,out):
        self.a=args;self.host=host;self.guard_sha=guard_sha;self.out=out
        self.primary=args.primary;self.secondary=args.secondary;self.current=None;self.stop=None;self.thread=None
        sys.path.insert(0,str(args.tools/'vendor/m1n1/proxyclient'))
        from m1n1.proxy import UartInterface,M1N1Proxy
        self.Interface=UartInterface;self.Proxy=M1N1Proxy
    def now(self):return time.monotonic()
    def pause(self):time.sleep(.5)
    def ports_ready(self):
        from serial.tools import list_ports
        rows={p.device:p for p in list_ports.comports()}
        return all(port in rows and rows[port].vid==0x1209 and rows[port].pid==0x316d and installed_proxy(rows[port].description) for port in (self.primary,self.secondary))
    def snapshot(self,port):
        # No setup/PMU/ProxyUtils import. NOP and narrowly selected read-only RAM/register observations.
        interface=self.Interface(port)
        try:
            interface.dev.timeout=1;interface.nop();proxy=self.Proxy(interface,debug=False);proxy.nop()
            if proxy.get_chipid()!=0x8112:raise ValueError('T8112 required')
            base=proxy.get_base();offset,size=self.host['dross_guard_code_offset'],self.host['dross_guard_code_size']
            probe=sha(interface.readmem(base+offset,size))
            item={'base':base,'nop':True,'code_sha256':sha(interface.readmem(base+0x20000,65536)),'guard_probe_sha256':probe,'timer':timer(proxy)}
            if probe==self.guard_sha:item['phase']=proxy.read64(base+self.host['dross_ram_phase_offset'])
            return item
        finally:interface.dev.close()
    def capture(self):
        import serial
        self.stop=threading.Event()
        def worker():
            with (self.current/'secondary-wire.bin').open('ab') as log:
                while not self.stop.is_set():
                    try:
                        with serial.Serial(self.secondary,115200,timeout=.1,exclusive=True) as port:
                            while not self.stop.is_set():
                                data=port.read(16384)
                                if data:log.write(data);log.flush()
                    except (OSError,serial.SerialException):self.stop.wait(.2)
        self.thread=threading.Thread(target=worker);self.thread.start()
    def stop_capture(self):
        if self.stop:self.stop.set();self.thread.join(timeout=3)
        if self.thread and self.thread.is_alive():raise RuntimeError('secondary observer did not stop; do not share the port')
        self.thread=self.stop=None
    def launch(self,case):
        self.current=self.out/case;self.current.mkdir();self.capture()
        name='boot.bin' if case=='boot' else case+'.bin';armed=self.current/'armed.json'
        command=[sys.executable,str(Path(__file__).with_name('ram_payload_client.py')),'--tools',str(self.a.tools),'--payload',str(self.a.packet/name),'--expected-sha',self.packet_manifest['files'][name]['sha256'],'--port',self.primary,'--armed',str(armed)]
        with (self.current/'chainload.log').open('wb') as log:
            try:status=subprocess.run(command,stdout=log,stderr=subprocess.STDOUT,timeout=240).returncode
            except subprocess.TimeoutExpired:status='host preparation/dispatch timeout'
        if not armed.exists():
            self.stop_capture();raise RuntimeError('no arm receipt: automatic native entry was not authorized; inspect chainload.log')
        receipt=json.loads(armed.read_text());receipt['host_status']=status
        # A dispatch error after arming never triggers retry, rearm or another command path.
        return receipt
    def save_cycle(self,result):
        (self.current/'cycle.json').write_text(json.dumps(result,indent=2)+'\n')


def main():
    p=argparse.ArgumentParser(description=__doc__)
    p.add_argument('--packet',type=Path,required=True);p.add_argument('--tools',type=Path,required=True)
    p.add_argument('--primary',required=True);p.add_argument('--secondary',required=True)
    p.add_argument('--ticket',type=int,required=True);p.add_argument('--out',type=Path,required=True)
    a=p.parse_args();a.tools=a.tools.resolve();a.packet=a.packet.resolve()
    if a.primary==a.secondary or a.ticket<1 or a.out.exists() or 'results' not in a.out.parts or 'target' in a.out.parts:raise ValueError('distinct verified ports, positive granted ticket and new persistent evidence required')
    manifest,host,guard_sha=admit(a.packet,a.tools)
    io=DeviceIO(a,host,guard_sha,a.out);io.packet_manifest=manifest
    if not io.ports_ready():raise ValueError('both installed proxy ports required')
    baseline={port:io.snapshot(port) for port in (a.primary,a.secondary)}
    if len({row['base'] for row in baseline.values()})!=1:raise ValueError('ports must belong to the same installed boot instance')
    if any(row['guard_probe_sha256']==guard_sha or row['timer']['control']!=0 for row in baseline.values()):raise ValueError('start from distinguishable installed m1n1 with disabled primary watchdog')
    os.umask(0o077);a.out.mkdir(parents=True)
    record={'packet':manifest,'granted_ticket':a.ticket,'baseline':baseline,'results':[],
            'native_boot_accepted':False,'scope':'RAM guard/transport observations. Wired logs require Root interpretation; recovery alone is not kernel/app/RTC acceptance.'}
    try:
        for case,phase in CASES:record['results'].append(cycle(io,case,phase,baseline,guard_sha))
        record['bounded_ram_sequence_completed']=True
    finally:
        io.stop_capture();(a.out/'run.json').write_text(json.dumps(record,indent=2)+'\n')

if __name__=='__main__':main()
