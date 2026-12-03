#![deny(unsafe_code)] // our code has none; napi macros opt in locally

//! Decode → resize → encode in one call. Speed comes from JPEG shrink-on-load (the decoder
//! produces a 1/2, 1/4 or 1/8 size image directly, so most pixels are never made) and SIMD
//! resizing; memory stays low because the full-size image usually never exists.

mod anim;
mod ops;
mod vector;
#[cfg(any(target_arch = "wasm32", test))]
mod wasm_libc;

use fast_image_resize::{images::Image, FilterType, PixelType, ResizeAlg, ResizeOptions, Resizer};

pub type Result<T> = std::result::Result<T, String>;

/// Same default as sharp's `limitInputPixels`: refuse decompression bombs before allocating.
pub const MAX_PIXELS: u64 = 0x3FFF * 0x3FFF;

#[derive(Clone, Copy, PartialEq, Debug, serde::Deserialize)]
#[serde(try_from = "String")]
pub enum Format {
    Jpeg,
    Png,
    Webp,
    Avif,
    Heic,
    Gif,
    Tiff,
    Bmp,
    Ico,
    Qoi,
    Pnm,
    Jxl,
    Svg,
    Pdf,
}

const FORMATS: &str = "jpeg, png, webp, avif, heic, gif, tiff, bmp, ico, qoi, pnm, jxl, svg or pdf";

impl Format {
    pub fn sniff(b: &[u8]) -> Result<Format> {
        if b.starts_with(&[0xff, 0xd8, 0xff]) {
            Ok(Format::Jpeg)
        } else if b.starts_with(b"\x89PNG\r\n\x1a\n") {
            Ok(Format::Png)
        } else if b.len() >= 12 && &b[0..4] == b"RIFF" && &b[8..12] == b"WEBP" {
            Ok(Format::Webp)
        } else if b.starts_with(&[0xff, 0x0a]) || b.starts_with(b"\0\0\0\x0cJXL \r\n\x87\n") {
            Ok(Format::Jxl)
        } else if let Some(f) = Format::sniff_heif(b) {
            Ok(f)
        } else if b.starts_with(b"%PDF-") {
            Ok(Format::Pdf)
        } else if Format::is_svg(b) {
            Ok(Format::Svg)
        } else {
            use image::ImageFormat as I;
            match image::guess_format(b) {
                Ok(I::Gif) => Ok(Format::Gif),
                Ok(I::Tiff) => Ok(Format::Tiff),
                Ok(I::Bmp) => Ok(Format::Bmp),
                Ok(I::Ico) => Ok(Format::Ico),
                Ok(I::Qoi) => Ok(Format::Qoi),
                Ok(I::Pnm) => Ok(Format::Pnm),
                _ => Err(format!("unsupported input: expected a {FORMATS} image")),
            }
        }
    }
    /// XML whose first kilobytes contain an `<svg` element.
    fn is_svg(b: &[u8]) -> bool {
        let head = String::from_utf8_lossy(&b[..b.len().min(4096)]);
        let t = head.trim_start_matches('\u{feff}').trim_start();
        t.starts_with('<') && t.contains("<svg")
    }
    /// AVIF and HEIC share the HEIF container; the `ftyp` brands say which codec is inside.
    fn sniff_heif(b: &[u8]) -> Option<Format> {
        let len = u32::from_be_bytes(b.get(0..4)?.try_into().ok()?) as usize;
        if b.get(4..8)? != b"ftyp" {
            return None;
        }
        let brands: Vec<&[u8]> = b.get(8..len.min(b.len()))?.chunks_exact(4).collect();
        let has = |set: &[&[u8; 4]]| brands.iter().any(|x| set.iter().any(|s| *x == &s[..]));
        if has(&[b"avif", b"avis"]) {
            Some(Format::Avif)
        } else if has(&[
            b"heic", b"heix", b"heim", b"heis", b"hevc", b"hevx", b"mif1",
        ]) {
            Some(Format::Heic)
        } else {
            None
        }
    }
    pub fn parse(s: &str) -> Result<Format> {
        Ok(match s {
            "jpeg" | "jpg" => Format::Jpeg,
            "png" => Format::Png,
            "webp" => Format::Webp,
            "avif" => Format::Avif,
            "gif" => Format::Gif,
            "tiff" | "tif" => Format::Tiff,
            "bmp" => Format::Bmp,
            "ico" => Format::Ico,
            "qoi" => Format::Qoi,
            "jxl" => Format::Jxl,
            "heic" | "heif" | "pnm" | "svg" | "pdf" => {
                return Err(format!("\"{s}\" can be read but not written: use jpeg, png, webp, avif, gif, tiff, bmp, ico, qoi or jxl"))
            }
            _ => return Err(format!("unknown format \"{s}\": use jpeg, png, webp, avif, gif, tiff, bmp, ico, qoi or jxl")),
        })
    }
    pub fn name(self) -> &'static str {
        match self {
            Format::Jpeg => "jpeg",
            Format::Png => "png",
            Format::Webp => "webp",
            Format::Avif => "avif",
            Format::Heic => "heic",
            Format::Gif => "gif",
            Format::Tiff => "tiff",
            Format::Bmp => "bmp",
            Format::Ico => "ico",
            Format::Qoi => "qoi",
            Format::Pnm => "pnm",
            Format::Jxl => "jxl",
            Format::Svg => "svg",
            Format::Pdf => "pdf",
        }
    }
    /// Formats decoded and encoded through the `image` crate's codecs.
    fn image_format(self) -> Option<image::ImageFormat> {
        use image::ImageFormat as I;
        Some(match self {
            Format::Gif => I::Gif,
            Format::Tiff => I::Tiff,
            Format::Bmp => I::Bmp,
            Format::Ico => I::Ico,
            Format::Qoi => I::Qoi,
            Format::Pnm => I::Pnm,
            _ => return None,
        })
    }
}

