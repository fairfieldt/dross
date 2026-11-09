// One bounded workload for the two intermittent daemon/owned-pi startup boundaries.
// It uses only the hermetic provider in webb.mjs, never a signed-in account.
import {spawn} from 'node:child_process';
await import('./probe.mjs');
await import('./network.mjs');
await import('./rpc.mjs');
let child;
const deadline=setTimeout(()=>{console.error('STARTUP deadline reached');child?.kill('SIGKILL');},90000);
try{
 for(let round=0;round<8;round++){
  console.log('STARTUP round',round,'begin',Date.now());
  const result=await new Promise((resolve,reject)=>{
   child=spawn('/usr/bin/node',['/test/webb.mjs'],{env:{...process.env,DROSS_PI_FIXTURE_HOME:`/root/webb-test/startup-${round}`},stdio:'inherit'});
   child.once('error',reject);child.once('exit',(code,signal)=>resolve({code,signal}));
  });
  console.log('STARTUP round',round,'end',Date.now(),JSON.stringify(result));
  if(result.code!==0)throw Error('Startup failed at round '+round);
 }
 console.log('DROSS-STARTUP PASS eight daemon hello and owned-task startup cycles');
}finally{clearTimeout(deadline);}
