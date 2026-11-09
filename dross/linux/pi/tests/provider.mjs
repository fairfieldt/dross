// A deterministic, loopback-only protocol fixture, never an actual provider.
import http from 'node:http';
import fs from 'node:fs';
import assert from 'node:assert/strict';
export async function fixtureProvider(config, webb = false) {
 let turn=0;
 const actions=[['write',{path:'agent.txt',content:'before\n'}],['edit',{path:'agent.txt',oldText:'before',newText:'after'}],['read',{path:'agent.txt'}],['bash',{command:'cat agent.txt; printf DROSS-PI-AGENT-TOOL'}]];
 const server=http.createServer((req,res)=>{
  let bytes='';req.on('data',b=>bytes+=b);req.on('end',()=>{
   const body=JSON.parse(bytes);assert.equal(body.model,'fixture');assert.match(JSON.stringify(body.messages),/DROSS-PI-CONVERSATION/);
   res.writeHead(200,{'content-type':'text/event-stream'});
   const send=(delta,finish_reason=null)=>res.write('data: '+JSON.stringify({id:'fixture-'+turn,object:'chat.completion.chunk',created:1794000000,model:'fixture',choices:[{index:0,delta,finish_reason}]})+'\n\n');
   if(webb && actions.length===4){const tool=body.tools?.map(t=>t.function?.name).find(n=>n?.endsWith('fixture_echo'));assert.ok(tool,'actual Webb3 tool is registered in pi');actions.push([tool,{value:'DROSS-WEBB-MCP-ECHO'}]);}
   if(turn<actions.length){const [name,args]=actions[turn];send({role:'assistant',tool_calls:[{index:0,id:'call-'+turn,type:'function',function:{name,arguments:JSON.stringify(args)}}]});send({},'tool_calls');}
   else{send({role:'assistant',content:'DROSS-PI-CONVERSATION complete.'});send({},'stop');}
   turn++;res.end('data: [DONE]\n\n');
  });
 });
 await new Promise(r=>server.listen(0,'127.0.0.1',r));
 fs.mkdirSync(config,{recursive:true});fs.writeFileSync(config+'/models.json',JSON.stringify({providers:{'dross-fixture':{baseUrl:`http://127.0.0.1:${server.address().port}/v1`,api:'openai-completions',apiKey:'hermetic-fixture-not-a-credential',models:[{id:'fixture',name:'Protocol fixture',reasoning:false,input:['text'],cost:{input:0,output:0,cacheRead:0,cacheWrite:0},contextWindow:32000,maxTokens:1024}]}}}));
 return {turns:()=>turn,async close(){server.closeAllConnections();await new Promise(r=>server.close(r));}};
}
