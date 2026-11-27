// Run: npm run build && cd bench && npm install && node bench.js
// Needs two photos you supply (any camera photos work):
//   img/large.jpg  a big one, e.g. 24–50 megapixels
//   img/4k.jpg     a 3840x2160 one
// img/large.png is made from large.jpg on first run.
import { execFileSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';

const img = (f) => new URL(`img/${f}`, import.meta.url);
for (const f of ['large.jpg', '4k.jpg']) {
  if (!fs.existsSync(img(f))) { console.error(`Missing bench/img/${f} (see the comment at the top of bench.js).`); process.exit(1); }
}
if (!fs.existsSync(img('large.png'))) {
  const sharp = (await import('sharp')).default;
  await sharp(fs.readFileSync(img('large.jpg'))).png().toFile(img('large.png').pathname);
}

const tasks = ['large JPEG → 800px JPEG', 'large JPEG → 800px WebP', '4K JPEG → 1920px JPEG', 'large PNG → 800px PNG'];
const libs = ['sharp', 'napi-rs', 'resizely'];
const f = (n, d = 0) => n.toFixed(d);
console.log('| Task | Library | Time (one image) | CPU time | Images/s (16 at once) | Peak memory (16 at once) |\n|---|---|---|---|---|---|');
for (const task of tasks) {
  for (const lib of libs) {
    const r = JSON.parse(execFileSync(process.execPath, ['run.mjs', lib, task], { cwd: new URL('.', import.meta.url) }));
    console.log(`| ${task} | ${lib === 'resizely' ? '**resizely**' : lib} | ${f(r.ms)} ms | ${f(r.cpuMs)} ms | ${f(r.perSec, 1)} | ${f(r.peakMB)} MB |`);
  }
}
console.log(`\nNode ${process.version}, ${os.cpus()[0].model}, ${os.cpus().length} cores`);
