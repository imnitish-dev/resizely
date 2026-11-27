#![deny(unsafe_code)] // our code has none; napi macros opt in locally

//! Decode → resize → encode in one call. Speed comes from JPEG shrink-on-load (the decoder
//! produces a 1/2, 1/4 or 1/8 size image directly, so most pixels are never made) and SIMD
//! resizing; memory stays low because the full-size image usually never exists.

use fast_image_resize::{images::Image, FilterType, PixelType, ResizeAlg, ResizeOptions, Resizer};

pub type Result<T> = std::result::Result<T, String>;

/// Same default as sharp's `limitInputPixels`: refuse decompression bombs before allocating.
pub const MAX_PIXELS: u64 = 0x3FFF * 0x3FFF;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Format {
    Jpeg,
    Png,
    Webp,
}

impl Format {
    pub fn sniff(b: &[u8]) -> Result<Format> {
        if b.starts_with(&[0xff, 0xd8, 0xff]) {
            Ok(Format::Jpeg)
        } else if b.starts_with(b"\x89PNG\r\n\x1a\n") {
            Ok(Format::Png)
        } else if b.len() >= 12 && &b[0..4] == b"RIFF" && &b[8..12] == b"WEBP" {
            Ok(Format::Webp)
        } else {
            Err("unsupported input: expected a JPEG, PNG or WebP image".into())
        }
    }
    pub fn parse(s: &str) -> Result<Format> {
        match s {
            "jpeg" | "jpg" => Ok(Format::Jpeg),
            "png" => Ok(Format::Png),
            "webp" => Ok(Format::Webp),
            _ => Err(format!(
                "unknown format \"{s}\": use \"jpeg\", \"png\" or \"webp\""
            )),
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Format::Jpeg => "jpeg",
            Format::Png => "png",
            Format::Webp => "webp",
        }
    }
}

/// How the image fits the requested box (same meaning as sharp's `fit`).
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Fit {
    /// Fill the box, cropping the overflow from the centre (sharp's default).
    Cover,
    /// Fit inside the box, keeping the aspect ratio; may be smaller on one side.
    Inside,
    /// Stretch to exactly the box.
    Fill,
}

impl Fit {
    pub fn parse(s: &str) -> Result<Fit> {
        match s {
            "cover" => Ok(Fit::Cover),
            "inside" => Ok(Fit::Inside),
            "fill" => Ok(Fit::Fill),
            _ => Err(format!(
                "unknown fit \"{s}\": use \"cover\", \"inside\" or \"fill\""
            )),
        }
    }
}

#[derive(Clone, Copy)]
pub struct Options {
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub fit: Fit,
    /// Output format; `None` keeps the input's.
    pub format: Option<Format>,
    /// 1–100, for JPEG and WebP.
    pub quality: u8,
}

/// Decoded pixels: 3 (RGB) or 4 (RGBA) channels, 8 bits each.
struct Pixels {
    w: u32,
    h: u32,
    channels: u8,
    data: Vec<u8>,
    /// Embedded ICC colour profile, if any.
    icc: Option<Vec<u8>>,
}

pub struct Info {
    pub format: Format,
    /// Width as displayed, i.e. after applying the EXIF orientation.
    pub width: u32,
    /// Height as displayed, i.e. after applying the EXIF orientation.
    pub height: u32,
    pub has_alpha: bool,
    /// EXIF orientation, 1–8 (1 = stored upright).
    pub orientation: u8,
}

fn check_size(w: u64, h: u64) -> Result<()> {
    if w == 0 || h == 0 {
        return Err("image has zero width or height".into());
    }
    if w * h > MAX_PIXELS {
        return Err(format!(
            "image is {w}x{h}, over the {MAX_PIXELS}-pixel safety limit"
        ));
    }
    Ok(())
}

/// Reads dimensions without decoding pixels.
pub fn metadata(input: &[u8]) -> Result<Info> {
    let format = Format::sniff(input)?;
    let (width, height, has_alpha) = match format {
        Format::Jpeg => {
            let mut d = jpeg_decoder::Decoder::new(input);
            d.read_info().map_err(|e| format!("invalid JPEG: {e}"))?;
            let i = d.info().ok_or("invalid JPEG")?;
            (i.width as u32, i.height as u32, false)
        }
        Format::Png => {
            let r = png::Decoder::new(std::io::Cursor::new(input))
                .read_info()
                .map_err(|e| format!("invalid PNG: {e}"))?;
            let i = r.info();
            let alpha = matches!(
                i.color_type,
                png::ColorType::Rgba | png::ColorType::GrayscaleAlpha
            ) || i.trns.is_some();
            (i.width, i.height, alpha)
        }
        Format::Webp => {
            let (w, h, alpha, _) = webp_codec::info(input)?;
            (w, h, alpha)
        }
    };
    let orientation = exif(input, format).map_or(1, exif_orientation);
    let (width, height) = if orientation >= 5 {
        (height, width)
    } else {
        (width, height)
    };
    Ok(Info {
        format,
        width,
        height,
        has_alpha,
        orientation,
    })
}

