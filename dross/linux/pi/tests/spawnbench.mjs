// Child process start cost against the parent's resident memory, as pi starts a shell for each tool call:
// child_process.spawn of /bin/true and of `sh -c true`, 20 each, before and after 150 MiB of touched buffers.
import { spawn } from 'node:child_process';

function run(command, args) {
  return new Promise((resolve, reject) => {
    const child = spawn(command, args, { stdio: 'ignore' });
    child.on('error', reject);
    child.on('exit', (code) => (code === 0 ? resolve() : reject(new Error(`${command} exited ${code}`))));
  });
}

async function bench(label, command, args, n) {
  const start = performance.now();
  for (let i = 0; i < n; i++) await run(command, args);
  const each = (performance.now() - start) / n;
  const rss = Math.round(process.memoryUsage().rss / (1 << 20));
  console.log(`DROSS-SPAWNBENCH ${label} rss=${rss}MiB n=${n} ms_each=${each.toFixed(3)}`);
}

await bench('baseline /bin/true', '/bin/true', [], 20);
await bench('baseline sh -c true', '/bin/sh', ['-c', 'true'], 20);
const keep = [];
for (let i = 0; i < 150; i++) {
  const b = Buffer.alloc(1 << 20);
  for (let j = 0; j < b.length; j += 4096) b[j] = 1;
  keep.push(b);
}
await bench('150MiB /bin/true', '/bin/true', [], 20);
await bench('150MiB sh -c true', '/bin/sh', ['-c', 'true'], 20);
console.log(`DROSS-SPAWNBENCH done ${keep.length}`);
