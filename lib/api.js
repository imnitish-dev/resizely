// The public API. Each function calls the Rust binding (native addon or WASM).
import { raw } from './binding.js';

const bytes = (input) => {
  if (input instanceof Uint8Array) return input;
  if (input instanceof ArrayBuffer) return new Uint8Array(input);
  throw new TypeError('input must be a Buffer, Uint8Array or ArrayBuffer');
};
// Options go to Rust as JSON; overlay images and fonts travel in one byte array that the JSON points into.
const opts = (o = {}) => {
  const parts = [];
  let at = 0;
  const pack = (b) => { b = bytes(b); parts.push(b); return [at, (at += b.length)]; };
  const composite = o.composite?.map((c) => ({ ...c, input: pack(c.input) }));
  const text = o.text?.map((t) => ({ ...t, font: t.font && pack(t.font) }));
  const extra = new Uint8Array(at);
  at = 0;
  for (const b of parts) { extra.set(b, at); at += b.length; }
  return [JSON.stringify({ ...o, composite, text }), extra];
};
const args = (input, o) => [bytes(input), ...opts(o)];

/** Resize and/or convert an image. Resolves to the encoded output. Native: runs off the main thread. */
export const resize = async (input, options) => (raw.transform ?? raw.transformSync)(...args(input, options));

/** Same as `resize`, but blocks until done. */
export const resizeSync = (input, options) => raw.transformSync(...args(input, options));

/**
 * Many images with the same options. Native: spread over every CPU core in one call.
 * Resolves to one entry per input, in order: the output bytes, or an Error for that image.
 */
export const resizeMany = async (inputs, o) => {
  const list = Array.from(inputs, bytes);
  if (raw.transformMany) return (await raw.transformMany(list, ...opts(o))).map((r) => (typeof r === 'string' ? new Error(r) : r));
  return list.map((input) => {
    try { return raw.transformSync(input, ...opts(o)); } catch (e) { return e; }
  });
};

/** Format and dimensions, read from the header without decoding pixels. */
export const metadata = (input) => {
  const m = raw.metadata(bytes(input));
  return { format: m.format, width: m.width, height: m.height, hasAlpha: m.hasAlpha, orientation: m.orientation };
};