/// The EXIF block (starting at the TIFF header), found by walking the file's own structure.
fn strip_exif_prefix(e: &[u8]) -> &[u8] {
    e.strip_prefix(b"Exif\0\0").unwrap_or(e)
}
fn exif(b: &[u8], format: Format) -> Option<&[u8]> {
    let strip = strip_exif_prefix;
    match format {
        Format::Jpeg => {
            let mut i = 2;
            while i + 4 <= b.len() && b[i] == 0xff {
                let (marker, len) = (b[i + 1], u16::from_be_bytes([b[i + 2], b[i + 3]]) as usize);
                if marker == 0xda || len < 2 {
                    return None; // start of scan: no more metadata
                }
                let body = b.get(i + 4..i + 2 + len)?;
                if marker == 0xe1 && body.starts_with(b"Exif\0\0") {
                    return Some(strip(body));
                }
                i += 2 + len;
            }
            None
        }
        Format::Png => {
            let mut i = 8;
            while i + 8 <= b.len() {
                let len = u32::from_be_bytes(b[i..i + 4].try_into().ok()?) as usize;
                let body = b.get(i + 8..(i + 8).checked_add(len)?)?;
                match &b[i + 4..i + 8] {
                    b"eXIf" => return Some(strip(body)),
                    b"IDAT" | b"IEND" => return None,
                    _ => i += 12 + len,
                }
            }
            None
        }
        Format::Webp => webp_chunk(b, b"EXIF").map(strip),
    }
}

/// Tag 0x0112 from IFD0 of a TIFF block; 1 when missing or malformed.
fn exif_orientation(t: &[u8]) -> u8 {
    let read = |at: usize, n: usize| -> Option<u32> {
        let s = t.get(at..at + n)?;
        let v = match (&t[0..2], n) {
            (b"II", 2) => u16::from_le_bytes([s[0], s[1]]) as u32,
            (b"MM", 2) => u16::from_be_bytes([s[0], s[1]]) as u32,
            (b"II", _) => u32::from_le_bytes(s.try_into().ok()?),
            (b"MM", _) => u32::from_be_bytes(s.try_into().ok()?),
            _ => return None,
        };
        Some(v)
    };
    let find = || -> Option<u8> {
        let ifd = read(4, 4)? as usize;
        for e in 0..read(ifd, 2)? as usize {
            let at = ifd + 2 + e * 12;
            if read(at, 2)? == 0x0112 {
                return Some(read(at + 8, 2)? as u8).filter(|o| (1..=8).contains(o));
            }
        }
        None
    };
    if t.len() < 8 {
        1
    } else {
        find().unwrap_or(1)
    }
}

/// Rotate/flip pixels from stored to displayed orientation (EXIF values 2–8).
fn orient(p: Pixels, o: u8) -> Pixels {
    if o <= 1 {
        return p;
    }
    let (sw, sh, ch) = (p.w as usize, p.h as usize, p.channels as usize);
    let (dw, dh) = if o >= 5 { (sh, sw) } else { (sw, sh) };
    let mut data = vec![0; p.data.len()];
    for y in 0..dh {
        for x in 0..dw {
            let (sx, sy) = match o {
                2 => (sw - 1 - x, y),
                3 => (sw - 1 - x, sh - 1 - y),
                4 => (x, sh - 1 - y),
                5 => (y, x),
                6 => (y, sh - 1 - x),
                7 => (sw - 1 - y, sh - 1 - x),
                _ => (sw - 1 - y, x), // 8
            };
            let (d, s) = ((y * dw + x) * ch, (sy * sw + sx) * ch);
            data[d..d + ch].copy_from_slice(&p.data[s..s + ch]);
        }
    }
    Pixels {
        w: dw as u32,
        h: dh as u32,
        data,
        ..p
    }
}

