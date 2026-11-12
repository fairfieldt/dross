#!/usr/bin/env python3
"""Join existing client request IDs with bounded owner host intervals. No GPU-time/adoption verdict."""
import argparse,base64,gzip,hashlib,importlib.util,json,re
from pathlib import Path
spec=importlib.util.spec_from_file_location('client_trace',Path(__file__).with_name('summarize-submit-trace.py'));client=importlib.util.module_from_spec(spec);spec.loader.exec_module(client)
def owner(text):
 h=re.findall(r'owner-latency: version=1 source=([0-9a-f]{40}) realm=2 rows=(\d+) passes=(\d+) dropped=(\d+) foreign=(\d+) malformed=(\d+) capacity=(\d+)/(\d+)',text);assert len(h)==1,'missing/duplicate owner header'
 source,nr,np,dropped,foreign,malformed,rc,pc=h[0];nr,np,dropped,foreign,malformed,rc,pc=map(int,[nr,np,dropped,foreign,malformed,rc,pc]);assert dropped==foreign==malformed==0 and 0<nr<=rc==768 and 0<np<=pc==3072,'invalid owner capture/capacity'
 chunks=re.findall(r'owner-latency-bin: (\d+),([A-Za-z0-9+/=]+)',text);end=re.findall(r'owner-latency-end: chunks=(\d+) exhausted=(\d+) sha256=([0-9a-f]{64})',text);assert len(end)==1
 count,exhausted,sha=end[0];assert int(exhausted)==0 and len(chunks)==int(count) and [int(i)for i,_ in chunks]==list(range(len(chunks))),'truncated/duplicate/budget-limited owner stream'
 data=b''.join(base64.b64decode(s,validate=True)for _,s in chunks);assert hashlib.sha256(data).hexdigest()==sha,'owner stream hash mismatch'
 values=[];v=shift=0
 for b in data:
  assert shift<64 and (shift!=63 or b<=1),'overflowing varint';v|=(b&127)<<shift
  if b&128:shift+=7
  else:values.append(v);v=shift=0
 assert shift==0,'truncated varint'
 rows={};passes={};at=0
 def absolute(v,base):
  result=base+v-1 if v else 0;assert 0<=result<2**64;return result
 for i in range(nr+np):
  tag=values[at];size=48 if tag==1 else 9 if tag==2 else 0;assert size and at+size<=len(values),'bad/truncated record';a=values[at:at+size];at+=size
  if tag==1:
   key=tuple(a[1:4]);assert key[0]==2 and key not in rows and (1280<=key[1]<=1470 or 5480<=key[1]<=5880),'unexpected/duplicate owner key'
   origin=a[4];r={'receive_begin':origin,'receive_end':absolute(a[5],origin),'enqueue':absolute(a[6],origin),'ready':absolute(a[7],origin),'errno':(a[8]>>1)^-(a[8]&1),'sent':a[9],'receive_pass':a[10],'dispatch_pass':a[11],'ready_pass':a[12],'sent_pass':a[13],'phases':[],'pending':[]}
   for j in range(4):
    m=a[14+j*4:18+j*4];r['phases'].append({'first':absolute(m[0],origin),'last':absolute(m[1],origin),'ns':m[2],'calls':m[3]})
   for j in range(6):
    m=a[30+j*3:33+j*3];r['pending'].append({'first':absolute(m[0],origin),'last':absolute(m[1],origin),'calls':m[2]})
   rows[key]=r
  else:
   pid,origin=a[1:3];assert pid not in passes;passes[pid]={'wake':origin,'owner_end':absolute(a[3],origin),'broker_end':absolute(a[4],origin),'sleep_begin':absolute(a[5],origin),'due':absolute(a[6],origin),'sleep_end':absolute(a[7],origin),'wait_error':a[8]}
 assert at==len(values) and len(rows)==nr and len(passes)==np,'record inventory mismatch'
 for p in passes.values():assert p['wake']<=p['owner_end']<=p['broker_end']<=p['sleep_begin']<=p['sleep_end'] and p['due']>=p['broker_end'],'owner clock/order failure'
 return source,rows,passes

