#!/usr/bin/env python3
"""Check dedicated startup, UDP discovery, real map changes and graceful stop."""
import argparse,json,re,signal,socket,struct,subprocess,time
from pathlib import Path


def control(command):
    payload=bytes([command])+b'QUAKE\0'+bytes([3])
    return struct.pack('>I',0x80000000|len(payload)+4)+payload


def main():
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--binary',type=Path,required=True)
    parser.add_argument('--data',type=Path,required=True)
    parser.add_argument('--bind',required=True,help='host tailnet IPv4 address (or native internal address)')
    parser.add_argument('--out',type=Path,required=True)
    args=parser.parse_args();args.out.mkdir(parents=True,exist_ok=True)
    log=args.out/'server.log';stream=log.open('w')
    process=subprocess.Popen([str(args.binary.resolve()),'-dedicated','1','-basedir',str(args.data.resolve()),'-port','0','-ip',args.bind,'+developer','1','+deathmatch','0','+coop','0','+map','start'],stdin=subprocess.PIPE,stdout=stream,stderr=subprocess.STDOUT)
    records=[]
    query=socket.socket(socket.AF_INET,socket.SOCK_DGRAM);query.bind((args.bind,0));query.settimeout(.2)
    try:
        end=time.monotonic()+15;port=None
        while time.monotonic()<end:
            if process.poll() is not None:raise RuntimeError(f'server exited {process.returncode}')
            match=re.search(r'ready protocol15 port (\d+) map start',log.read_text())
            if match:port=int(match[1]);break
            time.sleep(.05)
        assert port and 0<port<65536,'no bounded ready port'
        def info(name,players):
            end=time.monotonic()+8
            while time.monotonic()<end:
                query.sendto(control(2),(args.bind,port))
                try:packet,_=query.recvfrom(4096)
                except TimeoutError:continue
                assert packet[4]==0x83,packet
                fields=packet[5:].split(b'\0',3)
                record={'address':fields[0].decode(),'map':fields[2].decode(),'players':fields[3][0],'maxplayers':fields[3][1],'network_protocol':fields[3][2]}
                if record['map']==name and record['players']==players:records.append(record);return
                time.sleep(.05)
            raise TimeoutError(f'server-info {name}/{players}')
        info('start',0)
        for name in ('e1m1','start'):
            process.stdin.write(f'map {name}\n'.encode());process.stdin.flush();info(name,0)
        process.send_signal(signal.SIGTERM);code=process.wait(timeout=5)
        assert code==0,code
        report={'status':'pass','port':port,'control_protocol':3,'server_info':records,'exit_code':code}
        (args.out/'report.json').write_text(json.dumps(report,indent=2)+'\n');print(json.dumps(report,indent=2))
    finally:
        query.close()
        if process.poll() is None:process.kill();process.wait()
        stream.close()


if __name__=='__main__':main()