/// How the image fits the requested box (same meaning as sharp's `fit`).
#[derive(Clone, Copy, PartialEq, Debug, Default, serde::Deserialize)]
#[serde(try_from = "String")]
pub enum Fit {
    /// Fill the box, cropping the overflow from the centre (sharp's default).
    #[default]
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

impl TryFrom<String> for Format {
    type Error = String;
    fn try_from(s: String) -> Result<Format> {
        Format::parse(&s)
    }
}
impl TryFrom<String> for Fit {
    type Error = String;
    fn try_from(s: String) -> Result<Fit> {
        Fit::parse(&s)
    }
}

/// Every option, as sent from JS (camelCase JSON). Unknown keys are ignored.
#[derive(Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Options {
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub fit: Fit,
    /// Output format; `None` keeps the input's.
    pub format: Option<Format>,
    /// 1–100, for JPEG, WebP and AVIF.
    pub quality: u8,
    /// Largest output in bytes. JPEG, WebP and AVIF pick the highest quality (up to `quality`) that fits.
    pub max_size: Option<u32>,
    /// Keep EXIF (camera, date, GPS…) in JPEG, PNG, WebP and AVIF output; orientation is reset to upright.
    pub keep_metadata: bool,
    /// Resize every frame of an animated GIF or WebP (output must be GIF or WebP); otherwise the first frame.
    pub animated: bool,
    /// PDF page to render, from 0.
    pub page: u32,
    #[serde(flatten)]
    pub edits: ops::Edits,
    /// Bytes that edits refer to by range (overlay images), sent next to the JSON.
    #[serde(skip)]
    pub extra: Vec<u8>,
}

impl Default for Options {
    fn default() -> Options {
        Options {
            width: None,
            height: None,
            fit: Fit::Cover,
            format: None,
            quality: 80,
            max_size: None,
            keep_metadata: false,
            animated: false,
            page: 0,
            edits: Default::default(),
            extra: Vec::new(),
        }
    }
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
    metadata_page(input, 0)
}

/// `page` picks the PDF page (from 0); other formats ignore it.
fn metadata_page(input: &[u8], page: usize) -> Result<Info> {
    let format = Format::sniff(input)?;
    let exif_o = || exif(input, format).map_or(1, exif_orientation);
    let (width, height, has_alpha, orientation) = match format {
        Format::Jpeg => {
            let mut d = jpeg_decoder::Decoder::new(input);
            d.read_info().map_err(|e| format!("invalid JPEG: {e}"))?;
            let i = d.info().ok_or("invalid JPEG")?;
            (i.width as u32, i.height as u32, false, exif_o())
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
            (i.width, i.height, alpha, exif_o())
        }
        Format::Webp => {
            let (w, h, alpha, _) = webp_codec::info(input)?;
            (w, h, alpha, exif_o())
        }
        Format::Avif => {
            let a =
                avif_parse::read_avif(&mut &input[..]).map_err(|e| format!("invalid AVIF: {e}"))?;
            let m = a
                .primary_item_metadata()
                .map_err(|e| format!("invalid AVIF: {e}"))?;
            (
                m.max_frame_width.get(),
                m.max_frame_height.get(),
                a.alpha_item.is_some(),
                1,
            )
        }
        Format::Svg => {
            let (w, h) = vector::svg_size(input)?;
            (w, h, true, 1)
        }
        Format::Pdf => {
            let (w, h) = vector::pdf_size(input, page)?;
            (w, h, false, 1)
        }
        // heif-oxide reports (and decodes to) the displayed orientation already.
        Format::Heic => {
            let m = heif_oxide::read_metadata(input).map_err(|e| format!("invalid HEIC: {e}"))?;
            (m.width, m.height, m.has_alpha, 1)
        }
        _ => {
            let mut d = codec(input, format)?;
            let (w, h) = d.dimensions();
            let o = d.orientation().map_or(1, |o| o.to_exif());
            (w, h, d.color_type().has_alpha(), o)
        }
    };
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

/// Decoder for the formats handled through the `image` crate's interface (incl. JPEG XL).
fn codec<'a>(input: &'a [u8], format: Format) -> Result<Box<dyn image::ImageDecoder + 'a>> {
    let err = |e: image::ImageError| format!("invalid {}: {e}", format.name().to_uppercase());
    let cur = std::io::Cursor::new(input);
    if format == Format::Jxl {
        return Ok(Box::new(
            jxl_oxide::integration::JxlDecoder::new(cur).map_err(err)?,
        ));
    }
    let f = format.image_format().ok_or("not an image-crate format")?;
    let mut r = image::ImageReader::with_format(cur, f);
    r.no_limits(); // our own pixel limit is checked before decoding
    Ok(Box::new(r.into_decoder().map_err(err)?))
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
        Format::Heic | Format::Avif => heif_exif(b).map(strip),
        _ => None,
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

