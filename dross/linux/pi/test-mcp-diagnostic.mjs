// Host-only validation of the recorder against the actual pinned extension source.
// This is not Dross runtime acceptance. Pass the extension .ts file as argv[2].
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import net from 'node:net';
import {pathToFileURL} from 'node:url';
import {diagnosticExtension} from './tests/mcp-diagnostic.mjs';
const dir=fs.mkdtempSync(path.join(os.tmpdir(),'dross-mcp-recorder-'));
process.env.PI_CODING_AGENT_DIR=dir;process.env.WEBB3_STATE_DIR=dir;
delete process.env.WEBB3_RESIDENT;delete process.env.WEBB3_SOCK;
const peers=new Set();
const server=net.createServer(socket=>{
 peers.add(socket);socket.once('close',()=>peers.delete(socket));let buffer='';socket.setEncoding('utf8');
 socket.on('data',bytes=>{buffer+=bytes;for(;;){const i=buffer.indexOf('\n');if(i<0)return;const msg=JSON.parse(buffer.slice(0,i));buffer=buffer.slice(i+1);if(msg.t!=='mcp')continue;
  const result=msg.request.method==='tools/list'?{tools:[{name:'fixture_echo',description:'Unit echo',inputSchema:{type:'object'}}]}:{content:[{type:'text',text:'echo'}]};
  socket.write(JSON.stringify({response:{id:msg.request.id,result}})+'\n');
 }});
});
await new Promise(resolve=>server.listen(path.join(dir,'daemon.sock'),resolve));
const source=diagnosticExtension(fs.readFileSync(process.argv[2],'utf8'));
const filename=path.join(dir,'extension.ts');fs.writeFileSync(filename,source);
const events=new Map(),tools=new Map();
try{
 const extension=await import(pathToFileURL(filename));extension.default({on:(name,fn)=>events.set(name,fn),appendEntry(){},registerTool:tool=>tools.set(tool.name,tool)});
 await events.get('session_start')({}, {sessionManager:{getSessionId:()=> 'unit',getEntries:()=>[]},isIdle:()=>true});
 const result=await tools.get('mcp__webb3__fixture_echo').execute('unit-call',{});
 assert.equal(result.content[0].text,'echo');
 const snapshot=path.join(dir,'mcp-diagnostic.json');assert.equal(fs.existsSync(snapshot),false,'no per-call snapshot writes');
 process.emit('SIGUSR2');const stages=JSON.parse(fs.readFileSync(snapshot,'utf8')).filter(e=>e.method==='tools/call');
 for(const event of ['opening','opened','sending','flushed','data','finish'])assert.ok(stages.some(e=>e.event===event),event);
 assert.ok(stages.some(e=>e.event==='finish'&&typeof e.responseId==='number'));
 assert.ok(stages.every(e=>Number.isInteger(e.ms)&&e.ms>0));
 console.log('PASS host recorder: actual extension MCP round trip and failure-only snapshot');
}finally{
 await events.get('session_shutdown')?.();process.removeAllListeners('SIGUSR2');
 for(const peer of peers)peer.destroy();await new Promise(resolve=>server.close(resolve));
}
