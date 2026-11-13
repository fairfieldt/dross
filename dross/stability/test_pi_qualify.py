import json
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest.mock import patch

import pi_qualify


class OfflinePi(unittest.TestCase):
    def test_fixture_uses_private_state_and_only_owned_cooperative_cleanup(self):
        files=pi_qualify.fixture();text=files['webb.mjs'].decode()
        self.assertNotIn('/root/webb-test',text);self.assertNotIn("if(msg.t==='presence')",text)
        self.assertNotIn('/test/bin',text);self.assertIn("home+'/fixture-bin'",text)
        self.assertNotIn('SIGKILL',text);self.assertIn("spawn('/usr/bin/webb3-daemon'",text)
        self.assertIn("const workers=home+'/state/workers'",text)
        self.assertIn("'SIGTERM'",text);self.assertIn('DROSS-PI-CLEANUP PASS',text)
        with tempfile.TemporaryDirectory() as temp:
            for name,body in files.items():
                path=Path(temp)/name;path.write_bytes(body)
                subprocess.run(['node','--check',str(path)],check=True,capture_output=True)

    def test_source_mismatch_stops_before_creating_guest_fixture(self):
        with tempfile.TemporaryDirectory() as temp,patch.object(pi_qualify,'lease'), \
             patch.object(pi_qualify.subprocess,'run',return_value=subprocess.CompletedProcess([],0,b'{"source_sha":"wrong"}\ndross kernel\n',b'')) as run:
            with self.assertRaisesRegex(ValueError,'requested native cohort'):
                pi_qualify.qualify(['ssh','native'],Path(temp)/'out','a'*40,'indite',42)
            self.assertEqual(run.call_count,1)

    def test_success_requires_actual_default_entrypoints_and_complete_owned_task(self):
        source='a'*40;calls=[];timeouts=[]
        def run(command,**kwargs):
            calls.append(command[-1]);timeouts.append(kwargs['timeout'])
            if len(calls)==1:return subprocess.CompletedProcess(command,0,json.dumps({'source_sha':source}).encode()+b'\ndross kernel\n',b'')
            if len(calls)==2:return subprocess.CompletedProcess(command,0,b'',b'')
            if len(calls)==3:return subprocess.CompletedProcess(command,0,b'DROSS-PI-DEFAULT-ENV PASS\n1.3.0\n',b'')
            if len(calls)==4:return subprocess.CompletedProcess(command,0,b'webb3-daemon 0.1.0\n',b'+ export PI_CODING_AGENT_DIR=/disk/home/.pi/agent\n+ export WEBB3_STATE_DIR=/disk/home/.local/state/webb3\n')
            return subprocess.CompletedProcess(command,0,'\n'.join(pi_qualify.MARKERS).encode(),b'')
        with tempfile.TemporaryDirectory() as temp,patch.object(pi_qualify,'lease'),patch.object(pi_qualify.subprocess,'run',side_effect=run):
            receipt=pi_qualify.qualify(['ssh','native'],Path(temp)/'out',source,'indite',42)
        self.assertTrue(receipt['offline_owned_task_verified']);self.assertFalse(receipt['live_provider_calls'])
        self.assertIn('env -i',calls[-2]);self.assertIn('/opt/pi/node',calls[-2]);self.assertNotIn('busybox timeout',calls[-2])
        self.assertEqual(timeouts[-2],220);self.assertEqual(len(calls),6)
        self.assertEqual(timeouts[2:4],[30,30])
        self.assertIn('work/owned-pi.log',calls[-1]);self.assertNotIn('/disk/home',calls[-1])

    def test_entrypoint_timeout_preserves_phase_and_partial_output(self):
        source='a'*40;calls=[]
        def run(command,**kwargs):
            calls.append(command[-1])
            if len(calls)==1:return subprocess.CompletedProcess(command,0,json.dumps({'source_sha':source}).encode()+b'\ndross kernel\n',b'')
            if len(calls)==2:return subprocess.CompletedProcess(command,0,b'',b'')
            raise subprocess.TimeoutExpired(command,kwargs['timeout'],output=b'DROSS-PI-DEFAULT-ENV PASS\n',stderr=b'private partial stderr')
        with tempfile.TemporaryDirectory() as temp,patch.object(pi_qualify,'lease'),patch.object(pi_qualify.subprocess,'run',side_effect=run):
            out=Path(temp)/'out'
            with self.assertRaises(subprocess.TimeoutExpired):pi_qualify.qualify(['ssh','native'],out,source,'indite',42)
            self.assertIn(b'private partial stderr',(out/'entrypoints-pi.log').read_bytes())
            self.assertIn(b'BEGIN pi TIMEOUT',(out/'entrypoints.log').read_bytes())
            self.assertFalse((out/'entrypoints-daemon.log').exists());self.assertEqual(len(calls),3)
            timing=json.loads((out/'entrypoints-timing.json').read_text())
            self.assertEqual(timing['pi']['status'],'timeout');self.assertEqual(timing['pi']['limit_seconds'],30)
            self.assertGreaterEqual(timing['pi']['elapsed_seconds'],0)

    def test_exited_private_worker_requires_parent_stop_and_final_reap(self):
        for reaped in (True,False):
            script=r'''const vm=require('node:vm');const assert=require('node:assert/strict');
let gone=false;let zombie=false;const events=[];
const child=(pid,name)=>({pid,exitCode:null,signalCode:null,once(event,callback){this.done=callback;},kill(signal){events.push(name);this.signalCode=signal;if(name==='daemon'&&REAP)gone=true;queueMicrotask(()=>this.done());}});
const ctx={assert,home:'/tmp/dross-pi-test/work',ownedPids:new Set(),logs:1,console,
 pi:child(222,'pi'),daemon:child(333,'daemon'),
 provider:{async close(){}},server:{clients:[],close(callback){callback();}},
 process:{pid:111,kill(pid,signal){assert.equal(pid,444);if(signal==='SIGTERM'){zombie=true;events.push('worker');return;}if(gone)throw Object.assign(Error('gone'),{code:'ESRCH'});}},
 fs:{existsSync(){return true;},readdirSync(){return ['owned'];},readFileSync(path){if(path.endsWith('endpoint.json'))return '{"pid":444}';assert.ok(path.startsWith('/proc/444/'));return '444 (webb3-worker) '+(zombie?'Z':'S')+' 333';},closeSync(){}},
 setTimeout:(callback,ms)=>setTimeout(callback,0),clearTimeout};
vm.runInNewContext('(async()=>{try{'+CLEANUP+'})()',ctx).then(()=>{assert.ok(REAP,'unreaped worker must fail');assert.deepEqual(events,['worker','pi','daemon']);console.log('REAP TEST PASS');},error=>{if(REAP){console.error(error);process.exitCode=1;}else{assert.match(String(error),/was not reaped/);console.log('UNREAPED REJECTED');}});
'''.replace('REAP',str(reaped).lower()).replace('CLEANUP',json.dumps(pi_qualify.CLEANUP))
            with self.subTest(reaped=reaped),tempfile.TemporaryDirectory() as temp:
                path=Path(temp)/'test.cjs';path.write_text(script)
                result=subprocess.run(['node',str(path)],capture_output=True,text=True,timeout=10)
                self.assertEqual(result.returncode,0,result.stderr)
                self.assertIn('TEST PASS' if reaped else 'REJECTED',result.stdout)


if __name__=='__main__':unittest.main()