def summarize(text):
 c=client.summarize(text);source,rows,passes=owner(text)
 import csv
 raw=[next(csv.reader([l.split('submit-trace-csv: ',1)[1]]))for l in text.splitlines()if 'submit-trace-csv: 'in l]
 events=[dict(zip(client.HEADER,map(int,r)))for r in raw[1:]]
 joined=[]
 def overlap(a,b,c,d):return max(0,min(b,d)-max(a,c))
 for rpc in [r for r in events if r['kind']==7]:
  key=(2,rpc['request'],rpc['op']);assert key in rows,'selected client request missing in owner window';r=rows[key]
  phase=[p for p in events if p['sample']==rpc['sample'] and p['request']==rpc['request'] and p['op']==rpc['op'] and p['kind']==11];assert len(phase)==1;roundtrip=phase[0]['end_ns']-phase[0]['begin_ns']
  dispatch,job,prepare,send=r['phases'];assert r['sent']==1 and dispatch['calls']>0 and prepare['calls']==1 and send['calls']>0,'incomplete selected owner request'
  assert r['receive_begin']<=r['receive_end']<=r['enqueue']<=dispatch['first']<=r['ready']<=prepare['first']<=prepare['last']<=send['first']<=send['last'],'selected owner causal order'
  assert r['receive_pass']<=r['dispatch_pass']<=r['ready_pass']<=r['sent_pass']
  required=range(max(1,r['receive_pass']-1),r['sent_pass']+1);assert all(i in passes for i in required),'missing owner pass coverage'
  observed=[passes[i]for i in required]
  for m in r['phases']:
   assert (m['calls']==0 and m['first']==m['last']==m['ns']==0) or (m['calls']>0 and r['receive_begin']<=m['first']<=m['last']<=send['last'] and m['ns']<=m['last']-m['first']),'invalid active scope aggregate'
  low=send['first']-r['receive_end'];high=send['last']-r['receive_begin'];assert roundtrip>=low,'client/owner identity or clock inconsistency'
  sleeps=sum(overlap(r['receive_end'],send['first'],p['sleep_begin'],p['sleep_end'])for p in observed)
  between=sum(overlap(r['receive_end'],send['first'],passes[i]['sleep_end'],passes[i+1]['wake'])for i in required if i+1 in passes)
  joined.append({'sample':rpc['sample'],'context':rpc['context'],'submission':rpc['submission'],'op':rpc['op'],'request':rpc['request'],'client_roundtrip_ns':roundtrip,'owner_interval_bounds_ns':[low,high],'external_channel_and_scheduling_bounds_ns':[max(0,roundtrip-high),roundtrip-low],'receive_to_first_dispatch_ns':dispatch['first']-r['receive_end'],'dispatch_pass_delta':r['dispatch_pass']-r['receive_pass'],'recorded_service_host_active_ns':sum(m['ns']for m in r['phases']),'poll_sleep_within_owner_ns':sleeps,'post_wait_to_next_pass_ns':between,'reply_errno':r['errno'],'phases':r['phases'],'dependency_observations':r['pending']})
 assert joined
 return {'owner_source':source,'trace_complete':True,'workload_complete':c['workload_complete'],'clean_supervisor':c['clean_supervisor'],'requests':joined,'limits':['All timings are nested host intervals, not CPU cycles or shader duration; do not add overlapping totals','External gap is a combined channel/scheduling bound; existing client timestamps lack a shared absolute anchor to split directions','Dependency observations are polled first/last/count, not GPU execution time','Fixed native73 request windows: any missing selected request/pass, overflow, foreign owner or truncated stream is a nonpass','Original1440-update/120s workload and completion/custody rules unchanged; failed workload remains failed; no adoption verdict']}
def main():
 p=argparse.ArgumentParser(description=__doc__);p.add_argument('log',type=Path);a=p.parse_args();b=a.log.read_bytes();text=(gzip.decompress(b)if b[:2]==b'\x1f\x8b'else b).decode();print(json.dumps(summarize(text),indent=2))
if __name__=='__main__':main()
