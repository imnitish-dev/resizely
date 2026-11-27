// [input file, width, output format, images per batch (bulk only)]
export const TASKS = {
  'large JPEG → 800px JPEG': ['large.jpg', 800, 'jpeg'],
  'large JPEG → 800px WebP': ['large.jpg', 800, 'webp'],
  'large JPEG → 800px AVIF': ['large.jpg', 800, 'avif'],
  '4K JPEG → 1920px JPEG': ['4k.jpg', 1920, 'jpeg'],
  'large PNG → 800px PNG': ['large.png', 800, 'png'],
  '4K WebP → 800px JPEG': ['4k.webp', 800, 'jpeg'],
  '4K AVIF → 800px JPEG': ['4k.avif', 800, 'jpeg'],
  '4K TIFF → 800px JPEG': ['4k.tiff', 800, 'jpeg'],
  'GIF → 300px GIF': ['1200.gif', 300, 'gif'],
  'iPhone HEIC → 800px JPEG': ['iphone.heic', 800, 'jpeg'],
  '100 × 4K JPEG → 800px WebP (bulk)': ['4k.jpg', 800, 'webp', 100],
};
