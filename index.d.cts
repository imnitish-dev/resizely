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
   * Output format. Defaults to the input's format (HEIC, JPEG XL and PNM, which can only be read,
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
}

export type OutputFormat = 'jpeg' | 'jpg' | 'png' | 'webp' | 'avif' | 'gif' | 'tiff' | 'tif' | 'bmp' | 'ico' | 'qoi';
export type InputFormat = 'jpeg' | 'png' | 'webp' | 'avif' | 'heic' | 'gif' | 'tiff' | 'bmp' | 'ico' | 'qoi' | 'pnm' | 'jxl';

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
