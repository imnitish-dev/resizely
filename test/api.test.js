import { test } from 'node:test';
import assert from 'node:assert/strict';
import { createRequire } from 'node:module';
import fs from 'node:fs';
import { fileURLToPath } from 'node:url';
import zlib from 'node:zlib';
import { resize, resizeSync, resizeMany, metadata, backend } from 'resizely';

const fixture = (f) => fs.readFileSync(new URL(`fixtures/${f}`, import.meta.url));
const jpg = fixture('photo.jpg'); // 600x400
const png = fixture('photo.png'); // 600x400

// A w*h RGBA PNG, built by hand so the test needs no image library.
function rgbaPng(w, h, pixel) {
  const crcTable = Array.from({ length: 256 }, (_, n) => { let c = n; for (let k = 0; k < 8; k++) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1; return c >>> 0; });
  const crc = (b) => { let c = 0xffffffff; for (const x of b) c = crcTable[(c ^ x) & 0xff] ^ (c >>> 8); return (c ^ 0xffffffff) >>> 0; };
  const chunk = (type, data) => {
    const td = Buffer.concat([Buffer.from(type), data]);
    const len = Buffer.alloc(4); len.writeUInt32BE(data.length);
    const c = Buffer.alloc(4); c.writeUInt32BE(crc(td));
    return Buffer.concat([len, td, c]);
  };
  const ihdr = Buffer.alloc(13); ihdr.writeUInt32BE(w, 0); ihdr.writeUInt32BE(h, 4); ihdr.set([8, 6, 0, 0, 0], 8);
  const raw = Buffer.alloc((w * 4 + 1) * h);
  for (let y = 0; y < h; y++) for (let x = 0; x < w; x++) raw.set(pixel(x, y), y * (w * 4 + 1) + 1 + x * 4);
  return Buffer.concat([Buffer.from('\x89PNG\r\n\x1a\n', 'latin1'), chunk('IHDR', ihdr), chunk('IDAT', zlib.deflateSync(raw)), chunk('IEND', Buffer.alloc(0))]);
}

test(`backend is ${backend}`, () => {
  assert.ok(['native', 'wasm'].includes(backend));
  // CI sets this so a missing or broken native binary fails loudly instead of silently using WASM.
  if (process.env.RESIZELY_EXPECT) assert.equal(backend, process.env.RESIZELY_EXPECT);
});

test('metadata reads the header', () => {
  assert.deepEqual(metadata(jpg), { format: 'jpeg', width: 600, height: 400, hasAlpha: false, orientation: 1 });
  assert.deepEqual(metadata(png), { format: 'png', width: 600, height: 400, hasAlpha: false, orientation: 1 });
  assert.deepEqual(metadata(rgbaPng(3, 2, () => [1, 2, 3, 4])), { format: 'png', width: 3, height: 2, hasAlpha: true, orientation: 1 });
});

test('resize: sizes for every fit', async () => {
  const size = async (o) => { const m = metadata(await resize(jpg, o)); return [m.width, m.height]; };
  assert.deepEqual(await size({ width: 300 }), [300, 200]);
  assert.deepEqual(await size({ height: 100 }), [150, 100]);
  assert.deepEqual(await size({ width: 100, height: 100 }), [100, 100]); // cover (default)
  assert.deepEqual(await size({ width: 100, height: 100, fit: 'inside' }), [100, 67]);
  assert.deepEqual(await size({ width: 50, height: 120, fit: 'fill' }), [50, 120]);
  assert.deepEqual(await size({ width: 1200 }), [1200, 800]); // enlarging works too
});

test('converts between JPEG, PNG and WebP', async () => {
  for (const input of [jpg, png, rgbaPng(40, 30, (x) => [x * 6, 0, 0, x < 20 ? 255 : 0])]) {
    for (const format of ['jpeg', 'png', 'webp']) {
      const out = await resize(input, { width: 20, format });
      assert.equal(metadata(out).format, format);
      assert.equal(metadata(out).width, 20);
      metadata(resizeSync(out, { width: 10, format: 'png' })); // every output decodes again
    }
  }
});

test('output keeps the input format by default; alpha survives PNG and WebP', async () => {
  assert.equal(metadata(await resize(jpg, { width: 50 })).format, 'jpeg');
  const transparent = rgbaPng(40, 40, () => [0, 0, 0, 0]);
  assert.equal(metadata(await resize(transparent, { width: 20 })).hasAlpha, true);
  assert.equal(metadata(await resize(transparent, { width: 20, format: 'webp' })).hasAlpha, true);
});

