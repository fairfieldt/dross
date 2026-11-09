import assert from 'node:assert/strict';
import {lookup,Resolver} from 'node:dns/promises';
import dgram from 'node:dgram';
import tls from 'node:tls';
import crypto from 'node:crypto';
import http from 'node:http';
assert.equal((await lookup('localhost',{family:4})).address,'127.0.0.1');
const dns=dgram.createSocket('udp4');await new Promise(r=>dns.bind(0,'127.0.0.1',r));
dns.on('message',(q,peer)=>{
 // One deterministic A answer, preserving the client's transaction and question.
 const h=Buffer.from(q.subarray(0,12));h.writeUInt16BE(0x8180,2);h.writeUInt16BE(1,6);h.writeUInt16BE(0,8);h.writeUInt16BE(0,10);
 let end=12;while(q[end])end+=1+q[end];end+=5;
 dns.send(Buffer.concat([h,q.subarray(12,end),Buffer.from('c00c000100010000000100047f000001','hex')]),peer.port,peer.address);
});
try{const resolver=new Resolver();resolver.setServers(['127.0.0.1:'+dns.address().port]);assert.deepEqual(await resolver.resolve4('fixture.test'),['127.0.0.1']);}finally{dns.close();}
// Generate a test-only CA/server certificate in memory; no account credentials.
const der=(tag,...pieces)=>{
 const b=Buffer.concat(pieces.map(p=>Buffer.isBuffer(p)?p:Buffer.from(p)));
 let n=b.length,ls=[];while(n){ls.unshift(n&255);n>>>=8;}
 return Buffer.concat([Buffer.from([tag,...(b.length<128?[b.length]:[0x80|ls.length,...ls])]),b]);
};
const seq=(...b)=>der(0x30,...b),oid=h=>der(6,Buffer.from(h,'hex'));
const algorithm=seq(oid('2a864886f70d01010b'),der(5));
const name=seq(der(0x31,seq(oid('550403'),der(12,'localhost'))));
const {privateKey,publicKey}=crypto.generateKeyPairSync('rsa',{modulusLength:2048});
const tbs=seq(der(0xa0,der(2,[2])),der(2,[1]),algorithm,name,seq(der(23,'261101000000Z'),der(23,'301101000000Z')),name,publicKey.export({type:'spki',format:'der'}),der(0xa3,seq(seq(oid('551d13'),der(1,[255]),der(4,seq(der(1,[255])))),seq(oid('551d11'),der(4,seq(der(0x82,'localhost')))))));
const certDer=seq(tbs,algorithm,der(3,Buffer.from([0]),crypto.sign('sha256',tbs,privateKey)));
const cert='-----BEGIN CERTIFICATE-----\n'+certDer.toString('base64').match(/.{1,64}/g).join('\n')+'\n-----END CERTIFICATE-----\n';
const server=tls.createServer({key:privateKey.export({type:'pkcs8',format:'pem'}),cert},s=>s.on('data',b=>s.end(b)));
await new Promise(r=>server.listen(0,'127.0.0.1',r));
try{
 await new Promise((resolve,reject)=>{
  const s=tls.connect({host:'127.0.0.1',port:server.address().port,servername:'localhost',ca:cert},()=>{assert.equal(s.authorized,true);s.write('verified TLS');});
  let data='';s.on('data',b=>data+=b);s.on('end',()=>{assert.equal(data,'verified TLS');resolve();});s.on('error',reject);s.setTimeout(10000,()=>s.destroy(Error('TLS timeout')));
 });
}finally{await new Promise(r=>server.close(r));}
const httpServer=http.createServer((req,res)=>res.end('HTTP fetch'));
await new Promise(r=>httpServer.listen(0,'127.0.0.1',r));
try{assert.equal(await (await fetch(`http://127.0.0.1:${httpServer.address().port}`)).text(),'HTTP fetch');}finally{httpServer.closeAllConnections();await new Promise(r=>httpServer.close(r));}
console.log('DROSS-NODE-NET PASS host lookup, c-ares DNS/UDP and verified TLS/TCP');
