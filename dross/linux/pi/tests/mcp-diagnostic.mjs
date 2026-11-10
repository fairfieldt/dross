// Failure-only snapshot in the synthetic guest. No I/O is added along the MCP path.
export function diagnosticExtension(source) {
 const edit=(from,to)=>{if(!source.includes(from))throw Error('Pinned extension changed: '+from);source=source.replace(from,to);};
 edit('export default function (pi: any) {',`export default function (pi: any) {
  const mcpTrace: any[] = [];
  const traceMcp = (event: string, request: any, detail: any = {}) => mcpTrace.push({event, ms: Date.now(), id: request.id, method: request.method, ...detail});
  process.on('SIGUSR2', () => fs.writeFileSync(path.join(process.env.PI_CODING_AGENT_DIR!, 'mcp-diagnostic.json'), JSON.stringify(mcpTrace)));
 `);
 const start=source.indexOf('  const mcp = async '),end=source.indexOf('  let registered = false;',start);
 if(start<0||end<0)throw Error('Pinned MCP implementation missing');
 let body=source.slice(start,end);
 const patch=(from,to)=>{if(!body.includes(from))throw Error('Pinned MCP changed: '+from);body=body.replace(from,to);};
 patch('const deadline = Date.now() + 5000;',`traceMcp('opening', request); const deadline = Date.now() + 5000;`);
 patch('s = await openLocal(DAEMON_SOCK); break;',`s = await openLocal(DAEMON_SOCK); traceMcp('opened', request); break;`);
 patch('clearTimeout(timer);',`traceMcp('finish', request, {error: error?.message, responseId: response?.id}); clearTimeout(timer);`);
 patch('buf += d;',`traceMcp('data', request, {bytes: d.length}); buf += d;`);
 patch('s.write(JSON.stringify',`traceMcp('sending', request); s.write(JSON.stringify`);
 patch('+ "\\n");',`+ "\\n", () => traceMcp('flushed', request));`);
 return source.slice(0,start)+body+source.slice(end);
}
