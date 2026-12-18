// Records when each keystroke reaches the program running in the pane.
// Usage: node latency.js <outFile>   One line per received chunk: the wall-clock time in ms (sub-millisecond).
const fs = require('fs');
const out = process.argv[2];
process.stdin.setRawMode(true);
process.stdin.resume();
fs.writeFileSync(out, '');
process.stdin.on('data', (d) => { fs.appendFileSync(out, (performance.timeOrigin + performance.now()).toFixed(3) + '\n'); process.stdout.write(d); });
