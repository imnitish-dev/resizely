#!/usr/bin/env node
// Bulk conversion: `resizely photos/ --width 800 --format webp --out thumbs`
import fs from 'node:fs/promises';
import path from 'node:path';
import { parseArgs } from 'node:util';
import { resizeMany, metadata } from '../lib/node.mjs';

const HELP = `Usage: resizely <files or folders...> [options]

  -w, --width <px>       target width (height follows the aspect ratio unless set)
  -h, --height <px>      target height
      --fit <mode>       cover (default) | inside | fill, when both sides are set
  -f, --format <fmt>     jpeg | png | webp | avif | gif | tiff | bmp | ico | qoi | jxl (default: keep)
  -q, --quality <1-100>  JPEG/WebP/AVIF quality (default 80)
  -s, --max-size <size>  largest output, e.g. 200k or 1.5m (lowers JPEG/WebP/AVIF quality to fit)
  -o, --out <dir>        output folder (default: ./resized)

Folders are read one level deep. Inputs are never overwritten.`;

const { values: o, positionals } = parseArgs({
  allowPositionals: true,
  options: {
    width: { type: 'string', short: 'w' }, height: { type: 'string', short: 'h' }, fit: { type: 'string' },
    format: { type: 'string', short: 'f' }, quality: { type: 'string', short: 'q' }, 'max-size': { type: 'string', short: 's' },
    out: { type: 'string', short: 'o', default: 'resized' }, help: { type: 'boolean' },
  },
});
if (o.help || positionals.length === 0) { console.log(HELP); process.exit(o.help ? 0 : 1); }
const num = (v) => (v === undefined ? undefined : Number(v));
// 200k, 1.5m or plain bytes
const bytes = (v) => (v === undefined ? undefined : Math.round(parseFloat(v) * ({ k: 1e3, m: 1e6 }[v.slice(-1).toLowerCase()] ?? 1)));
const options = { width: num(o.width), height: num(o.height), fit: o.fit, format: o.format, quality: num(o.quality), maxSize: bytes(o['max-size']) };

const files = [];
for (const p of positionals) {
  if ((await fs.stat(p)).isDirectory()) {
    for (const e of await fs.readdir(p, { withFileTypes: true })) if (e.isFile() && !e.name.startsWith('.')) files.push(path.join(p, e.name));
  } else files.push(p);
}
await fs.mkdir(o.out, { recursive: true });
// photo.heic and photo.png would both become photo.jpg: keep the old extension when names clash.
const seen = new Map();
for (const f of files) seen.set(path.parse(f).name, (seen.get(path.parse(f).name) ?? 0) + 1);
const stem = (f) => (seen.get(path.parse(f).name) > 1 ? path.basename(f) : path.parse(f).name);

const ext = { jpeg: 'jpg', tiff: 'tif' };
let done = 0, failed = 0, bytesIn = 0, bytesOut = 0;
const start = performance.now();
for (let i = 0; i < files.length; i += 64) { // in batches, so memory stays bounded on huge folders
  const batch = files.slice(i, i + 64);
  const inputs = await Promise.all(batch.map((f) => fs.readFile(f)));
  const outputs = await resizeMany(inputs, options);
  for (const [j, out] of outputs.entries()) {
    const file = batch[j];
    if (out instanceof Error) { failed++; console.error(`✗ ${file}: ${out.message}`); continue; }
    const format = metadata(out).format;
    const dest = path.join(o.out, `${stem(file)}.${ext[format] ?? format}`);
    if (path.resolve(dest) === path.resolve(file)) { failed++; console.error(`✗ ${file}: output would overwrite the input; pick another --out`); continue; }
    await fs.writeFile(dest, out);
    done++; bytesIn += inputs[j].length; bytesOut += out.length;
  }
}
const mb = (n) => `${(n / 1e6).toFixed(1)} MB`;
console.log(`${done} converted${failed ? `, ${failed} failed` : ''} in ${((performance.now() - start) / 1000).toFixed(1)} s (${mb(bytesIn)} → ${mb(bytesOut)}) → ${o.out}/`);
process.exitCode = failed ? 1 : 0;