/// Output size for a source of `sw`×`sh`. Missing sides follow the aspect ratio.
fn target_size(sw: u32, sh: u32, o: &Options) -> Result<(u32, u32)> {
    let ratio =
        |a: u32, b: u32, c: u32| ((a as u64 * b as u64 + c as u64 / 2) / c as u64).max(1) as u32;
    let (w, h) = match (o.width, o.height) {
        (None, None) => (sw, sh),
        (Some(w), None) => (w, ratio(w, sh, sw)),
        (None, Some(h)) => (ratio(h, sw, sh), h),
        (Some(w), Some(h)) if o.fit == Fit::Inside => {
            if w as u64 * sh as u64 <= h as u64 * sw as u64 {
                (w, ratio(w, sh, sw))
            } else {
                (ratio(h, sw, sh), h)
            }
        }
        (Some(w), Some(h)) => (w, h),
    };
    if w == 0 || h == 0 {
        return Err("width and height must be positive".into());
    }
    check_size(w as u64, h as u64)?;
    Ok((w, h))
}

fn gray_to_rgb(g: &[u8]) -> Vec<u8> {
    g.iter().flat_map(|&v| [v, v, v]).collect()
}

fn cmyk_to_rgb(p: &[u8]) -> Vec<u8> {
    p.chunks_exact(4)
        .flat_map(|c| {
            let k = 255 - c[3] as u32;
            [c[0], c[1], c[2]]
                .map(|v| ((255 - v as u32) * k / 255) as u8)
                .map(|v| 255 - v)
        })
        .collect()
}

/// Decode, asking the JPEG decoder for the smallest DCT scale that still covers `need`.
fn decode(input: &[u8], need: impl Fn(u32, u32) -> Result<(u32, u32)>) -> Result<Pixels> {
    match Format::sniff(input)? {
        Format::Jpeg => {
            let mut d = jpeg_decoder::Decoder::new(input);
            d.read_info().map_err(|e| format!("invalid JPEG: {e}"))?;
            let i = d.info().ok_or("invalid JPEG")?;
            check_size(i.width as u64, i.height as u64)?;
            let (nw, nh) = need(i.width as u32, i.height as u32)?;
            if nw < i.width as u32 && nh < i.height as u32 {
                d.scale(
                    nw.min(u16::MAX as u32) as u16,
                    nh.min(u16::MAX as u32) as u16,
                )
                .map_err(|e| format!("invalid JPEG: {e}"))?;
            }
            let data = d.decode().map_err(|e| format!("invalid JPEG: {e}"))?;
            let i = d.info().ok_or("invalid JPEG")?; // dimensions after scaling
            let data = match i.pixel_format {
                jpeg_decoder::PixelFormat::RGB24 => data,
                jpeg_decoder::PixelFormat::L8 => gray_to_rgb(&data),
                jpeg_decoder::PixelFormat::L16 => {
                    gray_to_rgb(&data.chunks_exact(2).map(|c| c[0]).collect::<Vec<_>>())
                }
                jpeg_decoder::PixelFormat::CMYK32 => cmyk_to_rgb(&data),
            };
            Ok(Pixels {
                w: i.width as u32,
                h: i.height as u32,
                channels: 3,
                data,
                icc: d.icc_profile(),
            })
        }
        Format::Png => {
            let mut dec = png::Decoder::new(std::io::Cursor::new(input));
            dec.set_transformations(png::Transformations::normalize_to_color8());
            let mut r = dec.read_info().map_err(|e| format!("invalid PNG: {e}"))?;
            let (sw, sh) = (r.info().width, r.info().height);
            check_size(sw as u64, sh as u64)?;
            let (nw, nh) = need(sw, sh)?;
            let k = (sw / nw.max(1)).min(sh / nh.max(1));
            let color = r.output_color_type().0;
            let icc = r.info().icc_profile.as_ref().map(|c| c.to_vec());
            let (w, h, buf) = if k >= 2 && !r.info().interlaced {
                png_shrink_on_load(&mut r, color.samples(), k)?
            } else {
                let mut buf = vec![0; r.output_buffer_size().ok_or("PNG too large")?];
                let f = r
                    .next_frame(&mut buf)
                    .map_err(|e| format!("invalid PNG: {e}"))?;
                buf.truncate(f.buffer_size());
                (f.width, f.height, buf)
            };
            let (channels, data) = match color {
                png::ColorType::Rgb => (3, buf),
                png::ColorType::Rgba => (4, buf),
                png::ColorType::Grayscale => (3, gray_to_rgb(&buf)),
                png::ColorType::GrayscaleAlpha => (
                    4,
                    buf.chunks_exact(2)
                        .flat_map(|c| [c[0], c[0], c[0], c[1]])
                        .collect(),
                ),
                png::ColorType::Indexed => {
                    return Err("invalid PNG: palette was not expanded".into())
                }
            };
            Ok(Pixels {
                w,
                h,
                channels,
                data,
                icc,
            })
        }
        Format::Webp => {
            let (w, h, _, animated) = webp_codec::info(input)?;
            check_size(w as u64, h as u64)?;
            if animated {
                return Err("animated WebP is not supported".into());
            }
            let (w, h, channels, data) = webp_codec::decode(input)?;
            Ok(Pixels {
                w,
                h,
                channels,
                data,
                icc: webp_chunk(input, b"ICCP").map(<[u8]>::to_vec),
            })
        }
    }
}

