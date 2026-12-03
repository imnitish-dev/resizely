export interface ResizeOptions {
  /** Target width in pixels. Omit to follow the aspect ratio from `height`. */
  width?: number;
  /** Target height in pixels. Omit to follow the aspect ratio from `width`. */
  height?: number;
  /**
   * When both width and height are set (same meaning as sharp):
   * - `'cover'` (default): fill the box, cropping the overflow from the centre
   * - `'inside'`: fit within the box, keeping the aspect ratio
   * - `'fill'`: stretch to exactly the box
   */
  fit?: 'cover' | 'inside' | 'fill';
  /**
   * Output format. Defaults to the input's format (HEIC, PNM, SVG and PDF, which can only be read, and JPEG XL
   * default to JPEG, or PNG when the image has transparency). JPEG output puts transparent areas on white.
   */
  format?: OutputFormat;
  /** 1–100 for JPEG, WebP and AVIF. Default 80. */
  quality?: number;
  /**
   * Largest output in bytes, e.g. `200_000`. JPEG, WebP and AVIF use the highest quality (up to `quality`)
   * that fits; rejects if even quality 1 is too big, or if another format is over the limit.
   */
  maxSize?: number;
  /** Keep EXIF (camera, date, GPS…) in JPEG, PNG, WebP and AVIF output; orientation is reset to upright. */
  keepMetadata?: boolean;
  /** Resize every frame of an animated GIF or WebP (output GIF or WebP); otherwise only the first frame. */
  animated?: boolean;
  /** PDF page to render, from 0. Default 0. */
  page?: number;

  // Edits, applied in this order after resizing. Colour edits work like the CSS filters of the same names.

  /**
   * Degrees clockwise. Multiples of 90 turn the image before `width`/`height` apply (same as sharp).
   * Other angles turn the resized image and grow the canvas to fit, filled with `background`.
   */
  rotate?: number;
  /** Fill for `rotate` at other angles: `#rgb`, `#rgba`, `#rrggbb` or `#rrggbbaa`. Default black. */
  background?: string;
  /** Mirror top-to-bottom. */
  flip?: boolean;
  /** Mirror left-to-right. */
  flop?: boolean;
  /** Gaussian blur radius (sigma), e.g. `2`. */
  blur?: number;
  /** Unsharp-mask radius (sigma), e.g. `1`. */
  sharpen?: number;
  /** Multiplier, 1 = unchanged. */
  brightness?: number;
  /** Multiplier, 1 = unchanged, 0 = gray. */
  saturation?: number;
  /** Multiplier, 1 = unchanged, 0 = flat gray. */
  contrast?: number;
  /** Degrees around the colour wheel. */
  hue?: number;
  grayscale?: boolean;
  /** Images drawn on top, in order (watermarks, badges). Any readable format; transparency is respected. */
  composite?: Overlay[];
  /** Text drawn on top, after `composite`. */
  text?: TextOverlay[];
}

export interface TextOverlay {
  /** `\n` starts a new line. */
  text: string;
  /** Font size in pixels. Default 48. */
  size?: number;
  /** `#rgb`, `#rgba`, `#rrggbb` or `#rrggbbaa`. Default black. */
  color?: string;
  /** A TTF/OTF/TTC file. Without it, system fonts are used (WebAssembly has none). */
  font?: Input;
  /** Family name to pick from `font` or the system fonts. Default: the font file's own, or sans-serif. */
  fontFamily?: string;
  left?: number;
  top?: number;
  gravity?: Overlay['gravity'];
  /** 0–1. Default 1. */
  opacity?: number;
}

export interface Overlay {
  input: Input;
  /** Pixels from the left edge (overrides `gravity` sideways). Can be negative. */
  left?: number;
  /** Pixels from the top edge (overrides `gravity` up and down). */
  top?: number;
  /** Where to place it when `left`/`top` aren't given. Default `'center'`. */
  gravity?: 'center' | 'north' | 'northeast' | 'east' | 'southeast' | 'south' | 'southwest' | 'west' | 'northwest';
  /** 0–1. Default 1. */
  opacity?: number;
}

export type OutputFormat = 'jpeg' | 'jpg' | 'png' | 'webp' | 'avif' | 'gif' | 'tiff' | 'tif' | 'bmp' | 'ico' | 'qoi' | 'jxl';
export type InputFormat = 'jpeg' | 'png' | 'webp' | 'avif' | 'heic' | 'gif' | 'tiff' | 'bmp' | 'ico' | 'qoi' | 'pnm' | 'jxl' | 'svg' | 'pdf';

export interface Metadata {
  format: InputFormat;
  /** Width as displayed (after the EXIF orientation is applied), which is what `resize` works with. */
  width: number;
  /** Height as displayed (after the EXIF orientation is applied). */
  height: number;
  hasAlpha: boolean;
  /** EXIF orientation 1–8 (1 = stored upright). `resize` always applies it, so output is upright. */
  orientation: number;
}

type Input = Uint8Array | ArrayBuffer;

/** Resize and/or convert an image. Work runs off the main thread. */
export function resize(input: Input, options?: ResizeOptions): Promise<Uint8Array>;
/** Same as `resize`, but blocks until done. */
export function resizeSync(input: Input, options?: ResizeOptions): Uint8Array;
/**
 * Many images with the same options; natively spread over every CPU core in one call.
 * One entry per input, in order: the output bytes, or an `Error` for an image that failed.
 */
export function resizeMany(inputs: Iterable<Input>, options?: ResizeOptions): Promise<Array<Uint8Array | Error>>;
/** Format and dimensions, read from the header without decoding pixels. */
export function metadata(input: Input): Metadata;
/** Which engine is running: the native addon, or the WASM build. */
export const backend: 'native' | 'wasm';
