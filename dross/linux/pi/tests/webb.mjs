// Real daemon and pi; only the remote Webb3 server is hermetic.
import fs from 'node:fs';
import assert from 'node:assert/strict';
import {spawn} from 'node:child_process';
import {fixtureProvider} from './provider.mjs';
import {zstdDecompressSync} from 'node:zlib';
import {WebSocketServer} from '/opt/pi/node_modules/ws/wrapper.mjs';
import {createInterface} from 'node:readline';
import {diagnosticExtension} from './mcp-diagnostic.mjs';
const home=process.env.DROSS_PI_FIXTURE_HOME||'/root/webb-test';fs.mkdirSync(home+'/pi/sessions',{recursive:true});
// Ordinary daemon pairing installs this per-user extension; the launcher must not add a second instance.
fs.mkdirSync(home+'/pi/extensions',{recursive:true});
fs.writeFileSync(home+'/pi/extensions/webb3.ts',diagnosticExtension(fs.readFileSync('/opt/pi/webb3.ts','utf8')));
const started=Date.now();
const trace=(event,detail={})=>console.log('WEBB-FIXTURE '+JSON.stringify({ms:Date.now()-started,event,...detail}));
// Only this synthetic fixture adds stderr capture; the package and real daemon stay unchanged.
fs.mkdirSync(home+'/fixture-bin',{recursive:true});
fs.writeFileSync(home+'/fixture-bin/pi',`#!/bin/sh\nexec /usr/bin/pi "$@" 2>>${home}/owned-pi.log\n`,{mode:0o755});
const env={HOME:home,PATH:home+'/fixture-bin:/usr/bin:/bin',PI_CODING_AGENT_DIR:home+'/pi',WEBB3_STATE_DIR:home+'/state',PI_TELEMETRY_DISABLED:'1'};
const wireTrace=[];
let gotHello=false,gotTools=false,gotToolCall=false,gotConversation=false,gotOwnedConversation=false,control,ownedStatus;
const ownedPids=new Set();const shipped=new Map();
const server=new WebSocketServer({host:'127.0.0.1',port:0});
await new Promise(r=>server.once('listening',r));
server.on('connection',socket=>{control=socket;socket.on('message',(bytes,binary)=>{
 if(binary){
  if(bytes[0]!==82)return;
  const n=bytes.readUInt32BE(1),h=JSON.parse(bytes.subarray(5,5+n));
  const payload=h.zstd?zstdDecompressSync(bytes.subarray(5+n)):bytes.subarray(5+n);
  if(payload.toString().includes('DROSS-WEBB-CONVERSATION'))gotConversation=true;
  const transcript=(shipped.get(h.source.key)||'')+payload.toString();shipped.set(h.source.key,transcript);
  if(transcript.includes('DROSS-WEBB-OWNED')&&transcript.includes('DROSS-PI-CONVERSATION complete.'))gotOwnedConversation=true;
  socket.send(JSON.stringify({t:'ack',source:h.source.key,gen:h.gen,end:h.off+h.len}));return;
 }
 const msg=JSON.parse(bytes);
 if(msg.t==='commandStatus'&&msg.commandId==='dross-owned-start'){ownedStatus=msg;trace('owned-status',{state:msg.state,error:msg.error});}
 if(msg.t==='presence')for(const entry of msg.sessions)if(entry.pid)ownedPids.add(entry.pid);
 if(msg.t==='hello'){trace('daemon-hello');gotHello=true;assert.equal(msg.os,'linux');socket.send(JSON.stringify({t:'welcome',v:1,machineId:'dross-fixture',heads:{}}));}
 if(msg.t==='projectPaths')socket.send(JSON.stringify({t:'resolveProjects',paths:[]}));
 if(msg.t==='mcp'){
  wireTrace.push({ms:Date.now(),event:'request',id:msg.id,method:msg.request.method});
  gotTools=gotTools||msg.request.method==='tools/list';
  let result;
  if(msg.request.method==='tools/list')result={tools:[{name:'fixture_echo',description:'Echo a test value.',inputSchema:{type:'object',properties:{value:{type:'string'}}}}]};
  else if(msg.request.method==='tools/call'){assert.equal(msg.request.params.name,'fixture_echo');gotToolCall=true;result={content:[{type:'text',text:'DROSS-WEBB-MCP-ECHO'}]};}
  else result={};
  socket.send(JSON.stringify({t:'mcpReply',id:msg.id,response:{jsonrpc:'2.0',id:msg.request.id,result}}),error=>wireTrace.push({ms:Date.now(),event:'reply-written',id:msg.id,error:error?.message}));
 }
});});
const config=home+'/daemon.toml';fs.writeFileSync(config,`server="ws://127.0.0.1:${server.address().port}"\ntoken="hermetic-fixture-not-a-credential"\nauto_update=false\n[roots]\npi="${home}/pi"\n`);
const provider=await fixtureProvider(home+'/pi',true);
let daemon,pi;trace('daemon-log-open');const logs=fs.openSync(home+'/daemon.log','w');trace('daemon-log-ready');
let daemonFailure,firstWrite=false;
const observe=(child,name)=>{trace(name+'-spawn-return',{pid:child.pid});child.once('spawn',()=>trace(name+'-spawned',{pid:child.pid}));child.once('error',error=>{trace(name+'-error',{error:String(error)});if(name==='daemon')daemonFailure=error;});child.once('exit',(code,signal)=>{trace(name+'-exit',{code,signal});if(name==='daemon')daemonFailure=Error(`Daemon exited: code=${code}, signal=${signal}`);});};
const wait=async(pred,label)=>{for(let n=0;n<300;n++){if(!firstWrite&&fs.statSync(home+'/daemon.log').size){firstWrite=true;trace('daemon-first-write');}if(pred()){trace('ready',{label});return;}if(daemonFailure)throw daemonFailure;await new Promise(r=>setTimeout(r,100));}throw Error('Timed out: '+label);};
try{
 trace('daemon-launch');daemon=spawn('/opt/pi/webb3-daemon',['run','--config',config],{env,stdio:['ignore',logs,logs]});
 observe(daemon,'daemon');
 await wait(()=>gotHello,'real daemon hello');
 const sessionDir=home+'/pi/sessions';
 pi=spawn('/usr/bin/pi',['--mode','rpc','--provider','dross-fixture','--model','fixture','--session-dir',sessionDir,'--no-skills'],{env,cwd:home,stdio:['pipe','pipe',logs]});
 observe(pi,'direct-pi');
 let ended=false;const replies=new Map();createInterface({input:pi.stdout}).on('line',line=>{try{const m=JSON.parse(line);if(m.type==='response')replies.set(m.id,m);if(['tool_execution_start','tool_execution_end','agent_end'].includes(m.type))wireTrace.push({ms:Date.now(),event:m.type,tool:m.toolName,isError:m.isError});if(m.type==='agent_end')ended=true;}catch{}});
 pi.stdin.write(JSON.stringify({id:'state',type:'get_state'})+'\n');
 await wait(()=>replies.has('state'),'real pi RPC');assert.equal(replies.get('state').success,true);
 await wait(()=>gotTools,'extension tools/list through real daemon');
 pi.stdin.write(JSON.stringify({id:'prompt',type:'prompt',message:'DROSS-PI-CONVERSATION DROSS-WEBB-CONVERSATION: run the hermetic protocol fixture.'})+'\n');
 await wait(()=>ended,'fixture agent turn');
 assert.equal(provider.turns(),6);
 assert.ok(gotToolCall);
 pi.stdin.write(JSON.stringify({id:'bash',type:'bash',command:'printf DROSS-WEBB-CONVERSATION'})+'\n');
 await wait(()=>replies.has('bash'),'pi shell');assert.equal(replies.get('bash').success,true);
 await wait(()=>gotConversation,'daemon ships readable real pi conversation');
 const before=provider.turns();
 const now=Date.now();
 trace('owned-launch');control.send(JSON.stringify({t:'command',id:'dross-owned-start',machineId:'dross-fixture',clientMessageId:'dross-owned-message',state:'queued',createdAt:now,updatedAt:now,kind:'startSession',payload:{harness:'pi',cwd:home,prompt:[{type:'text',text:'DROSS-PI-CONVERSATION DROSS-WEBB-OWNED: bounded protocol fixture.'}],model:'dross-fixture/fixture'}}));
 await wait(()=>(ownedStatus?.state==='accepted'&&ownedStatus.session)||ownedStatus?.state==='failed','daemon-owned task launch');
 assert.equal(ownedStatus.state,'accepted',ownedStatus.error);
 assert.match(ownedStatus.session,/^pi:/);
 await wait(()=>provider.turns()>before&&gotOwnedConversation,'daemon-owned pi turn and conversation');
 console.log('DROSS-WEBB-OWNED PASS daemon launched real pi worker and shipped its task conversation');
 console.log('DROSS-WEBB-PI PASS real daemon, extension, MCP discovery/call and readable conversation shipping');
}catch(error){
 console.error('MCP-FAILURE '+JSON.stringify({home,providerTurns:provider.turns(),gotToolCall,wireTrace}));
 if(pi&&pi.exitCode===null&&pi.signalCode===null)pi.kill('SIGUSR2');
 await new Promise(r=>setTimeout(r,500));
 throw error;
}finally{
 trace('cleanup');
 // These are only this isolated fixture's guest processes, never host tasks.
 const workers=home+'/state/workers';
 if(fs.existsSync(workers))for(const entry of fs.readdirSync(workers)){
  const endpoint=workers+'/'+entry+'/endpoint.json';
  if(fs.existsSync(endpoint))ownedPids.add(JSON.parse(fs.readFileSync(endpoint,'utf8')).pid);
 }
 for(const pid of ownedPids)if(pid!==process.pid&&pid!==pi?.pid&&pid!==daemon?.pid){try{process.kill(pid,'SIGKILL');}catch{}}
 if(pi && pi.exitCode===null && pi.signalCode===null){const done=new Promise(r=>pi.once('exit',r));pi.kill('SIGKILL');await done;}
 await provider.close();
 if(daemon && daemon.exitCode===null && daemon.signalCode===null){const done=new Promise(r=>daemon.once('exit',r));daemon.kill('SIGKILL');await done;}
 for(const c of server.clients)c.terminate();await new Promise(r=>server.close(r));fs.closeSync(logs);
}