/// PNG's equivalent of JPEG shrink-on-load: read rows one at a time and average each k×k block
/// as it streams in, so the full-size image is never held in memory. Alpha-weighted, so
/// transparent pixels don't bleed their (invisible) colour into the result. The last
/// `width % k` columns and `height % k` rows are dropped (under k pixels; libvips does the same).
fn png_shrink_on_load<R: std::io::BufRead + std::io::Seek>(
    r: &mut png::Reader<R>,
    ch: usize,
    k: u32,
) -> Result<(u32, u32, Vec<u8>)> {
    let (ow, oh) = (r.info().width / k, r.info().height / k);
    let (k, alpha) = (k as usize, ch == 2 || ch == 4);
    let mut acc = vec![0u64; ow as usize * ch];
    let mut out = Vec::with_capacity(ow as usize * oh as usize * ch);
    for y in 0..oh as usize * k {
        let row = r
            .next_row()
            .map_err(|e| format!("invalid PNG: {e}"))?
            .ok_or("invalid PNG: truncated")?;
        let d = row.data();
        for (ox, a) in acc.chunks_exact_mut(ch).enumerate() {
            for px in d[ox * k * ch..(ox + 1) * k * ch].chunks_exact(ch) {
                let wgt = if alpha { px[ch - 1] as u64 } else { 1 };
                for c in 0..ch - alpha as usize {
                    a[c] += px[c] as u64 * wgt;
                }
                if alpha {
                    a[ch - 1] += wgt;
                }
            }
        }
        if (y + 1) % k == 0 {
            let n = (k * k) as u64;
            for a in acc.chunks_exact_mut(ch) {
                let wsum = if alpha { a[ch - 1] } else { n };
                for c in 0..ch - alpha as usize {
                    out.push(if wsum == 0 {
                        0
                    } else {
                        ((a[c] + wsum / 2) / wsum) as u8
                    });
                }
                if alpha {
                    out.push(((a[ch - 1] + n / 2) / n) as u8);
                }
                a.fill(0);
            }
        }
    }
    Ok((ow, oh, out))
}

/// WebP: libwebp natively; pure Rust in WASM (decodes everything, encodes lossless only).
#[cfg(not(target_arch = "wasm32"))]
mod webp_codec {
    use super::Result;
    /// (width, height, has_alpha, animated)
    pub fn info(b: &[u8]) -> Result<(u32, u32, bool, bool)> {
        let f = webp::BitstreamFeatures::new(b).ok_or("invalid WebP")?;
        Ok((f.width(), f.height(), f.has_alpha(), f.has_animation()))
    }
    pub fn decode(b: &[u8]) -> Result<(u32, u32, u8, Vec<u8>)> {
        let img = webp::Decoder::new(b).decode().ok_or("invalid WebP")?;
        Ok((
            img.width(),
            img.height(),
            if img.is_alpha() { 4 } else { 3 },
            img.to_vec(),
        ))
    }
    pub fn encode(px: &[u8], w: u32, h: u32, channels: u8, quality: u8) -> Result<Vec<u8>> {
        let enc = if channels == 4 {
            webp::Encoder::from_rgba(px, w, h)
        } else {
            webp::Encoder::from_rgb(px, w, h)
        };
        Ok(enc
            .encode_simple(false, quality as f32)
            .map_err(|e| format!("WebP encode failed: {e:?}"))?
            .to_vec())
    }
}
#[cfg(target_arch = "wasm32")]
mod webp_codec {
    use super::Result;
    use image_webp::{ColorType, WebPDecoder, WebPEncoder};
    use std::io::Cursor;
    pub fn info(b: &[u8]) -> Result<(u32, u32, bool, bool)> {
        let d = WebPDecoder::new(Cursor::new(b)).map_err(|e| format!("invalid WebP: {e}"))?;
        let (w, h) = d.dimensions();
        Ok((w, h, d.has_alpha(), d.is_animated()))
    }
    pub fn decode(b: &[u8]) -> Result<(u32, u32, u8, Vec<u8>)> {
        let mut d = WebPDecoder::new(Cursor::new(b)).map_err(|e| format!("invalid WebP: {e}"))?;
        let (w, h) = d.dimensions();
        let mut buf = vec![0; d.output_buffer_size().ok_or("WebP too large")?];
        d.read_image(&mut buf)
            .map_err(|e| format!("invalid WebP: {e}"))?;
        Ok((w, h, if d.has_alpha() { 4 } else { 3 }, buf))
    }
    /// Lossless only (no pure-Rust lossy encoder yet), so `quality` is ignored here.
    pub fn encode(px: &[u8], w: u32, h: u32, channels: u8, _quality: u8) -> Result<Vec<u8>> {
        let mut out = Vec::new();
        let ct = if channels == 4 {
            ColorType::Rgba8
        } else {
            ColorType::Rgb8
        };
        WebPEncoder::new(&mut out)
            .encode(px, w, h, ct)
            .map_err(|e| format!("WebP encode failed: {e}"))?;
        Ok(out)
    }
}