// Insert an EXIF APP1 segment with the given orientation right after the JPEG's SOI marker.
function withOrientation(jpeg, o) {
  const tiff = Buffer.from([0x49, 0x49, 0x2a, 0, 8, 0, 0, 0, 1, 0, 0x12, 0x01, 3, 0, 1, 0, 0, 0, o, 0, 0, 0, 0, 0, 0, 0]);
  const body = Buffer.concat([Buffer.from('Exif\0\0', 'latin1'), tiff]);
  const head = Buffer.from([0xff, 0xe1, 0, 0]); head.writeUInt16BE(body.length + 2, 2);
  return Buffer.concat([jpeg.subarray(0, 2), head, body, jpeg.subarray(2)]);
}

test('EXIF orientation: phone photos come out upright', async () => {
  const rotated = withOrientation(jpg, 6); // stored 600x400, displayed 400x600
  assert.deepEqual(metadata(rotated), { format: 'jpeg', width: 400, height: 600, hasAlpha: false, orientation: 6 });
  const out = metadata(await resize(rotated, { width: 100 }));
  assert.deepEqual([out.width, out.height, out.orientation], [100, 150, 1]);
  const box = metadata(await resize(rotated, { width: 300, height: 100, fit: 'inside' }));
  assert.deepEqual([box.width, box.height], [67, 100]);
});

test('quality changes JPEG size', async () => {
  const lo = await resize(jpg, { width: 300, quality: 30 });
  const hi = await resize(jpg, { width: 300, quality: 95 });
  assert.ok(lo.length < hi.length, `${lo.length} < ${hi.length}`);
});

test('maxSize: highest quality that fits, clear error when nothing fits', async () => {
  for (const format of ['jpeg', 'webp']) {
    const full = await resize(jpg, { format, quality: 90 });
    const limit = Math.floor(full.length * 0.6);
    const fit = await resize(jpg, { format, quality: 90, maxSize: limit });
    assert.ok(fit.length <= limit, `${format}: ${fit.length} > ${limit}`);
    assert.ok(fit.length > limit * 0.7, `${format}: ${fit.length} is far under ${limit}`);
    assert.equal((await resize(jpg, { format, quality: 90, maxSize: full.length })).length, full.length);
  }
  await assert.rejects(resize(jpg, { format: 'jpeg', maxSize: 100 }), /can.t fit 600x400 jpeg in 100 bytes/);
  await assert.rejects(resize(jpg, { format: 'png', maxSize: 100 }), /can.t fit/);
});

test('clear errors for bad input and options', async () => {
  await assert.rejects(resize(Buffer.from('not an image'), { width: 10 }), /unsupported input/);
  await assert.rejects(resize(jpg.subarray(0, 300), { width: 10 }), /invalid JPEG/);
  await assert.rejects(resize(jpg, { width: 10, format: 'xyz' }), /unknown format/);
  await assert.rejects(resize(jpg, { width: 10, format: 'svg' }), /can be read but not written/);
  await assert.rejects(resize(jpg, { width: 10, fit: 'contain' }), /unknown fit/);
  await assert.rejects(resize(jpg, { width: 10, quality: 0 }), /quality/);
  assert.throws(() => resizeSync('a string'), /Buffer, Uint8Array or ArrayBuffer/);
});

// Pixels of an uncompressed BMP (what we write): [[r,g,b,a?], ...] row by row from the top.
function bmpPixels(b) {
  const dv = new DataView(b.buffer, b.byteOffset, b.byteLength);
  const off = dv.getUint32(10, true), w = dv.getInt32(18, true), hRaw = dv.getInt32(22, true), bpp = dv.getUint16(28, true) / 8;
  const h = Math.abs(hRaw), stride = Math.ceil((w * bpp) / 4) * 4, rows = [];
  for (let y = 0; y < h; y++) {
    const row = off + (hRaw > 0 ? h - 1 - y : y) * stride;
    for (let x = 0; x < w; x++) { const i = row + x * bpp; rows.push(bpp === 4 ? [b[i + 2], b[i + 1], b[i], b[i + 3]] : [b[i + 2], b[i + 1], b[i]]); }
  }
  return { w, h, px: (x, y) => rows[y * w + x] };
}
const pick = (m) => ({ width: m.width, height: m.height });
const solid = (w, h, rgba) => rgbaPng(w, h, () => rgba);

