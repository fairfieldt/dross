#!/usr/bin/env python3
"""Compare complete matched CPU/damage cohorts. No adoption verdict or shader timing."""
import argparse,csv,gzip,importlib.util,json,re
from pathlib import Path
spec=importlib.util.spec_from_file_location('old',Path(__file__).with_name('compare-composition.py'))
old=importlib.util.module_from_spec(spec);spec.loader.exec_module(old)
class Log:
    def __init__(self,path): self.path=Path(path)
    def __str__(self): return str(self.path)
    def read_text(self):
        data=self.path.read_bytes()
        return (gzip.decompress(data) if data[:2]==b'\x1f\x8b' else data).decode()
STAGES='pack_ns,resources_ns,upload_fill_ns,encode_ns,finish_ns,submit_ns,wait_ns,map_ns,decode_ns,unmap_ns,retire_ns,renderer_total_ns,submissions,dispatches,upload_bytes,readback_bytes,max_submission_ns'.split(',')
HEADER='mode,frame,timestamp_ns,reference_ns,record_ns,audit_ns,publish_ns,total_ns,rects,readback_fallback,all_max_submission_ns'.split(',')+STAGES

def damage(path,mode):
    text=Log(path).read_text()
    assert 'composition session: PASS' in text and f'damage cohort: {mode} completed frames=' in text,'missing clean session/compositor exit'
    frames=12 if mode=='verify' else 480
    assert f'composition workload: PASS {frames*3} acknowledged frames' in text,'incomplete client workload'
    raw=[next(csv.reader([line.split('damage-csv: ',1)[1]])) for line in text.splitlines() if 'damage-csv: ' in line]
    assert raw and raw[0]==HEADER,'unexpected damage schema'
    rows=raw[1:];assert rows and all(row[0]==mode and len(row)==len(HEADER) for row in rows)
    numeric=[list(map(int,row[1:])) for row in rows]
    assert [r[0] for r in numeric]==list(range(len(rows))),'missing/duplicate renderer samples'
    assert all(a[1]<=b[1] for a,b in zip(numeric,numeric[1:])),'clock regression'
    clients=re.findall(r'composition-client-csv: (\d+),(\d+),(cell|whole|recreate),(\d+),(\d+)',text)
    assert [(int(c),int(f)) for c,f,_,_,_ in clients]==[(c,f) for c in range(3) for f in range(frames)],'client sample sequence'
    cells,whole=(4,8) if mode=='verify' else (120,360)
    for _,f,phase,_,_ in clients: assert phase==('cell' if int(f)<cells else 'whole' if int(f)<whole else 'recreate')
    assert all(int(a[3])<=int(b[3]) for a,b in zip(clients,clients[1:])), 'client clock regression'
    sources=re.findall(r'(?:damage cohort: .*|composition workload: .*?)source=([0-9a-f]{40})',text)
    assert len(sources)==2 and len(set(sources))==1,'source mismatch'
    columns={key:[int(row[i]) for row in rows] for i,key in enumerate(HEADER) if key!='mode'}
    maximum=max(columns['all_max_submission_ns'])
    assert maximum<2_000_000_000,'over-budget host-inclusive submission interval'
    if mode in ('gpu','verify'): assert maximum>0,'missing positive GPU submission interval'
    return {'log':str(path),'source':sources[0],'mode':mode,'samples':len(rows),
        'costs':{key:old.distribution(values) for key,values in columns.items() if key.endswith('_ns')},
        'bytes':{key:{'min':min(columns[key]),'max':max(columns[key]),'total':sum(columns[key])} for key in ['upload_bytes','readback_bytes']},
        'fallback_frames':sum(columns['readback_fallback']),
        'client_roundtrip':{phase:old.distribution([int(rtt) for _,_,p,_,rtt in clients if p==phase]) for phase in ['cell','whole','recreate']}}

def main():
    p=argparse.ArgumentParser(description=__doc__);p.add_argument('--cpu',type=Path,nargs='+',required=True);p.add_argument('--damage',type=Path,nargs='+',required=True);p.add_argument('--verify',type=Path,required=True);p.add_argument('--pixels',type=Path,required=True);a=p.parse_args()
    assert len(a.cpu)>=4 and len(a.damage)>=4,'ABBA ABBA requires four complete runs per variant'
    assert len(set(map(lambda x:x.resolve(),a.cpu+a.damage)))==len(a.cpu+a.damage),'distinct runs required'
    pixels=Log(a.pixels).read_text();assert 'damage exact pixels: PASS 48 frames 2 target lifetimes' in pixels
    verify=damage(a.verify,'verify');cpu=[old.read(Log(x),'cpu') for x in a.cpu];gpu=[damage(x,'gpu') for x in a.damage]
    sources={x['source'] for x in cpu+gpu+[verify]};assert len(sources)==1 and 'source='+next(iter(sources)) in pixels,'benchmark source mismatch'
    print(json.dumps({'cpu':cpu,'damage':gpu,'verification':verify,'limitations':['verification is 36 primary updates with full GPU audits, excluded from performance','benchmark remains 1440 acknowledged updates with unchanged 120s bound','host intervals are not shader timing or panel fences','no clocks inferred, no adoption verdict']},indent=2))
if __name__=='__main__': main()