fn resize(p: Pixels, w: u32, h: u32, fit: Fit) -> Result<Pixels> {
    if (p.w, p.h) == (w, h) {
        return Ok(p);
    }
    let pt = if p.channels == 4 {
        PixelType::U8x4
    } else {
        PixelType::U8x3
    };
    let src = Image::from_vec_u8(p.w, p.h, p.data, pt).map_err(|e| e.to_string())?;
    let mut dst = Image::new(w, h, pt);
    let mut opts = ResizeOptions::new().resize_alg(ResizeAlg::Convolution(FilterType::Lanczos3));
    if fit == Fit::Cover {
        opts = opts.fit_into_destination(Some((0.5, 0.5))); // crop the source to the box's aspect, centred
    }
    Resizer::new()
        .resize(&src, &mut dst, &opts)
        .map_err(|e| e.to_string())?;
    Ok(Pixels {
        w,
        h,
        channels: p.channels,
        data: dst.into_vec(),
        icc: p.icc,
    })
}

/// A chunk (ICCP, EXIF…) of a RIFF WebP file.
fn webp_chunk<'a>(b: &'a [u8], tag: &[u8; 4]) -> Option<&'a [u8]> {
    let mut i = 12;
    while i + 8 <= b.len() {
        let len = u32::from_le_bytes(b[i + 4..i + 8].try_into().ok()?) as usize;
        let body = b.get(i + 8..(i + 8).checked_add(len)?)?;
        if &b[i..i + 4] == tag {
            return Some(body);
        }
        i += 8 + len + (len & 1);
    }
    None
}

/// Convert from the embedded colour profile to sRGB (what sharp and the web assume), so photos
/// tagged Display P3 / Adobe RGB keep their colours. Done after resizing, on the small image.
/// Profiles that are broken or not RGB (CMYK, grey) are ignored, as browsers do.
fn to_srgb(p: &mut Pixels) {
    use moxcms::{ColorProfile, DataColorSpace, Layout, TransformOptions};
    let Some(src) = p
        .icc
        .as_deref()
        .and_then(|icc| ColorProfile::new_from_slice(icc).ok())
    else {
        return;
    };
    if src.color_space != DataColorSpace::Rgb {
        return;
    }
    let layout = if p.channels == 4 {
        Layout::Rgba
    } else {
        Layout::Rgb
    };
    let Ok(t) = src.create_transform_8bit(
        layout,
        &ColorProfile::new_srgb(),
        layout,
        TransformOptions::default(),
    ) else {
        return;
    };
    let mut out = vec![0; p.data.len()];
    if t.transform(&p.data, &mut out).is_ok() {
        p.data = out;
    }
}

/// JPEG has no alpha: composite transparent pixels onto white.
fn flatten(p: &Pixels) -> Vec<u8> {
    p.data
        .chunks_exact(4)
        .flat_map(|c| {
            let a = c[3] as u32;
            [c[0], c[1], c[2]].map(|v| ((v as u32 * a + 255 * (255 - a) + 127) / 255) as u8)
        })
        .collect()
}

fn encode(p: &Pixels, format: Format, quality: u8) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    match format {
        Format::Jpeg => {
            let (w, h) = (
                u16::try_from(p.w).map_err(|_| "JPEG is limited to 65535 pixels per side")?,
                u16::try_from(p.h).map_err(|_| "JPEG is limited to 65535 pixels per side")?,
            );
            let flat;
            let rgb = if p.channels == 4 {
                flat = flatten(p);
                &flat
            } else {
                &p.data
            };
            jpeg_encoder::Encoder::new(&mut out, quality)
                .encode(rgb, w, h, jpeg_encoder::ColorType::Rgb)
                .map_err(|e| e.to_string())?;
        }
        Format::Png => {
            let mut e = png::Encoder::new(&mut out, p.w, p.h);
            e.set_color(if p.channels == 4 {
                png::ColorType::Rgba
            } else {
                png::ColorType::Rgb
            });
            e.write_header()
                .and_then(|mut w| w.write_image_data(&p.data))
                .map_err(|e| e.to_string())?;
        }
        Format::Webp => out = webp_codec::encode(&p.data, p.w, p.h, p.channels, quality)?,
    }
    Ok(out)
}