test('rotate: quarter turns swap the box like sharp, other angles grow the canvas', async () => {
  assert.deepEqual(pick(metadata(await resize(jpg, { width: 300, rotate: 90 }))), { width: 300, height: 450 });
  assert.deepEqual(pick(metadata(await resize(jpg, { width: 300, rotate: -270 }))), { width: 300, height: 450 });
  assert.deepEqual(pick(metadata(await resize(jpg, { width: 300, rotate: 180 }))), { width: 300, height: 200 });
  const r = metadata(await resize(jpg, { width: 300, rotate: 45, format: 'png', background: '#0000' }));
  assert.deepEqual([r.width, r.height, r.hasAlpha], [354, 354, true]);
  // A 2x1 red|blue strip turned 90° clockwise: red on top.
  const strip = rgbaPng(2, 1, (x) => (x ? [0, 0, 255, 255] : [255, 0, 0, 255]));
  const t = bmpPixels(await resize(strip, { rotate: 90, format: 'bmp' }));
  assert.deepEqual([t.w, t.h, t.px(0, 0).slice(0, 3), t.px(0, 1).slice(0, 3)], [1, 2, [255, 0, 0], [0, 0, 255]]);
});

test('flip, flop, grayscale and colour adjustments', async () => {
  const strip = rgbaPng(2, 2, (x, y) => [x ? 255 : 0, y ? 255 : 0, 100, 255]);
  const at = async (o, x, y) => bmpPixels(await resize(strip, { ...o, format: 'bmp' })).px(x, y).slice(0, 3);
  assert.deepEqual(await at({ flop: true }, 0, 0), [255, 0, 100]);
  assert.deepEqual(await at({ flip: true }, 0, 0), [0, 255, 100]);
  const [r, g, b] = await at({ grayscale: true }, 1, 0);
  assert.ok(r === g && g === b, `${r},${g},${b}`);
  assert.deepEqual(await at({ brightness: 0 }, 1, 1), [0, 0, 0]);
  assert.deepEqual(await at({ contrast: 0 }, 1, 1), [128, 128, 128]);
  assert.deepEqual(await at({ hue: 360, saturation: 1, brightness: 1 }, 1, 0), [255, 0, 100]);
});

test('blur and sharpen change the image; bad values are rejected', async () => {
  const plain = await resize(jpg, { width: 200, format: 'png' });
  assert.notDeepEqual(await resize(jpg, { width: 200, format: 'png', blur: 3 }), plain);
  assert.notDeepEqual(await resize(jpg, { width: 200, format: 'png', sharpen: 1 }), plain);
  await assert.rejects(resize(jpg, { blur: 0 }), /blur must be a positive number/);
  await assert.rejects(resize(jpg, { brightness: -1 }), /brightness must be 0 or more/);
  await assert.rejects(resize(jpg, { rotate: 30, background: 'red' }), /bad colour/);
});

test('composite: overlays by gravity or position, with opacity and transparency', async () => {
  const base = solid(4, 4, [255, 0, 0, 255]);
  const dot = solid(2, 2, [0, 0, 255, 255]);
  const out = async (composite) => bmpPixels(await resize(base, { format: 'bmp', composite }));
  const se = await out([{ input: dot, gravity: 'southeast' }]);
  assert.deepEqual([se.px(3, 3).slice(0, 3), se.px(0, 0).slice(0, 3), se.px(1, 1).slice(0, 3)], [[0, 0, 255], [255, 0, 0], [255, 0, 0]]);
  const at = await out([{ input: dot, left: 3, top: -1 }]); // clipped to the canvas
  assert.deepEqual([at.px(3, 0).slice(0, 3), at.px(2, 0).slice(0, 3)], [[0, 0, 255], [255, 0, 0]]);
  const half = await out([{ input: dot, opacity: 0.5 }]);
  assert.deepEqual(half.px(1, 1).slice(0, 3), [128, 0, 128]);
  const clear = await out([{ input: solid(2, 2, [0, 0, 255, 0]) }]);
  assert.deepEqual(clear.px(1, 1).slice(0, 3), [255, 0, 0]);
  await assert.rejects(resize(base, { composite: [{ input: dot, gravity: 'middle' }] }), /unknown gravity/);
});

