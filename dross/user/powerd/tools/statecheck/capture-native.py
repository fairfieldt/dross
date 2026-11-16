#!/usr/bin/env python3
"""Run only under the caller's granted hallow gpuq lease; retain actual evidence."""
import argparse,json,pathlib,re,subprocess,sys,threading,time
ROOT=pathlib.Path(__file__).resolve().parents[5]
sys.path.insert(0,str(ROOT/'dross/aarch64/apple'))
import hallow_host
def main():
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--ticket',type=int,required=True)
    parser.add_argument('--inputs',type=pathlib.Path,required=True,help='prepared power inputs under this checkout target/')
    parser.add_argument('--out',type=pathlib.Path,required=True,help='NEW persistent results directory outside target/')
    args=parser.parse_args()
    ticket=str(args.ticket);tools=ROOT/'target/apple-m2';inputs=args.inputs.resolve();out=args.out.resolve()
    if not inputs.is_relative_to(ROOT/'target') or not all((inputs/name).is_file()for name in ['kernel.Image','desktop.bundle','init.conf']):parser.error('provide prepared power inputs under this checkout target/')
    if 'results' not in out.parts or 'target' in out.parts or out.exists():parser.error('--out must be a NEW persistent results directory outside target/')
    credentials=pathlib.Path.home()/'.config/dross/apple-m2-20261110/aarch64'
    # The prepared conf pins its wired address; hallow_host reads it from there.
    target=hallow_host.names((inputs/'init.conf').read_text())[0]
    out.mkdir(parents=True,exist_ok=False)
    hardware=out/'hardware'
    command=['gpuq','--on','hallow','run',ticket,'--',str(tools/'venv/bin/python'),'-u',str(ROOT/'dross/aarch64/apple/run.py'),str(inputs/'kernel.Image'),'--initrd',str(inputs/'desktop.bundle'),'--tools',str(tools),'--ticket',ticket,'--runtime','0','--port','/dev/cu.usbmodemRP40JV9R5W1','--out',str(hardware)]
    process=subprocess.Popen(command,cwd=ROOT,stdout=subprocess.PIPE,stderr=subprocess.STDOUT,text=True)
    def capture():
        armed=None
        while process.poll() is None:
            log=hardware/'native.log'
            if log.exists():
                match=re.search(r'host-monotonic=([0-9.]+)',log.read_text(errors='replace'))
                if match:armed=float(match[1]);break
            time.sleep(.1)
        if armed is None:return
        for index,offset in enumerate([12,30,50],1):
            while process.poll() is None and time.monotonic()<armed+offset:time.sleep(.1)
            if process.poll() is not None:break
            ssh=['gpuq','--on','hallow','run',ticket,'--','ssh','-o','BatchMode=yes','-o','ConnectTimeout=6','-o','StrictHostKeyChecking=yes','-o','HostKeyAlias=hallow-m2-native','-o','UserKnownHostsFile='+str(credentials/'known_hosts'),'-i',str(credentials/'test-client'),'root@'+target,f'/usr/bin/kmsg /tmp/power-state-{index}.log && cat /tmp/power-state-{index}.log']
            start=time.monotonic()
            try:r=subprocess.run(ssh,stdout=subprocess.PIPE,stderr=subprocess.STDOUT,timeout=18);data=r.stdout;status=r.returncode
            except subprocess.TimeoutExpired as exc:data=(exc.stdout or b'')+b'\nHost capture timeout\n';status='timeout'
            (out/f'network-log-{index}.log').write_bytes(data)
            (out/f'network-log-{index}.json').write_text(json.dumps({'command':ssh,'status':status,'after_watchdog_seconds':start-armed,'elapsed_seconds':time.monotonic()-start,'bytes':len(data)},indent=2)+'\n')
            print(f'Network evidence {index}: status={status}',flush=True)
    worker=threading.Thread(target=capture);worker.start()
    with (out/'driver.log').open('w') as log:
        for line in process.stdout:print(line,end='',flush=True);log.write(line);log.flush()
    status=process.wait();worker.join()
    (out/'driver.json').write_text(json.dumps({'command':command,'status':status},indent=2)+'\n')
    raise SystemExit(status)
if __name__=='__main__':main()