/// Decode, resize and encode in one pass.
pub fn transform(input: &[u8], o: &Options) -> Result<Vec<u8>> {
    if !(1..=100).contains(&o.quality) {
        return Err("quality must be between 1 and 100".into());
    }
    let out_format = match o.format {
        Some(f) => f,
        None => Format::sniff(input)?,
    };
    // Sizes are for the image as displayed; the pixels are stored rotated when orientation >= 5,
    // so swap the requested box into the stored frame and rotate the (small) result at the end.
    let info = metadata(input)?;
    let swap = info.orientation >= 5;
    let stored = Options {
        width: if swap { o.height } else { o.width },
        height: if swap { o.width } else { o.height },
        ..*o
    };
    let o = &stored;
    let (sw, sh) = if swap {
        (info.height, info.width)
    } else {
        (info.width, info.height)
    };
    // The decoder may shrink while loading, but never below what the final crop/resize needs.
    let need = |sw: u32, sh: u32| -> Result<(u32, u32)> {
        let (w, h) = target_size(sw, sh, o)?;
        let s = match o.fit {
            Fit::Inside => (w as f64 / sw as f64).min(h as f64 / sh as f64),
            _ => (w as f64 / sw as f64).max(h as f64 / sh as f64),
        };
        Ok(((sw as f64 * s).ceil() as u32, (sh as f64 * s).ceil() as u32))
    };
    let px = decode(input, need)?;
    // Sizes come from the original dimensions, so shrink-on-load can't change the result.
    let (w, h) = target_size(sw, sh, o)?;
    let mut px = orient(resize(px, w, h, o.fit)?, info.orientation);
    to_srgb(&mut px);
    encode(&px, out_format, o.quality)
}

// Both bindings expose the same raw API; lib/api.js turns it into the public one.

#[cfg(any(feature = "napi", feature = "wasm"))]
fn options(
    width: Option<u32>,
    height: Option<u32>,
    fit: Option<String>,
    format: Option<String>,
    quality: Option<u32>,
) -> Result<Options> {
    Ok(Options {
        width,
        height,
        fit: fit
            .as_deref()
            .map(Fit::parse)
            .transpose()?
            .unwrap_or(Fit::Cover),
        format: format.as_deref().map(Format::parse).transpose()?,
        quality: quality.unwrap_or(80).min(255) as u8,
    })
}

#[cfg(feature = "napi")]
mod node {
    use napi::bindgen_prelude::*;
    use napi::{Env, Task};
    use napi_derive::napi;

    /// Holds a reference to the caller's bytes (no copy), released when the task finishes.
    pub struct Transform(Uint8Array, super::Options);
    impl Task for Transform {
        type Output = Vec<u8>;
        type JsValue = Buffer;
        fn compute(&mut self) -> napi::Result<Vec<u8>> {
            super::transform(&self.0, &self.1).map_err(Error::from_reason)
        }
        fn resolve(&mut self, _: Env, out: Vec<u8>) -> napi::Result<Buffer> {
            Ok(out.into())
        }
    }

    #[napi(ts_return_type = "Promise<Buffer>")]
    pub fn transform(
        input: Uint8Array,
        width: Option<u32>,
        height: Option<u32>,
        fit: Option<String>,
        format: Option<String>,
        quality: Option<u32>,
    ) -> napi::Result<AsyncTask<Transform>> {
        let o = super::options(width, height, fit, format, quality).map_err(Error::from_reason)?;
        Ok(AsyncTask::new(Transform(input, o)))
    }

    #[napi]
    pub fn transform_sync(
        input: &[u8],
        width: Option<u32>,
        height: Option<u32>,
        fit: Option<String>,
        format: Option<String>,
        quality: Option<u32>,
    ) -> napi::Result<Buffer> {
        let o = super::options(width, height, fit, format, quality).map_err(Error::from_reason)?;
        Ok(super::transform(input, &o)
            .map_err(Error::from_reason)?
            .into())
    }

    #[napi(object)]
    pub struct Metadata {
        pub format: String,
        pub width: u32,
        pub height: u32,
        pub has_alpha: bool,
        pub orientation: u32,
    }

    #[napi]
    pub fn metadata(input: &[u8]) -> napi::Result<Metadata> {
        let i = super::metadata(input).map_err(Error::from_reason)?;
        Ok(Metadata {
            format: i.format.name().into(),
            width: i.width,
            height: i.height,
            has_alpha: i.has_alpha,
            orientation: i.orientation as u32,
        })
    }
}

