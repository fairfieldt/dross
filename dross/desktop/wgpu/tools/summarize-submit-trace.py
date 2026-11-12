#!/usr/bin/env python3
"""Summarize bounded private native68 host spans, including failed workloads. No adoption verdict."""
import argparse,csv,gzip,json,re
from collections import defaultdict
from pathlib import Path
KINDS={1:'callback',2:'submission',3:'core_submit',4:'raw_vk_submit',5:'maintenance',6:'ioctl',7:'rpc',8:'rpc_prepare',9:'rpc_reply',10:'exchange_prepare',11:'exchange_roundtrip',12:'exchange_reply'}
HEADER='sample,context,submission,kind,op,request,id,begin_ns,end_ns'.split(',')
def summarize(text):
    matches=re.findall(r'submit-trace: version=2 samples=(\d+) records=(\d+) dropped=(\d+) capacity=(\d+) foreign=(\d+) stale=(\d+)',text)
    assert len(matches)==1,'missing/duplicated trace summary'
    count,length,dropped,capacity,foreign,stale=map(int,matches[0]);assert foreign==0 and stale==0,'foreign or stale context attribution';assert count==2 and dropped==0 and 0<length<=capacity==8192,'missing samples or trace overflow'
    samples=re.findall(r'submit-trace-sample: (\d+),(\d+),(\d+),(\d+),(\d+),(\d+),(\d+)',text)
    samples=[list(map(int,r))for r in samples];assert len(samples)==2 and [r[0]for r in samples]==[0,1]
    assert {r[2]for r in samples}=={1,2} and all(r[1]>=4 and r[3]==1 and r[4]>0 and r[5]==3 and r[6]>0 for r in samples),'sample selection/completion'
    assert len({r[6]for r in samples})==2,'reused sample context token'
    raw=[next(csv.reader([l.split('submit-trace-csv: ',1)[1]]))for l in text.splitlines()if 'submit-trace-csv: 'in l]
    assert raw and raw[0]==HEADER
    rows=[dict(zip(HEADER,map(int,r)))for r in raw[1:]if len(r)==len(HEADER)]
    assert len(rows)==length==len(raw)-1 and len({r['id']for r in rows})==length,'missing/duplicate/malformed events'
    assert all(r['sample']in (0,1) and r['kind']in KINDS and r['context']==samples[r['sample']][6] and r['end_ns']>=r['begin_ns']for r in rows)
    def duration(r):return r['end_ns']-r['begin_ns']
    def inside(a,b):return a['sample']==b['sample'] and a['context']==b['context'] and a['submission']==b['submission'] and a['begin_ns']<=b['begin_ns']<=b['end_ns']<=a['end_ns']
    report=[]
    for sample,frame,cls,complete,submissions,eligible,context in samples:
        events=[r for r in rows if r['sample']==sample];callback=[r for r in events if r['kind']==1];assert len(callback)==1
        assert all(callback[0]['begin_ns']<=r['begin_ns']<=r['end_ns']<=callback[0]['end_ns']for r in events),'span outside callback'
        tags=[r for r in events if r['kind']==2];assert sorted(r['submission']for r in tags)==list(range(1,submissions+1))
        splits=[]
        for tag in sorted(tags,key=lambda r:r['submission']):
            core=[r for r in events if r['kind']==3 and inside(tag,r)];assert len(core)==1,'missing core submit'
            core=core[0];vk=[r for r in events if r['kind']==4 and inside(core,r)];assert len(vk)==1,'missing raw Vulkan submit'
            vk=vk[0];maintenance=[r for r in events if r['kind']==5 and inside(core,r)];assert len(maintenance)==1 and maintenance[0]['begin_ns']>=vk['end_ns']
            ioctls=[r for r in events if r['kind']==6 and inside(vk,r)]
            submit_rpcs=[r for r in events if r['kind']==7 and r['op']==15 and inside(vk,r)]
            assert ioctls and submit_rpcs,'missing expected native ioctl/Submit RPC coverage'
            assert all(any(inside(ioctl,rpc) for ioctl in ioctls)for rpc in submit_rpcs),'Submit RPC outside native ioctl'
            splits.append({'submission':tag['submission'],'work':tag['op'],'core_ns':duration(core),'preparation_ns':vk['begin_ns']-core['begin_ns'],'raw_vk_ns':duration(vk),'post_submit_ns':core['end_ns']-vk['end_ns'],'maintenance_ns':duration(maintenance[0])})
        totals=defaultdict(lambda:{'calls':0,'host_ns':0});rpc_ids=set()
        for r in events:
            if r['kind']==7:
                key=(r['op'],r['request']);assert r['request']>0 and key not in rpc_ids,'duplicate/missing RPC id';rpc_ids.add(key)
            key=KINDS[r['kind']]+':'+str(r['op']);totals[key]['calls']+=1;totals[key]['host_ns']+=duration(r)
        for r in events:
            if r['kind']in (8,9,10,11,12):assert (r['op'],r['request'])in rpc_ids,'uncorrelated request id'
        for rpc in [r for r in events if r['kind']==7]:
            for kind in (8,9,10,11,12):
                phase=[r for r in events if r['kind']==kind and r['op']==rpc['op'] and r['request']==rpc['request']]
                assert len(phase)==1 and inside(rpc,phase[0]),'missing/duplicate/non-nested RPC phase'
        report.append({'sample':sample,'frame':frame,'context':context,'class':'cell'if cls==1 else'whole','submissions':splits,'nested_kind_opcode_totals':dict(totals)})
    return {'trace_complete':True,'workload_complete':'composition workload: PASS 1440 acknowledged frames'in text,'clean_supervisor':'composition session: PASS'in text,'samples':report,'limits':['Host nested wall intervals, not shader durations; nested totals must not be added','Only two selected callbacks observed; whole workload/deadlines unchanged','Failed workload remains failed; no performance/adoption verdict','Owner-thread context tokens bind spans; foreign/stale activity is a diagnostic nonpass','Request IDs identify existing RPCs; no payloads/addresses/credentials']}
def main():
    p=argparse.ArgumentParser(description=__doc__);p.add_argument('log',type=Path);a=p.parse_args();b=a.log.read_bytes();text=(gzip.decompress(b)if b[:2]==b'\x1f\x8b'else b).decode();print(json.dumps(summarize(text),indent=2))
if __name__=='__main__':main()