test('keepMetadata: EXIF kept with orientation reset to upright; dropped by default', async () => {
  const rotated = withOrientation(jpg, 6);
  const tiff = Buffer.from('II*\0', 'latin1');
  for (const format of ['jpeg', 'png', 'webp', 'avif']) {
    const out = Buffer.from(await resize(rotated, { width: 100, format, keepMetadata: true }));
    assert.ok(out.includes(tiff), `${format} has EXIF`);
    const m = metadata(out);
    assert.deepEqual([m.width, m.height, m.orientation], [100, 150, 1], format);
    assert.ok(!Buffer.from(await resize(rotated, { width: 100, format })).includes(tiff), `${format} drops EXIF by default`);
  }
  for (const f of backend === 'wasm' ? ['small.heic'] : ['small.heic', 'small.avif']) { // no AVIF decoding in WASM yet
    const out = Buffer.from(await resize(fixture(f), { format: 'jpeg', keepMetadata: true }));
    assert.ok(out.includes(Buffer.from('Exif\0\0', 'latin1')), `${f} EXIF carried into JPEG`);
  }
});

// Frame durations in ms of an animated GIF (graphic control extensions) or WebP (ANMF chunks).
function frameDurations(b) {
  b = Buffer.from(b);
  const out = [];
  if (b.subarray(0, 3).toString() === 'GIF') {
    for (let i = b.indexOf(Buffer.from([0x21, 0xf9, 0x04])); i >= 0; i = b.indexOf(Buffer.from([0x21, 0xf9, 0x04]), i + 1)) out.push(b.readUInt16LE(i + 4) * 10);
  } else {
    for (let i = b.indexOf('ANMF'); i >= 0; i = b.indexOf('ANMF', i + 1)) out.push(b.readUIntLE(i + 8 + 12, 3));
  }
  return out;
}

test('animated GIF and WebP: every frame resized, durations kept', async () => {
  for (const input of [fixture('anim.gif'), fixture('anim.webp')]) {
    for (const format of ['gif', 'webp']) {
      const out = await resize(input, { width: 20, format, animated: true });
      assert.deepEqual(frameDurations(out), [100, 200, 300], `${metadata(input).format} -> ${format}`);
      assert.deepEqual(pick(metadata(out)), { width: 20, height: 10 });
    }
    // Without `animated`, or to a still format: the first frame.
    assert.deepEqual(frameDurations(await resize(input, { width: 20, format: 'webp' })), []);
    assert.deepEqual(bmpPixels(await resize(input, { width: 20, format: 'bmp' })).px(5, 5).slice(0, 3), [255, 0, 0]);
  }
  const edited = await resize(fixture('anim.gif'), { width: 20, format: 'gif', animated: true, rotate: 90 });
  assert.deepEqual(pick(metadata(edited)), { width: 20, height: 40 });
});

// A PDF with one filled rectangle per page: [[width, height, [r, g, b]], ...] (sizes in points).
function pdf(pages) {
  const objs = ['<< /Type /Catalog /Pages 2 0 R >>', `<< /Type /Pages /Count ${pages.length} /Kids [${pages.map((_, i) => `${3 + i * 2} 0 R`).join(' ')}] >>`];
  pages.forEach(([w, h, rgb], i) => {
    const draw = `${rgb.map((c) => c / 255).join(' ')} rg 0 0 ${w} ${h} re f`;
    objs.push(`<< /Type /Page /Parent 2 0 R /MediaBox [0 0 ${w} ${h}] /Contents ${4 + i * 2} 0 R >>`);
    objs.push(`<< /Length ${draw.length} >>\nstream\n${draw}\nendstream`);
  });
  let out = '%PDF-1.4\n';
  const at = objs.map((o, i) => { const pos = out.length; out += `${i + 1} 0 obj\n${o}\nendobj\n`; return pos; });
  const xref = out.length;
  out += `xref\n0 ${objs.length + 1}\n0000000000 65535 f \n${at.map((p) => `${String(p).padStart(10, '0')} 00000 n \n`).join('')}`;
  out += `trailer\n<< /Size ${objs.length + 1} /Root 1 0 R >>\nstartxref\n${xref}\n%%EOF\n`;
  return Buffer.from(out, 'latin1');
}

