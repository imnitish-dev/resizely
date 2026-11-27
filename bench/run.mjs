// One library, one task, in its own process (so peak memory is that library's alone).
// Usage: node run.mjs <sharp|napi-rs|resizely> <task> [out-file]
import fs from 'node:fs';
import { TASKS } from './tasks.js';

const [lib, task, outFile] = process.argv.slice(2);
const [file, width, format, bulk] = TASKS[task];
const input = fs.readFileSync(new URL(`img/${file}`, import.meta.url));

let run, many;
if (lib === 'sharp') {
  const sharp = (await import('sharp')).default;
  run = () => { const s = sharp(input).resize(width); return (['png', 'gif', 'tiff'].includes(format) ? s[format]() : s[format]({ quality: 80 })).toBuffer(); };
  many = (n) => Promise.all(Array.from({ length: n }, run));
} else if (lib === 'napi-rs') {
  const { Transformer } = await import('@napi-rs/image');
  run = () => { const t = new Transformer(input).resize(width); return format === 'png' ? t.png() : format === 'jpeg' ? t.jpeg(80) : t[format](80); };
  many = (n) => Promise.all(Array.from({ length: n }, run));
} else {
  const { resize, resizeMany } = await import('resizely');
  run = () => resize(input, { width, format, quality: 80 });
  many = (n) => resizeMany(Array(n).fill(input), { width, format, quality: 80 });
}

let out;
try { out = await run(); } catch (e) { console.log(JSON.stringify({ lib, task, error: e.message.split('\n')[0] })); process.exit(0); }
if (outFile) fs.writeFileSync(outFile, out);
await run();
const cpu0 = process.cpuUsage();
let result;
if (bulk) { // one batch of `bulk` images: total wall time
  const s = performance.now();
  await many(bulk);
  const ms = performance.now() - s;
  result = { ms, cpuMs: 0, perSec: bulk / (ms / 1000) };
} else {
  const times = [];
  for (let i = 0; i < 7; i++) { const s = performance.now(); await run(); times.push(performance.now() - s); }
  times.sort((a, b) => a - b);
  const c = process.cpuUsage(cpu0);
  const cpuMs = (c.user + c.system) / 1000 / 7;
  const s = performance.now();
  await Promise.all(Array.from({ length: 16 }, run)); // 16 at once: throughput and peak memory under load
  result = { ms: times[3], cpuMs, perSec: 16 / ((performance.now() - s) / 1000) };
}
console.log(JSON.stringify({ lib, task, ...result, peakMB: process.resourceUsage().maxRSS / 1024, outKB: out.length / 1024 }));