/// EXIF of any input, for `keepMetadata`.
fn exif_owned(b: &[u8], format: Format) -> Option<Vec<u8>> {
    exif(b, format)
        .map(<[u8]>::to_vec)
        .or_else(|| codec(b, format).ok()?.exif_metadata().ok().flatten())
}

/// Set orientation (0x0112 in IFD0) to 1: the output pixels are already upright.
fn exif_upright(mut t: Vec<u8>) -> Vec<u8> {
    let le = t.starts_with(b"II");
    let rd = |t: &[u8], at: usize, n: usize| -> Option<usize> {
        let s = t.get(at..at + n)?;
        Some(if le {
            s.iter().rev().fold(0, |a, &c| a << 8 | c as usize)
        } else {
            s.iter().fold(0, |a, &c| a << 8 | c as usize)
        })
    };
    let find = |t: &[u8]| -> Option<usize> {
        let ifd = rd(t, 4, 4)?;
        (0..rd(t, ifd, 2)?)
            .map(|e| ifd + 2 + e * 12)
            .find(|&at| rd(t, at, 2) == Some(0x0112))
    };
    if let Some(at) = find(&t) {
        if let Some(v) = t.get_mut(at + 8..at + 10) {
            v.copy_from_slice(&if le { [1, 0] } else { [0, 1] });
        }
    }
    t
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
fn decode(
    input: &[u8],
    page: usize,
    need: impl Fn(u32, u32) -> Result<(u32, u32)>,
) -> Result<Pixels> {
    match Format::sniff(input)? {
        // Vectors render at the needed size directly, up or down.
        Format::Svg => {
            let (w, h) = vector::svg_size(input)?;
            let (nw, nh) = need(w.max(1), h.max(1))?;
            vector::svg_render(input, nw.max(1), nh.max(1))
        }
        Format::Pdf => {
            let (w, h) = vector::pdf_size(input, page)?;
            let (nw, nh) = need(w.max(1), h.max(1))?;
            vector::pdf_render(input, page, nw.max(1), nh.max(1))
        }
        Format::Jpeg => {
            let mut d = jpeg_decoder::Decoder::new(input);
            d.read_info().map_err(|e| format!("invalid JPEG: {e}"))?;
            let i = d.info().ok_or("invalid JPEG")?;
            check_size(i.width as u64, i.height as u64)?;
            let (nw, nh) = need(i.width as u32, i.height as u32)?;
            // jpeg-decoder only scales by 1/2, 1/4 or 1/8: when the result must be over half
            // size it decodes everything, and zune-jpeg does that ~3x faster.
            if nw * 2 > i.width as u32 || nh * 2 > i.height as u32 {
                if let Some(p) = jpeg_full(input) {
                    return Ok(p);
                }
            }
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
                // ponytail: decodes every frame to keep the first; a single-frame demux call if this shows up in profiles
                let first = anim::decode(input, Format::Webp)?.and_then(|f| f.into_iter().next());
                return first
                    .map(|f| f.px)
                    .ok_or_else(|| "invalid animated WebP".into());
            }
            let (nw, nh) = need(w, h)?;
            let k = (w / nw.max(1)).min(h / nh.max(1)).max(1);
            let (w, h, channels, data) = webp_codec::decode(input, k)?;
            Ok(Pixels {
                w,
                h,
                channels,
                data,
                icc: webp_chunk(input, b"ICCP").map(<[u8]>::to_vec),
            })
        }
        Format::Avif => avif_decode(input),
        Format::Heic => {
            let mut limits = heif_oxide::Limits::default();
            limits.max_pixels = MAX_PIXELS as usize;
            let img = heif_oxide::decode_bytes_with(input, &limits)
                .map_err(|e| format!("invalid HEIC: {e}"))?;
            let (channels, data) = match img.pixels {
                heif_oxide::Pixels::Rgb8(v) => (3, v),
                heif_oxide::Pixels::Rgba8(v) => (4, v),
                heif_oxide::Pixels::Rgb16(v) => (3, v.iter().map(|&s| (s >> 8) as u8).collect()),
                heif_oxide::Pixels::Rgba16(v) => (4, v.iter().map(|&s| (s >> 8) as u8).collect()),
            };
            Ok(Pixels {
                w: img.width,
                h: img.height,
                channels,
                data,
                icc: heif_icc(input),
            })
        }
        format => {
            let mut d = codec(input, format)?;
            let (w, h) = d.dimensions();
            check_size(w as u64, h as u64)?;
            let icc = d.icc_profile().ok().flatten();
            if format == Format::Tiff {
                if let Some(p) = tiff_parallel(input) {
                    return Ok(Pixels { icc, ..p });
                }
            }
            let alpha = d.color_type().has_alpha();
            // Multi-frame formats (GIF, ICO, TIFF) give their first frame / largest icon.
            let img = image::DynamicImage::from_decoder(d)
                .map_err(|e| format!("invalid {}: {e}", format.name().to_uppercase()))?;
            let (channels, data) = if alpha {
                (4, img.into_rgba8().into_raw())
            } else {
                (3, img.into_rgb8().into_raw())
            };
            Ok(Pixels {
                w,
                h,
                channels,
                data,
                icc,
            })
        }
    }
}

