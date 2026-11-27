// The public API. Each function calls the Rust binding (native addon or WASM).
import { raw } from './binding.js';

const bytes = (input) => {
  if (input instanceof Uint8Array) return input;
  if (input instanceof ArrayBuffer) return new Uint8Array(input);
  throw new TypeError('input must be a Buffer, Uint8Array or ArrayBuffer');
};
const args = (input, o = {}) => [bytes(input), o.width ?? undefined, o.height ?? undefined, o.fit ?? undefined, o.format ?? undefined, o.quality ?? undefined];

/** Resize and/or convert an image. Resolves to the encoded output. Native: runs off the main thread. */
export const resize = async (input, options) => (raw.transform ?? raw.transformSync)(...args(input, options));

/** Same as `resize`, but blocks until done. */
export const resizeSync = (input, options) => raw.transformSync(...args(input, options));

/** Format and dimensions, read from the header without decoding pixels. */
export const metadata = (input) => {
  const m = raw.metadata(bytes(input));
  return { format: m.format, width: m.width, height: m.height, hasAlpha: m.hasAlpha, orientation: m.orientation };
};
