// One library, one task, in its own process (so peak memory is that library's alone).
// Usage: node run.mjs <sharp|napi-rs|resizely> <task>
import fs from 'node:fs';

const [lib, task] = process.argv.slice(2);
const TASKS = {
  'large JPEG → 800px JPEG': ['large.jpg', 800, 'jpeg'],
  'large JPEG → 800px WebP': ['large.jpg', 800, 'webp'],
  '4K JPEG → 1920px JPEG': ['4k.jpg', 1920, 'jpeg'],
  'large PNG → 800px PNG': ['large.png', 800, 'png'],
};
const [file, width, format] = TASKS[task];
const input = fs.readFileSync(new URL(`img/${file}`, import.meta.url));

let run;
if (lib === 'sharp') {
  const sharp = (await import('sharp')).default;
  run = () => { const s = sharp(input).resize(width); return (format === 'png' ? s.png() : s[format]({ quality: 80 })).toBuffer(); };
} else if (lib === 'napi-rs') {
  const { Transformer } = await import('@napi-rs/image');
  run = () => { const t = new Transformer(input).resize(width); return format === 'png' ? t.png() : t[format](80); };
} else {
  const { resize } = await import('resizely');
  run = () => resize(input, { width, format, quality: 80 });
}

const out = await run();
await run();
const times = [];
const cpu0 = process.cpuUsage();
for (let i = 0; i < 7; i++) { const s = performance.now(); await run(); times.push(performance.now() - s); }
const cpu = process.cpuUsage(cpu0);
times.sort((a, b) => a - b);
const s = performance.now();
await Promise.all(Array.from({ length: 16 }, run)); // 16 at once: throughput and peak memory under load
const perSec = 16 / ((performance.now() - s) / 1000);
console.log(JSON.stringify({
  lib, task, ms: times[3], cpuMs: (cpu.user + cpu.system) / 1000 / 7, perSec,
  peakMB: process.resourceUsage().maxRSS / 1024, outKB: out.length / 1024,
}));
