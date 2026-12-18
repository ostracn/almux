// Fills a terminal pane with output as fast as the terminal will take it.
// Usage: node flood.js <id> <outDir>   (runs until killed)
// Writes <outDir>/<id>.json once a second: bytes handed to the terminal and a timestamp.
const fs = require('fs'), path = require('path');
const [id, dir] = process.argv.slice(2);
const line = '0123456789 abcdefghijklmnopqrstuvwxyz ABCDEFGHIJKLMNOPQRSTUVWXYZ the quick brown fox jumps\r\n';
const chunk = line.repeat(700); // about 64 KB per write
let bytes = 0;
const t0 = Date.now();
function pump() {
  const ok = process.stdout.write(chunk);
  bytes += chunk.length;
  if (ok) setImmediate(pump); else process.stdout.once('drain', pump);
}
setInterval(() => fs.writeFileSync(path.join(dir, id + '.json'), JSON.stringify({ bytes, ms: Date.now() - t0, t: Date.now() })), 1000);
pump();