/// The ICC profile of a HEIF/AVIF file: `meta` → `iprp` → `ipco` → `colr` of type `prof`/`rICC`.
/// (type, body) of each ISO-BMFF box in `b`.
fn heif_boxes(mut b: &[u8]) -> impl Iterator<Item = (&[u8], &[u8])> {
    std::iter::from_fn(move || {
        let size = u32::from_be_bytes(b.get(0..4)?.try_into().ok()?) as usize;
        let size = if size == 0 { b.len() } else { size }; // 0 = to end of file
        let (head, rest) = (b.get(4..8)?, b.get(8..size)?);
        b = &b[size..];
        Some((head, rest))
    })
}
fn heif_child<'a>(b: &'a [u8], t: &[u8]) -> Option<&'a [u8]> {
    heif_boxes(b).find(|(n, _)| *n == t).map(|(_, body)| body)
}

fn heif_icc(b: &[u8]) -> Option<Vec<u8>> {
    let meta = heif_child(b, b"meta")?.get(4..)?; // full box: skip version + flags
    let ipco = heif_child(heif_child(meta, b"iprp")?, b"ipco")?;
    heif_boxes(ipco)
        .filter(|(n, _)| *n == b"colr")
        .find_map(|(_, c)| matches!(c.get(0..4)?, b"prof" | b"rICC").then(|| c[4..].to_vec()))
}

/// The Exif item of a HEIC/AVIF file: `iinf` names it, `iloc` says where its bytes are.
fn heif_exif(b: &[u8]) -> Option<&[u8]> {
    let n = |s: &[u8], at: usize, len: usize| -> Option<usize> {
        Some(
            s.get(at..at + len)?
                .iter()
                .fold(0, |a, &c| a << 8 | c as usize),
        )
    };
    let meta = heif_child(b, b"meta")?.get(4..)?;
    let iinf = heif_child(meta, b"iinf")?;
    let id =
        heif_boxes(iinf.get(if *iinf.first()? == 0 { 6 } else { 8 }..)?).find_map(|(t, e)| {
            let v = *e.first()?;
            let (id, at) = if v >= 3 {
                (n(e, 4, 4)?, 8)
            } else {
                (n(e, 4, 2)?, 6)
            };
            (t == b"infe" && v >= 2 && e.get(at + 2..at + 6)? == b"Exif").then_some(id)
        })?;
    let l = heif_child(meta, b"iloc")?;
    let v = *l.first()?;
    let (os, ls, bs) = (
        (l.get(4)? >> 4) as usize,
        (l[4] & 15) as usize,
        (l.get(5)? >> 4) as usize,
    );
    let is = if v >= 1 { (l[5] & 15) as usize } else { 0 };
    let idn = if v < 2 { 2 } else { 4 };
    let (count, mut at) = (n(l, 6, idn)?, 6 + idn);
    for _ in 0..count {
        let item = n(l, at, idn)?;
        at += idn;
        let method = if v >= 1 {
            at += 2;
            n(l, at - 2, 2)? & 15
        } else {
            0
        };
        let base = n(l, at + 2, bs)?; // after data_reference_index
        at += 2 + bs;
        let extents = n(l, at, 2)?;
        at += 2;
        let (off, len) = (n(l, at + is, os)?, n(l, at + is + os, ls)?);
        at += extents * (is + os + ls);
        if item == id && method == 0 {
            let data = b.get(base + off..base + off + len)?;
            return data.get(4 + n(data, 0, 4)?..); // skip the offset to the TIFF header
        }
    }
    None
}

/// AVIF decoding uses rav1d, which needs a libc, so it is native-only for now.
#[cfg(not(target_arch = "wasm32"))]
fn avif_decode(input: &[u8]) -> Result<Pixels> {
    use avif_decode::Image as I;
    let err = |e: avif_decode::Error| format!("invalid AVIF: {e}");
    let i = metadata(input)?;
    check_size(i.width as u64, i.height as u64)?;
    let img = avif_decode::Decoder::from_avif(input)
        .map_err(err)?
        .to_image()
        .map_err(err)?;
    let hi = |v: u16| (v >> 8) as u8;
    let (w, h, channels, data): (usize, usize, u8, Vec<u8>) = match img {
        I::Rgb8(i) => (
            i.width(),
            i.height(),
            3,
            i.pixels().flat_map(|p| [p.r, p.g, p.b]).collect(),
        ),
        I::Rgba8(i) => (
            i.width(),
            i.height(),
            4,
            i.pixels().flat_map(|p| [p.r, p.g, p.b, p.a]).collect(),
        ),
        I::Rgb16(i) => (
            i.width(),
            i.height(),
            3,
            i.pixels()
                .flat_map(|p| [hi(p.r), hi(p.g), hi(p.b)])
                .collect(),
        ),
        I::Rgba16(i) => (
            i.width(),
            i.height(),
            4,
            i.pixels()
                .flat_map(|p| [hi(p.r), hi(p.g), hi(p.b), hi(p.a)])
                .collect(),
        ),
        I::Gray8(i) => (
            i.width(),
            i.height(),
            3,
            i.pixels().flat_map(|p| [p.value(); 3]).collect(),
        ),
        I::Gray16(i) => (
            i.width(),
            i.height(),
            3,
            i.pixels().flat_map(|p| [hi(p.value()); 3]).collect(),
        ),
    };
    Ok(Pixels {
        w: w as u32,
        h: h as u32,
        channels,
        data,
        icc: heif_icc(input),
    })
}
#[cfg(target_arch = "wasm32")]
fn avif_decode(_: &[u8]) -> Result<Pixels> {
    Err("AVIF input is not supported in the WebAssembly build yet (AVIF output is)".into())
}

