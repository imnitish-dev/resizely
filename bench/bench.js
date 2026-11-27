// Run: npm run build && cd bench && npm install && node bench.js [task filter]
// Needs two photos you supply (any camera photos work):
//   img/large.jpg  a big one, e.g. 24–50 megapixels
//   img/4k.jpg     a 3840x2160 one
// The other formats are made from those on first run (iphone.heic needs macOS's `sips`).
import { execFileSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import { TASKS } from './tasks.js';

const img = (f) => new URL(`img/${f}`, import.meta.url).pathname;
for (const f of ['large.jpg', '4k.jpg']) {
  if (!fs.existsSync(img(f))) { console.error(`Missing bench/img/${f} (see the comment at the top of bench.js).`); process.exit(1); }
}
const sharp = (await import('sharp')).default;
const make = { 'large.png': ['large.jpg', (s) => s.png()], '4k.webp': ['4k.jpg', (s) => s.webp({ quality: 90 })], '4k.avif': ['4k.jpg', (s) => s.avif({ quality: 70 })], '4k.tiff': ['4k.jpg', (s) => s.tiff({ compression: 'lzw' })], '1200.gif': ['4k.jpg', (s) => s.resize(1200).gif()] };
for (const [f, [from, fn]] of Object.entries(make)) if (!fs.existsSync(img(f))) await fn(sharp(img(from))).toFile(img(f));
if (!fs.existsSync(img('iphone.heic')) && process.platform === 'darwin') {
  execFileSync('sips', ['-s', 'format', 'heic', '-z', '3024', '4032', img('large.jpg'), '--out', img('iphone.heic')]); // iPhone 12 MP
}

// How close each output is to sharp's (PSNR; above ~35 dB differences can't be seen).
const raw = (f) => sharp(f).removeAlpha().toColourspace('srgb').raw().toBuffer({ resolveWithObject: true });
async function psnr(a, b) {
  const [x, y] = await Promise.all([raw(a), raw(b)]);
  if (x.info.width !== y.info.width || x.info.height !== y.info.height) return 'size differs';
  let se = 0;
  for (let i = 0; i < x.data.length; i++) se += (x.data[i] - y.data[i]) ** 2;
  return `${(10 * Math.log10(255 ** 2 / (se / x.data.length))).toFixed(0)} dB`;
}

const libs = ['sharp', 'napi-rs', 'resizely'];
const f = (n, d = 0) => n.toLocaleString('en', { maximumFractionDigits: d, minimumFractionDigits: d });
const tmp = fs.mkdtempSync(`${os.tmpdir()}/resizely-bench-`);
console.log('| Task | Library | Time | CPU time | Images/s | Peak memory | Output | vs sharp |\n|---|---|---|---|---|---|---|---|');
const only = process.argv[2]; // optional: run only tasks containing this text, e.g. `node bench.js AVIF`
for (const task of Object.keys(TASKS).filter((t) => !only || t.includes(only))) {
  if (!fs.existsSync(img(TASKS[task][0]))) continue;
  for (const lib of libs) {
    const out = `${tmp}/${lib}`;
    fs.rmSync(out, { force: true });
    const r = JSON.parse(execFileSync(process.execPath, ['run.mjs', lib, task, out], { cwd: new URL('.', import.meta.url) }));
    const name = lib === 'resizely' ? '**resizely**' : lib;
    if (r.error) { console.log(`| ${task} | ${name} | not supported | | | | | |`); continue; }
    const bulk = TASKS[task][3];
    const vs = lib !== 'sharp' && fs.existsSync(`${tmp}/sharp`) ? await psnr(out, `${tmp}/sharp`).catch(() => '—') : '';
    console.log(`| ${task} | ${name} | ${f(r.ms)} ms | ${bulk ? '' : `${f(r.cpuMs)} ms`} | ${f(r.perSec, 1)} | ${f(r.peakMB)} MB | ${f(r.outKB)} KB | ${vs} |`);
  }
  fs.rmSync(`${tmp}/sharp`, { force: true });
}
console.log(`\nNode ${process.version}, ${os.cpus()[0].model}, ${os.cpus().length} cores`);