test('SVG input renders sharp at the requested size, transparent by default', async () => {
  const svg = Buffer.from('<?xml version="1.0"?>\n<svg xmlns="http://www.w3.org/2000/svg" width="100" height="50"><rect width="50" height="50" fill="#f00"/></svg>');
  assert.deepEqual(metadata(svg), { format: 'svg', width: 100, height: 50, hasAlpha: true, orientation: 1 });
  const out = await resize(svg, { width: 400 });
  assert.deepEqual([metadata(out).format, ...Object.values(pick(metadata(out)))], ['png', 400, 200]);
  const b = bmpPixels(await resize(svg, { width: 400, format: 'bmp' }));
  assert.deepEqual([b.px(100, 100), b.px(300, 100)[3]], [[255, 0, 0, 255], 0]);
});

test('SVG never reads files it names (untrusted input)', async () => {
  const file = fileURLToPath(new URL('fixtures/photo.png', import.meta.url));
  const svg = Buffer.from(`<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" width="20" height="20"><image href="${file}" xlink:href="file://${file}" width="20" height="20"/></svg>`);
  const b = bmpPixels(await resize(svg, { format: 'bmp' }));
  assert.equal(b.px(10, 10)[3], 0);
});

test('PDF input: any page, rendered on white at the requested size', async () => {
  const doc = pdf([[200, 100, [255, 0, 0]], [50, 100, [0, 0, 255]]]);
  assert.deepEqual(metadata(doc), { format: 'pdf', width: 200, height: 100, hasAlpha: false, orientation: 1 });
  const first = await resize(doc, { width: 800 });
  assert.deepEqual([metadata(first).format, ...Object.values(pick(metadata(first)))], ['jpeg', 800, 400]);
  assert.deepEqual(bmpPixels(await resize(doc, { width: 800, format: 'bmp' })).px(400, 200), [255, 0, 0]);
  const second = bmpPixels(await resize(doc, { page: 1, height: 200, format: 'bmp' }));
  assert.deepEqual([second.w, second.h, second.px(50, 100)], [100, 200, [0, 0, 255]]);
  await assert.rejects(resize(doc, { page: 5 }), /page 5 doesn't exist: the PDF has 2/);
});

test('JPEG XL output is lossless', async () => {
  const out = await resize(jpg, { width: 120, format: 'jxl' });
  assert.deepEqual(metadata(out), { format: 'jxl', width: 120, height: 80, hasAlpha: false, orientation: 1 });
  const direct = bmpPixels(await resize(jpg, { width: 120, format: 'bmp' }));
  const viaJxl = bmpPixels(await resize(out, { format: 'bmp' }));
  for (const [x, y] of [[0, 0], [60, 40], [119, 79]]) assert.deepEqual(viaJxl.px(x, y), direct.px(x, y));
  const alpha = await resize(rgbaPng(4, 4, () => [10, 20, 30, 40]), { format: 'jxl' });
  assert.equal(metadata(alpha).hasAlpha, true);
});

test('text: drawn with a given font file or system fonts; clear errors otherwise', async () => {
  const base = solid(200, 60, [255, 255, 255, 255]);
  const ink = async (t) => {
    const b = bmpPixels(await resize(base, { format: 'bmp', text: [t] }));
    let n = 0;
    for (let y = 0; y < b.h; y++) for (let x = 0; x < b.w; x++) if (b.px(x, y)[1] < 128) n++;
    return { n, corner: b.px(0, 0) };
  };
  const fontFile = ['/System/Library/Fonts/Supplemental/Arial.ttf', '/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf', 'C:\\Windows\\Fonts\\arial.ttf'].find((f) => fs.existsSync(f));
  if (fontFile) {
    const { n, corner } = await ink({ text: 'Hi', size: 40, color: '#f00', font: fs.readFileSync(fontFile) });
    assert.ok(n > 50, `${n} red pixels`);
    assert.deepEqual(corner, [255, 255, 255, 255]);
  }
  try {
    assert.ok((await ink({ text: 'Hi', size: 40, gravity: 'northwest' })).n > 50);
  } catch (e) {
    assert.match(e.message, /no font found to draw the text/); // no system fonts here (WASM, bare containers)
  }
  await assert.rejects(resize(base, { text: [{ text: 'x', font: Buffer.from('not a font') }] }), /must be a TTF, OTF or TTC/);
  await assert.rejects(resize(base, { text: [{ text: 'x', size: 0 }] }), /text size must be a positive number/);
});

test('accepts ArrayBuffer and Uint8Array views', async () => {
  const view = new Uint8Array(jpg.buffer, jpg.byteOffset, jpg.byteLength);
  const ab = view.slice().buffer;
  assert.equal(metadata(await resize(ab, { width: 30 })).width, 30);
  assert.equal(metadata(resizeSync(view, { width: 30 })).width, 30);
});

test('CommonJS require works too', () => {
  const cjs = createRequire(import.meta.url)('resizely');
  assert.equal(cjs.metadata(jpg).width, 600);
});

test('index.d.cts matches index.d.ts', () => {
  assert.equal(fs.readFileSync(new URL('../index.d.cts', import.meta.url), 'utf8'), fs.readFileSync(new URL('../index.d.ts', import.meta.url), 'utf8'));
});

// Real files written by other encoders (macOS ImageIO, ffmpeg; alpha.jxl is from libjxl's conformance suite).
const READ = { 'small.avif': 'avif', 'small.heic': 'heic', 'small.gif': 'gif', 'small.tiff': 'tiff', 'small.bmp': 'bmp', 'small.ico': 'ico', 'small.qoi': 'qoi', 'small.ppm': 'pnm', 'alpha.jxl': 'jxl' };
const WRITE = ['jpeg', 'png', 'webp', 'avif', 'gif', 'tiff', 'bmp', 'ico', 'qoi'];
// rav1d (AVIF decoding) needs a libc, so the WebAssembly build can't read AVIF yet.
const canRead = (format) => !(backend === 'wasm' && format === 'avif');

test('reads every input format', async () => {
  for (const [file, format] of Object.entries(READ)) {
    const input = fixture(file);
    assert.equal(metadata(input).format, format, file);
    if (!canRead(format)) {
      await assert.rejects(resize(input, { width: 32 }), /AVIF input is not supported in the WebAssembly build/);
      continue;
    }
    const out = metadata(await resize(input, { width: 32, format: 'png' }));
    assert.equal(out.width, 32, file);
  }
  assert.equal(metadata(fixture('alpha.jxl')).hasAlpha, true);
});

test('writes every output format, and reads each back', async () => {
  for (const format of WRITE) {
    const out = await resize(jpg, { width: 48, format });
    assert.equal(metadata(out).format, format);
    assert.deepEqual([metadata(out).width, metadata(out).height], [48, 32], format);
    if (canRead(format)) assert.equal(metadata(resizeSync(out, { format: 'png' })).width, 48, format);
  }
});

test('read-only formats default to JPEG, or PNG when transparent', async () => {
  assert.equal(metadata(await resize(fixture('small.heic'), { width: 20 })).format, 'jpeg');
  assert.equal(metadata(await resize(fixture('alpha.jxl'), { width: 20 })).format, 'png');
  await assert.rejects(resize(jpg, { format: 'heic' }), /can be read but not written/);
});

test('resizeMany: one result per input, in order, errors in place', async () => {
  const out = await resizeMany([jpg, Buffer.from('nope'), png], { width: 30, format: 'webp' });
  assert.equal(out.length, 3);
  assert.equal(metadata(out[0]).width, 30);
  assert.ok(out[1] instanceof Error && /unsupported input/.test(out[1].message));
  assert.equal(metadata(out[2]).format, 'webp');
  assert.deepEqual(await resizeMany([]), []);
});

test('CLI converts a folder', { skip: process.env.RESIZELY_FORCE_WASM && 'CLI is for Node' }, async () => {
  const { execFileSync } = await import('node:child_process');
  const out = fs.mkdtempSync(`${(await import('node:os')).tmpdir()}/resizely-cli-`);
  const { fileURLToPath } = await import('node:url');
  const cli = fileURLToPath(new URL('../bin/resizely.js', import.meta.url));
  const log = execFileSync(process.execPath, [cli, fileURLToPath(new URL('fixtures', import.meta.url)), '-w', '40', '-f', 'webp', '-o', out], { encoding: 'utf8' });
  assert.match(log, /^13 converted/);
  assert.equal(metadata(fs.readFileSync(`${out}/small.heic.webp`)).width, 40);
  fs.rmSync(out, { recursive: true });
});