/// Most TIFFs are split into strips that compress independently: decode them on every core
/// (libtiff, inside sharp, reads them one by one). Covers 8-bit RGB/RGBA in strips; anything
/// else returns None and goes through the regular decoder.
#[cfg(not(target_arch = "wasm32"))]
fn tiff_parallel(input: &[u8]) -> Option<Pixels> {
    use tiff::decoder::{ChunkType, Decoder};
    use tiff::{tags::Tag, ColorType};
    let open = || Decoder::new(std::io::Cursor::new(input)).ok();
    let mut d = open()?;
    let (w, h) = d.dimensions().ok()?;
    let ch = match d.colortype().ok()? {
        ColorType::RGB(8) => 3,
        ColorType::RGBA(8) => 4,
        _ => return None,
    };
    let chunky = d
        .find_tag_unsigned::<u16>(Tag::PlanarConfiguration)
        .ok()?
        .unwrap_or(1)
        == 1;
    if d.get_chunk_type() != ChunkType::Strip || !chunky {
        return None;
    }
    let strips = d.strip_count().ok()? as usize;
    let row = w as usize * ch;
    let mut data = vec![0u8; row * h as usize];
    let per_strip = row * d.chunk_dimensions().1 as usize;
    let threads = std::thread::available_parallelism()
        .map_or(1, |n| n.get())
        .min(strips);
    if threads < 2 || per_strip == 0 || data.len().div_ceil(per_strip) != strips {
        return None;
    }
    let mut work: Vec<Vec<(u32, &mut [u8])>> = (0..threads).map(|_| Vec::new()).collect();
    for (i, buf) in data.chunks_mut(per_strip).enumerate() {
        work[i % threads].push((i as u32, buf));
    }
    let ok = std::thread::scope(|s| {
        let jobs: Vec<_> = work
            .into_iter()
            .map(|strips| {
                s.spawn(move || {
                    let mut d = open()?;
                    strips
                        .into_iter()
                        .try_for_each(|(i, buf)| d.read_chunk_bytes(i, buf).ok())
                })
            })
            .collect();
        jobs.into_iter().all(|j| j.join().ok().flatten().is_some())
    });
    ok.then_some(Pixels {
        w,
        h,
        channels: ch as u8,
        data,
        icc: None,
    })
}
#[cfg(target_arch = "wasm32")]
fn tiff_parallel(_: &[u8]) -> Option<Pixels> {
    None // no threads
}

