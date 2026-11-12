"""Synthetic timing/transport controls, never native GPU evidence."""
import base64,hashlib,importlib.util,unittest
from pathlib import Path
s=importlib.util.spec_from_file_location('owner',Path(__file__).with_name('summarize-owner-latency.py'));m=importlib.util.module_from_spec(s);s.loader.exec_module(m)
t=importlib.util.spec_from_file_location('client_fixture',Path(__file__).with_name('test_submit_trace.py'));f=importlib.util.module_from_spec(t);t.loader.exec_module(f)
def varint(v):
 out=bytearray()
 while v>=128:out.append((v&127)|128);v>>=7
 out.append(v);return out

def fixture(same_pass=False):
 client=f.fixture().replace(',123,',',1365,').replace(',124,',',5602,')
 # Increase synthetic client intervals while retaining all nested source controls.
 lines=[]
 for l in client.splitlines():
  if l.startswith('submit-trace-csv: ')and l!='submit-trace-csv: '+','.join(m.client.HEADER):
   row=list(map(int,l.split(': ',1)[1].split(',')));k=row[3];times={1:(0,200),2:(1,199),3:(2,190),4:(10,170),5:(172,185),6:(20,160),7:(21,159),8:(21,24),10:(25,29),11:(30,130),12:(131,134),9:(135,159)};row[-2:]=times[k];l='submit-trace-csv: '+','.join(map(str,row))
  lines.append(l)
 vals=[]
 for key in [1365,5602]:
  # Receive100..101, queued102, next-pass dispatch117..119, reply120, send123..124.
  dispatched=2 if same_pass else 3
  vals += [1,2,key,15,100,2,3,21,0,1,2,dispatched,dispatched,dispatched]+[18,20,2,1,0,0,0,0,22,23,1,1,24,25,1,1]+[0]*18
 passes=[(1,80,82,84,85,95,96),(2,97,98,125,126,136,137)] if same_pass else [(1,80,82,84,85,95,96),(2,97,98,103,104,113,114),(3,115,116,125,126,136,137)]
 for pid,wake,oe,be,sleep,due,end in passes:vals += [2,pid,wake,oe-wake+1,be-wake+1,sleep-wake+1,due-wake+1,end-wake+1,1]
 data=b''.join(varint(v)for v in vals)
 lines += ['owner-latency: version=1 source='+40*'a'+' realm=2 rows=2 passes='+str(len(passes))+' dropped=0 foreign=0 malformed=0 capacity=768/3072','owner-latency-bin: 0,'+base64.b64encode(data).decode(),'owner-latency-end: chunks=1 exhausted=0 sha256='+hashlib.sha256(data).hexdigest()]
 return '\n'.join(lines)
class Owner(unittest.TestCase):
 def test_same_pass_candidate_coverage_is_valid_without_weakening_causal_checks(self):
  result=m.summarize(fixture(same_pass=True));self.assertEqual(len(result['requests']),2)
  for q in result['requests']:
   self.assertEqual(q['dispatch_pass_delta'],0);self.assertEqual(q['poll_sleep_within_owner_ns'],0);self.assertEqual(q['owner_interval_bounds_ns'],[22,24])

 def test_correlation_separates_polled_gap_and_bounded_external_residual(self):
  r=m.summarize(fixture());self.assertTrue(r['trace_complete']);self.assertFalse(r['workload_complete']);self.assertEqual(len(r['requests']),2)
  for q in r['requests']:
   self.assertEqual(q['dispatch_pass_delta'],1);self.assertEqual(q['owner_interval_bounds_ns'],[22,24]);self.assertEqual(q['external_channel_and_scheduling_bounds_ns'],[76,78]);self.assertEqual(q['poll_sleep_within_owner_ns'],10)
 def test_missing_corrupt_foreign_overflow_and_budget_streams_are_nonpasses(self):
  text=fixture()
  for bad in [text.replace('owner-latency-bin: 0,','owner-latency-bin: 1,'),text.replace('dropped=0 foreign=0 malformed=0','dropped=1 foreign=0 malformed=0'),text.replace('foreign=0 malformed=0','foreign=1 malformed=0'),text.replace('exhausted=0','exhausted=1'),text.replace('sha256=','sha256=0'),text.replace(',1365,',',1366,')]:
   with self.subTest(),self.assertRaises((AssertionError,ValueError)):m.summarize(bad)
if __name__=='__main__':unittest.main()
