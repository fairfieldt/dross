import assert from 'node:assert/strict';
import fs from 'node:fs';
import { spawn } from 'node:child_process';
import readline from 'node:readline';
import {fixtureProvider} from './provider.mjs';
assert.match(fs.readFileSync('/proc/version', 'utf8'), /dross/);
const root = '/opt/pi/node_modules/@earendil-works/pi-coding-agent';
const session = '/root/pi-test/session.jsonl';
fs.mkdirSync('/root/pi-test', {recursive:true});
let nextId = 0;
function start(provider='openai-codex',model='gpt-6.1-sol') {
 const child = spawn('/usr/bin/pi', [ '--mode', 'rpc', '--provider', provider, '--model', model, '--session', session, '--no-extensions', '--no-skills'], {
  cwd:'/root/pi-test', env:{HOME:'/root',PATH:'/usr/bin:/bin',PI_CODING_AGENT_DIR:'/root/pi-test/config',PI_TELEMETRY_DISABLED:'1',WEBB3_AGENT_TOOLS:'0'}, stdio:['pipe','pipe','pipe']
 });
 let finish;const ended=new Promise(r=>finish=r);
 const pending = new Map(); let stderr = '',stdout='';
 child.stderr.on('data', d => {stderr += d;});
 readline.createInterface({input:child.stdout}).on('line', line => {
  stdout+=line+'\n'; let msg; try {msg = JSON.parse(line);} catch {return;}
  if(msg.type==='agent_end')finish();
  if (msg.type === 'response' && pending.has(msg.id)) {pending.get(msg.id)(msg);pending.delete(msg.id);}
 });
 child.on('close', code => { if (pending.size) {console.error('PI EXIT',code,stdout,stderr);process.exit(1);} });
 return {child, ended, call(type, fields={}) {
  const id = String(++nextId);
  return new Promise((resolve,reject) => {
   const timer = setTimeout(() => { child.kill('SIGKILL'); reject(new Error('RPC timeout '+type+' '+stderr)); }, 60000);
   pending.set(id, msg => {clearTimeout(timer);msg.success ? resolve(msg.data) : reject(new Error(JSON.stringify(msg)));});
   child.stdin.write(JSON.stringify({id,type,...fields})+'\n');
  });
 }, async stop() { const done=new Promise(r=>child.once('exit',r));child.kill('SIGTERM');await done; }};
}
let pi = start();
const state = await pi.call('get_state');
console.log('PI-RPC session',state.sessionId,'model',state.model?.id);
await pi.stop();
const provider = await fixtureProvider('/root/pi-test/config');
pi = start('dross-fixture','fixture');
await pi.call('prompt',{message:'DROSS-PI-CONVERSATION: exercise the protocol fixture.'});
await pi.ended;
if(provider.turns()!==5)console.error('FIXTURE ERROR',JSON.stringify((await pi.call('get_messages')).messages.map(m=>({role:m.role,type:m.type,stopReason:m.stopReason,errorMessage:m.errorMessage,message:m.message,text:m.content?.filter?.(c=>c.type==='text')?.map(c=>c.text)}))));
assert.equal(provider.turns(),5);
const results=(await pi.call('get_messages')).messages.filter(m=>m.role==='toolResult');
assert.deepEqual(results.map(m=>m.toolName),['write','edit','read','bash']);
assert.ok(results.every(m=>!m.isError));
assert.equal(fs.readFileSync('/root/pi-test/agent.txt','utf8'),'after\n');
const fixtureState=await pi.call('get_state');
const bash = await pi.call('bash',{command:'printf "DROSS-PI-SHELL\\n"; cat /proc/version'});
assert.match(bash.output,/DROSS-PI-SHELL/); assert.match(bash.output,/dross/);
const messages = await pi.call('get_messages');
assert.match(JSON.stringify(messages),/DROSS-PI-SHELL/);
await pi.stop();
assert.ok(fs.statSync(session).size > 0);
pi = start('dross-fixture','fixture');
assert.equal((await pi.call('get_state')).sessionId,fixtureState.sessionId);
assert.match(JSON.stringify(await pi.call('get_messages')),/DROSS-PI-SHELL/);
await pi.stop();
console.log('DROSS-PI-RPC PASS shell, read, write, edit, persisted conversation and resumed session');

await provider.close();