/// Full-size JPEG decoding with zune-jpeg (SIMD). YCbCr/grey/RGB only; None (fall back to
/// jpeg-decoder) for CMYK and anything zune-jpeg rejects.
fn jpeg_full(input: &[u8]) -> Option<Pixels> {
    use zune_core::{bytestream::ZCursor, colorspace::ColorSpace, options::DecoderOptions};
    let opts = DecoderOptions::default()
        .jpeg_set_out_colorspace(ColorSpace::RGB)
        .set_max_width(usize::MAX)
        .set_max_height(usize::MAX); // our own pixel limit was checked already
    let mut d = zune_jpeg::JpegDecoder::new_with_options(ZCursor::new(input), opts);
    d.decode_headers().ok()?;
    if !matches!(
        d.input_colorspace()?,
        ColorSpace::YCbCr | ColorSpace::Luma | ColorSpace::RGB
    ) {
        return None;
    }
    let data = d.decode().ok()?;
    let (w, h) = d.dimensions()?;
    (data.len() == w * h * 3).then(|| Pixels {
        w: w as u32,
        h: h as u32,
        channels: 3,
        data,
        icc: d.icc_profile(),
    })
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

/// WebP via libwebp, natively and in WASM.
mod webp_codec {
    use super::Result;
    /// (width, height, has_alpha, animated)
    pub fn info(b: &[u8]) -> Result<(u32, u32, bool, bool)> {
        let f = webp::BitstreamFeatures::new(b).ok_or("invalid WebP")?;
        Ok((f.width(), f.height(), f.has_alpha(), f.has_animation()))
    }
    /// Decodes at 1/`k` of the size: libwebp scales while decoding, so the full-size image
    /// never exists (like JPEG's DCT scaling).
    #[allow(unsafe_code)]
    pub fn decode(b: &[u8], k: u32) -> Result<(u32, u32, u8, Vec<u8>)> {
        use libwebp_sys as sys;
        let (sw, sh, alpha, _) = info(b)?;
        let (w, h, ch) = ((sw / k).max(1), (sh / k).max(1), if alpha { 4 } else { 3 });
        let mut out = vec![0u8; w as usize * h as usize * ch];
        let mut cfg = sys::WebPDecoderConfig::new().map_err(|_| "libwebp version mismatch")?;
        cfg.options.use_threads = 1;
        if k > 1 {
            cfg.options.use_scaling = 1;
            cfg.options.scaled_width = w as i32;
            cfg.options.scaled_height = h as i32;
        }
        cfg.output.colorspace = if alpha {
            sys::WEBP_CSP_MODE::MODE_RGBA
        } else {
            sys::WEBP_CSP_MODE::MODE_RGB
        };
        cfg.output.is_external_memory = 1;
        cfg.output.u.RGBA = sys::WebPRGBABuffer {
            rgba: out.as_mut_ptr(),
            stride: (w as usize * ch) as i32,
            size: out.len(),
        };
        // SAFETY: libwebp writes at most `size` bytes into `out`, which outlives the call;
        // with external memory there is nothing for libwebp to free.
        let status = unsafe { sys::WebPDecode(b.as_ptr(), b.len(), &mut cfg) };
        if status != sys::VP8StatusCode::VP8_STATUS_OK {
            return Err(format!("invalid WebP (libwebp status {})", status as i32));
        }
        Ok((w, h, ch as u8, out))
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

/// Append an EXIF chunk, switching a simple WebP to the extended (VP8X) layout if needed.
fn webp_add_exif(webp: Vec<u8>, exif: &[u8], w: u32, h: u32, alpha: bool) -> Vec<u8> {
    let mut body = webp[12..].to_vec();
    if body.starts_with(b"VP8X") {
        body[8] |= 0x08;
    } else {
        let (w, h) = ((w - 1).to_le_bytes(), (h - 1).to_le_bytes());
        let flags = 0x08 | if alpha { 0x10 } else { 0 };
        let vp8x = [
            b"VP8X",
            &10u32.to_le_bytes()[..],
            &[flags, 0, 0, 0],
            &w[..3],
            &h[..3],
        ]
        .concat();
        body = [vp8x, body].concat();
    }
    body.extend_from_slice(b"EXIF");
    body.extend_from_slice(&(exif.len() as u32).to_le_bytes());
    body.extend_from_slice(exif);
    if exif.len() % 2 == 1 {
        body.push(0);
    }
    [
        b"RIFF",
        &(body.len() as u32 + 4).to_le_bytes()[..],
        b"WEBP",
        &body,
    ]
    .concat()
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
    // Rows are independent: split big images across cores (one thread in WASM).
    let mut out = vec![0; p.data.len()];
    let threads = if cfg!(target_arch = "wasm32") || p.data.len() < 1 << 20 {
        1
    } else {
        std::thread::available_parallelism().map_or(1, |n| n.get())
    };
    let chunk = (p.h as usize).div_ceil(threads) * p.w as usize * p.channels as usize;
    let ok = threads == 1 && t.transform(&p.data, &mut out).is_ok()
        || threads > 1
            && std::thread::scope(|s| {
                let jobs: Vec<_> = p
                    .data
                    .chunks(chunk)
                    .zip(out.chunks_mut(chunk))
                    .map(|(src, dst)| {
                        let t = &t;
                        s.spawn(move || t.transform(src, dst).is_ok())
                    })
                    .collect();
                jobs.into_iter().all(|j| j.join().unwrap_or(false))
            });
    if ok {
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

fn color_type(p: &Pixels) -> image::ExtendedColorType {
    if p.channels == 4 {
        image::ExtendedColorType::Rgba8
    } else {
        image::ExtendedColorType::Rgb8
    }
}

fn encode(p: &Pixels, format: Format, quality: u8, exif: Option<&[u8]>) -> Result<Vec<u8>> {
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
            let mut e = jpeg_encoder::Encoder::new(&mut out, quality);
            e.set_optimized_huffman_tables(true); // per-image tables, as sharp/libjpeg do: smaller files, same pixels
            if let Some(t) = exif.filter(|t| t.len() <= 65527) {
                e.add_app_segment(1, [b"Exif\0\0", t].concat())
                    .map_err(|e| e.to_string())?;
            }
            e.encode(rgb, w, h, jpeg_encoder::ColorType::Rgb)
                .map_err(|e| e.to_string())?;
        }
        Format::Png => {
            let mut info = png::Info::with_size(p.w, p.h);
            info.color_type = if p.channels == 4 {
                png::ColorType::Rgba
            } else {
                png::ColorType::Rgb
            };
            info.exif_metadata = exif.map(Into::into);
            let e = png::Encoder::with_info(&mut out, info).map_err(|e| e.to_string())?;
            e.write_header()
                .and_then(|mut w| w.write_image_data(&p.data))
                .map_err(|e| e.to_string())?;
        }
        Format::Webp => {
            out = webp_codec::encode(&p.data, p.w, p.h, p.channels, quality)?;
            if let Some(t) = exif {
                out = webp_add_exif(out, t, p.w, p.h, p.channels == 4);
            }
        }
        Format::Avif => {
            use rgb::FromSlice;
            // Speed 6 of 1–10: close to sharp's default effort for a fraction of the time.
            let enc = ravif::Encoder::new()
                .with_quality(quality as f32)
                .with_alpha_quality(quality as f32)
                .with_speed(6);
            let enc = match exif {
                Some(t) => enc.with_exif(t),
                None => enc,
            };
            let (w, h) = (p.w as usize, p.h as usize);
            let r = if p.channels == 4 {
                enc.encode_rgba(ravif::Img::new(p.data.as_rgba(), w, h))
            } else {
                enc.encode_rgb(ravif::Img::new(p.data.as_rgb(), w, h))
            };
            out = r.map_err(|e| format!("AVIF encode failed: {e}"))?.avif_file;
        }
        Format::Gif => {
            // Speed 10 of 1–30 (NeuQuant palette); image's default of 1 is ~5x slower for no visible gain.
            image::codecs::gif::GifEncoder::new_with_speed(&mut out, 10)
                .encode(&p.data, p.w, p.h, color_type(p))
                .map_err(|e| e.to_string())?;
        }
        Format::Jxl => {
            // Lossless (the only permissively licensed Rust JPEG XL encoder): `quality` is ignored.
            use zune_core::{bit_depth::BitDepth, colorspace::ColorSpace, options::EncoderOptions};
            let cs = if p.channels == 4 {
                ColorSpace::RGBA
            } else {
                ColorSpace::RGB
            };
            let mut opt = EncoderOptions::new(p.w as usize, p.h as usize, cs, BitDepth::Eight);
            if cfg!(target_arch = "wasm32") {
                opt = opt.set_num_threads(1); // no threads in WASM
            }
            zune_jpegxl::JxlSimpleEncoder::new(&p.data, opt)
                .encode(&mut out)
                .map_err(|e| format!("JPEG XL encode failed: {e:?}"))?;
        }
        Format::Heic | Format::Pnm | Format::Svg | Format::Pdf => {
            return Err(format!("{} output is not supported", format.name()))
        }
        f => {
            let f = f.image_format().ok_or("unsupported output")?;
            // ICO readers (Windows, image-rs) expect RGBA icons.
            let rgba;
            let (data, ct) = if f == image::ImageFormat::Ico && p.channels == 3 {
                rgba = p
                    .data
                    .chunks_exact(3)
                    .flat_map(|c| [c[0], c[1], c[2], 255])
                    .collect::<Vec<_>>();
                (&rgba[..], image::ExtendedColorType::Rgba8)
            } else {
                (&p.data[..], color_type(p))
            };
            image::write_buffer_with_format(
                &mut std::io::Cursor::new(&mut out),
                data,
                p.w,
                p.h,
                ct,
                f,
            )
            .map_err(|e| e.to_string())?;
        }
    }
    Ok(out)
}

/// Full-size, upright sRGB pixels (overlay images).
fn load(input: &[u8]) -> Result<Pixels> {
    let info = metadata(input)?;
    let mut p = orient(decode(input, 0, |w, h| Ok((w, h)))?, info.orientation);
    to_srgb(&mut p);
    Ok(p)
}

/// Decode, resize and encode in one pass.
pub fn transform(input: &[u8], o: &Options) -> Result<Vec<u8>> {
    if !(1..=100).contains(&o.quality) {
        return Err("quality must be between 1 and 100".into());
    }
    let info = metadata_page(input, o.page as usize)?;
    // Formats that can't be written default to JPEG, or PNG when there is transparency.
    let out_format = match (o.format, info.format) {
        (Some(f), _) => f,
        (None, Format::Heic | Format::Jxl | Format::Pnm | Format::Svg | Format::Pdf)
            if info.has_alpha =>
        {
            Format::Png
        }
        (None, Format::Heic | Format::Jxl | Format::Pnm | Format::Svg | Format::Pdf) => {
            Format::Jpeg
        }
        (None, f) => f,
    };
    // Sizes are for the image as displayed; the pixels are stored rotated when orientation >= 5,
    // so swap the requested box into the stored frame and rotate the (small) result at the end.
    // A quarter-turn `rotate` is the same trick: the box applies to the turned image.
    let turned = o.edits.quarter_turns().is_some_and(|q| q % 2 == 1);
    let swap = (info.orientation >= 5) != turned;
    let stored = Options {
        width: if swap { o.height } else { o.width },
        height: if swap { o.width } else { o.height },
        fit: o.fit,
        ..Default::default()
    };
    let b = &stored;
    let (sw, sh) = if info.orientation >= 5 {
        (info.height, info.width)
    } else {
        (info.width, info.height)
    };
    // The decoder may shrink while loading, but never below what the final crop/resize needs.
    let need = |sw: u32, sh: u32| -> Result<(u32, u32)> {
        let (w, h) = target_size(sw, sh, b)?;
        let s = match o.fit {
            Fit::Inside => (w as f64 / sw as f64).min(h as f64 / sh as f64),
            _ => (w as f64 / sw as f64).max(h as f64 / sh as f64),
        };
        Ok(((sw as f64 * s).ceil() as u32, (sh as f64 * s).ceil() as u32))
    };
    // Sizes come from the original dimensions, so shrink-on-load can't change the result.
    let (w, h) = target_size(sw, sh, b)?;
    let exif = o
        .keep_metadata
        .then(|| exif_owned(input, info.format))
        .flatten()
        .map(exif_upright);
    if o.animated && matches!(out_format, Format::Gif | Format::Webp) {
        if let Some(frames) = anim::decode(input, info.format)? {
            let frames = frames
                .into_iter()
                .map(|f| {
                    let px = orient(resize(f.px, w, h, o.fit)?, info.orientation);
                    Ok(anim::Frame {
                        px: ops::apply(px, &o.edits, &o.extra)?,
                        ms: f.ms,
                    })
                })
                .collect::<Result<Vec<_>>>()?;
            let (w, h) = (frames[0].px.w, frames[0].px.h);
            return fit_max_size(o, out_format, (w, h), |q| {
                anim::encode(&frames, out_format, q)
            });
        }
    }
    let px = decode(input, o.page as usize, need)?;
    let mut px = orient(resize(px, w, h, o.fit)?, info.orientation);
    to_srgb(&mut px);
    let px = ops::apply(px, &o.edits, &o.extra)?;
    fit_max_size(o, out_format, (px.w, px.h), |q| {
        encode(&px, out_format, q, exif.as_deref())
    })
}

/// Encode at `quality`; with `maxSize`, binary-search the highest quality that fits.
fn fit_max_size(
    o: &Options,
    format: Format,
    (w, h): (u32, u32),
    encode: impl Fn(u8) -> Result<Vec<u8>>,
) -> Result<Vec<u8>> {
    let out = encode(o.quality)?;
    let Some(max) = o.max_size.map(|m| m as usize) else {
        return Ok(out);
    };
    if out.len() <= max {
        return Ok(out);
    }
    let too_big = || {
        format!(
            "can't fit {w}x{h} {} in {max} bytes; use a smaller width/height",
            format.name()
        )
    };
    if !matches!(format, Format::Jpeg | Format::Webp | Format::Avif) {
        return Err(too_big());
    }
    // Size grows with quality, so binary-search the highest quality that fits.
    let (mut lo, mut hi, mut best) = (1, o.quality - 1, None);
    while lo <= hi {
        let q = lo + (hi - lo) / 2;
        let b = encode(q)?;
        if b.len() <= max {
            best = Some(b);
            lo = q + 1;
        } else {
            hi = q - 1;
        }
    }
    best.ok_or_else(too_big)
}

/// Many images with the same options, spread over every core. One result per input, in order.
pub fn transform_many<I: AsRef<[u8]> + Sync>(inputs: &[I], o: &Options) -> Vec<Result<Vec<u8>>> {
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Mutex,
    };
    let next = AtomicUsize::new(0);
    let out: Vec<Mutex<Option<Result<Vec<u8>>>>> =
        inputs.iter().map(|_| Mutex::new(None)).collect();
    let threads = std::thread::available_parallelism()
        .map_or(1, |n| n.get())
        .min(inputs.len());
    std::thread::scope(|s| {
        for _ in 0..threads {
            s.spawn(|| loop {
                let i = next.fetch_add(1, Ordering::Relaxed);
                let Some(input) = inputs.get(i) else { break };
                *out[i].lock().unwrap() = Some(transform(input.as_ref(), o));
            });
        }
    });
    out.into_iter()
        .map(|m| m.into_inner().unwrap().unwrap())
        .collect()
}

// Both bindings expose the same raw API; lib/api.js turns it into the public one.

#[cfg(any(feature = "napi", feature = "wasm"))]
fn options(json: &str, extra: &[u8]) -> Result<Options> {
    let mut o: Options = serde_json::from_str(json).map_err(|e| {
        let m = e.to_string();
        m.split(" at line ").next().unwrap_or(&m).to_string()
    })?;
    o.extra = extra.to_vec();
    Ok(o)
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
        options: String,
        extra: &[u8],
    ) -> napi::Result<AsyncTask<Transform>> {
        let o = super::options(&options, extra).map_err(Error::from_reason)?;
        Ok(AsyncTask::new(Transform(input, o)))
    }

    /// Holds references to the caller's buffers; results are a Buffer or an error message each.
    pub struct TransformMany(Vec<Uint8Array>, super::Options);
    impl Task for TransformMany {
        type Output = Vec<std::result::Result<Vec<u8>, String>>;
        type JsValue = Vec<Either<Buffer, String>>;
        fn compute(&mut self) -> napi::Result<Self::Output> {
            Ok(super::transform_many(&self.0, &self.1))
        }
        fn resolve(&mut self, _: Env, out: Self::Output) -> napi::Result<Self::JsValue> {
            Ok(out
                .into_iter()
                .map(|r| match r {
                    Ok(b) => Either::A(b.into()),
                    Err(e) => Either::B(e),
                })
                .collect())
        }
    }

    #[napi(ts_return_type = "Promise<Array<Buffer | string>>")]
    pub fn transform_many(
        inputs: Vec<Uint8Array>,
        options: String,
        extra: &[u8],
    ) -> napi::Result<AsyncTask<TransformMany>> {
        let o = super::options(&options, extra).map_err(Error::from_reason)?;
        Ok(AsyncTask::new(TransformMany(inputs, o)))
    }

    #[napi]
    pub fn transform_sync(input: &[u8], options: String, extra: &[u8]) -> napi::Result<Buffer> {
        let o = super::options(&options, extra).map_err(Error::from_reason)?;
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

    fn opts(options: &str, extra: &[u8]) -> Result<super::Options, JsError> {
        super::options(options, extra).map_err(|e| JsError::new(&e))
    }

    /// No threads in WASM: the async API (lib/api.js) wraps this synchronous call.
    #[wasm_bindgen(js_name = transformSync)]
    pub fn transform_sync(input: &[u8], options: String, extra: &[u8]) -> Result<Vec<u8>, JsError> {
        super::transform(input, &opts(&options, extra)?).map_err(|e| JsError::new(&e))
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
            ..Default::default()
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

    #[test]
    fn tiff_strips_decode_in_parallel_identically() {
        // 3 strips of 16 rows (+ a short last one), so the parallel path is the one taken.
        let (w, h) = (40u32, 40u32);
        let rgb: Vec<u8> = (0..w * h * 3).map(|i| (i * 7 % 251) as u8).collect();
        let mut tif = std::io::Cursor::new(Vec::new());
        let mut enc = tiff::encoder::TiffEncoder::new(&mut tif).unwrap();
        let mut img = enc
            .new_image::<tiff::encoder::colortype::RGB8>(w, h)
            .unwrap();
        img.rows_per_strip(16).unwrap();
        img.write_data(&rgb).unwrap();
        let tif = tif.into_inner();
        let p = tiff_parallel(&tif).expect("parallel path");
        assert_eq!((p.w, p.h, p.channels), (w, h, 3));
        assert_eq!(p.data, rgb);
    }
}