#[cfg(feature = "wasm")]
mod web {
    use wasm_bindgen::prelude::*;

    fn opts(
        width: Option<u32>,
        height: Option<u32>,
        fit: Option<String>,
        format: Option<String>,
        quality: Option<u32>,
    ) -> Result<super::Options, JsError> {
        super::options(width, height, fit, format, quality).map_err(|e| JsError::new(&e))
    }

    /// No threads in WASM: the async API (lib/api.js) wraps this synchronous call.
    #[wasm_bindgen(js_name = transformSync)]
    pub fn transform_sync(
        input: &[u8],
        width: Option<u32>,
        height: Option<u32>,
        fit: Option<String>,
        format: Option<String>,
        quality: Option<u32>,
    ) -> Result<Vec<u8>, JsError> {
        super::transform(input, &opts(width, height, fit, format, quality)?)
            .map_err(|e| JsError::new(&e))
    }

    #[wasm_bindgen(getter_with_clone)]
    pub struct Metadata {
        pub format: String,
        pub width: u32,
        pub height: u32,
        #[wasm_bindgen(js_name = hasAlpha)]
        pub has_alpha: bool,
        pub orientation: u32,
    }

    #[wasm_bindgen]
    pub fn metadata(input: &[u8]) -> Result<Metadata, JsError> {
        let i = super::metadata(input).map_err(|e| JsError::new(&e))?;
        Ok(Metadata {
            format: i.format.name().into(),
            width: i.width,
            height: i.height,
            has_alpha: i.has_alpha,
            orientation: i.orientation as u32,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(w: u32, h: u32, rgba: bool) -> Vec<u8> {
        let mut out = Vec::new();
        let mut e = png::Encoder::new(&mut out, w, h);
        e.set_color(if rgba {
            png::ColorType::Rgba
        } else {
            png::ColorType::Rgb
        });
        let n = (w * h) as usize * if rgba { 4 } else { 3 };
        e.write_header()
            .unwrap()
            .write_image_data(&(0..n).map(|i| (i * 7 % 251) as u8).collect::<Vec<_>>())
            .unwrap();
        out
    }
    fn opts(width: Option<u32>, height: Option<u32>, fit: Fit, format: Option<Format>) -> Options {
        Options {
            width,
            height,
            fit,
            format,
            quality: 80,
        }
    }

    #[test]
    fn sizes_follow_fit() {
        let src = png(400, 200, false);
        let size = |o: Options| {
            let out = transform(&src, &o).unwrap();
            let m = metadata(&out).unwrap();
            (m.width, m.height)
        };
        assert_eq!(size(opts(Some(100), None, Fit::Cover, None)), (100, 50));
        assert_eq!(size(opts(None, Some(50), Fit::Cover, None)), (100, 50));
        assert_eq!(
            size(opts(Some(100), Some(100), Fit::Cover, None)),
            (100, 100)
        );
        assert_eq!(
            size(opts(Some(100), Some(100), Fit::Inside, None)),
            (100, 50)
        );
        assert_eq!(size(opts(Some(30), Some(90), Fit::Fill, None)), (30, 90));
    }

    #[test]
    fn converts_between_formats() {
        let src = png(64, 48, true);
        for f in [Format::Jpeg, Format::Png, Format::Webp] {
            let out = transform(&src, &opts(Some(32), None, Fit::Cover, Some(f))).unwrap();
            let m = metadata(&out).unwrap();
            assert_eq!((m.format, m.width, m.height), (f, 32, 24));
            // and back: every output decodes again
            transform(&out, &opts(Some(16), None, Fit::Cover, Some(Format::Png))).unwrap();
        }
    }

    #[test]
    fn jpeg_shrink_on_load_keeps_exact_size() {
        let jpg = transform(
            &png(1000, 600, false),
            &opts(None, None, Fit::Cover, Some(Format::Jpeg)),
        )
        .unwrap();
        for w in [999, 500, 333, 124, 7] {
            let out = transform(&jpg, &opts(Some(w), None, Fit::Cover, None)).unwrap();
            let m = metadata(&out).unwrap();
            assert_eq!(
                (m.width, m.height),
                (w, ((w as u64 * 600 + 500) / 1000).max(1) as u32)
            );
        }
    }

    #[test]
    fn rejects_bad_input() {
        assert!(transform(b"not an image", &opts(Some(10), None, Fit::Cover, None)).is_err());
        assert!(transform(
            &png(10, 10, false)[..40],
            &opts(Some(10), None, Fit::Cover, None)
        )
        .is_err());
        assert!(transform(
            &png(10, 10, false),
            &Options {
                quality: 0,
                ..opts(None, None, Fit::Cover, None)
            }
        )
        .is_err());
        // A PNG header claiming 100000x100000 is refused before any allocation.
        let mut bomb = png(1, 1, false);
        bomb[16..20].copy_from_slice(&100000u32.to_be_bytes());
        bomb[20..24].copy_from_slice(&100000u32.to_be_bytes());
        let e = transform(&bomb, &opts(Some(10), None, Fit::Cover, None)).unwrap_err();
        assert!(e.contains("limit") || e.contains("PNG"), "{e}");
    }

    #[test]
    fn png_shrink_on_load_averages_blocks() {
        // 4x4 RGBA: left half opaque red, right half fully transparent green. k = 2.
        let mut px = Vec::new();
        for _y in 0..4 {
            for x in 0..4 {
                px.extend(if x < 2 {
                    [255, 0, 0, 255]
                } else {
                    [0, 255, 0, 0]
                });
            }
        }
        let mut src = Vec::new();
        let mut e = png::Encoder::new(&mut src, 4, 4);
        e.set_color(png::ColorType::Rgba);
        e.write_header().unwrap().write_image_data(&px).unwrap();
        let mut r = png::Decoder::new(std::io::Cursor::new(&src[..]))
            .read_info()
            .unwrap();
        let (w, h, out) = png_shrink_on_load(&mut r, 4, 2).unwrap();
        assert_eq!((w, h), (2, 2));
        assert_eq!(&out[..8], &[255, 0, 0, 255, 0, 0, 0, 0]); // transparent block stays transparent
                                                              // Large PNG thumbnails still come out at the exact requested size.
        let big = png(1003, 517, false);
        let out = transform(&big, &opts(Some(100), None, Fit::Cover, None)).unwrap();
        let m = metadata(&out).unwrap();
        assert_eq!((m.width, m.height), (100, 52));
    }

    #[test]
    fn exif_orientation_is_applied() {
        // 2x1 stored image [A B]; every orientation must place the pixels as EXIF defines.
        let p = || Pixels {
            w: 2,
            h: 1,
            channels: 3,
            data: vec![1, 1, 1, 2, 2, 2],
            icc: None,
        };
        let px = |o| {
            let r = orient(p(), o);
            (r.w, r.h, r.data.chunks(3).map(|c| c[0]).collect::<Vec<_>>())
        };
        assert_eq!(px(1), (2, 1, vec![1, 2]));
        assert_eq!(px(2), (2, 1, vec![2, 1]));
        assert_eq!(px(3), (2, 1, vec![2, 1]));
        assert_eq!(px(4), (2, 1, vec![1, 2]));
        assert_eq!(px(5), (1, 2, vec![1, 2]));
        assert_eq!(px(6), (1, 2, vec![1, 2])); // 90° clockwise: left pixel ends on top
        assert_eq!(px(7), (1, 2, vec![2, 1]));
        assert_eq!(px(8), (1, 2, vec![2, 1]));
        // TIFF parsing, both byte orders.
        let tiff = |le: bool, o: u16| {
            let mut t = if le {
                b"II*\0\x08\0\0\0".to_vec()
            } else {
                b"MM\0*\0\0\0\x08".to_vec()
            };
            let w16 = |v: u16| if le { v.to_le_bytes() } else { v.to_be_bytes() };
            t.extend(w16(1));
            t.extend(w16(0x0112));
            t.extend(w16(3));
            t.extend(if le {
                1u32.to_le_bytes()
            } else {
                1u32.to_be_bytes()
            });
            t.extend(w16(o));
            t.extend([0, 0]);
            t
        };
        assert_eq!(exif_orientation(&tiff(true, 6)), 6);
        assert_eq!(exif_orientation(&tiff(false, 8)), 8);
        assert_eq!(exif_orientation(&tiff(true, 99)), 1);
        assert_eq!(exif_orientation(b"junk"), 1);
    }

    #[test]
    fn flattens_alpha_onto_white_for_jpeg() {
        let mut out = Vec::new();
        let mut e = png::Encoder::new(&mut out, 8, 8);
        e.set_color(png::ColorType::Rgba);
        e.write_header()
            .unwrap()
            .write_image_data(&[0u8; 8 * 8 * 4])
            .unwrap(); // fully transparent black
        let jpg = transform(&out, &opts(None, None, Fit::Cover, Some(Format::Jpeg))).unwrap();
        let mut d = jpeg_decoder::Decoder::new(&jpg[..]);
        assert!(d.decode().unwrap().iter().all(|&v| v > 245)); // white, not black
    }
}
