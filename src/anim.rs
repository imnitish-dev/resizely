//! Animated GIF and WebP: every frame goes through resize and edits, out as GIF or WebP.

use super::{check_size, Format, Pixels, Result, MAX_PIXELS};

pub struct Frame {
    pub px: Pixels,
    /// How long the frame shows, in milliseconds.
    pub ms: u32,
}

fn rgba_frame(w: u32, h: u32, data: Vec<u8>, ms: u32) -> Frame {
    Frame {
        px: Pixels {
            w,
            h,
            channels: 4,
            data,
            icc: None,
        },
        ms,
    }
}

/// Every frame as a full RGBA canvas, or None when the image isn't animated.
pub fn decode(input: &[u8], format: Format) -> Result<Option<Vec<Frame>>> {
    let frames = match format {
        Format::Gif => {
            use image::AnimationDecoder;
            let d = image::codecs::gif::GifDecoder::new(std::io::Cursor::new(input))
                .map_err(|e| e.to_string())?;
            let mut out = Vec::new();
            let mut total = 0u64;
            for f in d.into_frames() {
                let f = f.map_err(|e| e.to_string())?;
                let (n, d) = f.delay().numer_denom_ms();
                let b = f.into_buffer();
                total += b.width() as u64 * b.height() as u64;
                if total > MAX_PIXELS {
                    return Err("animation has too many pixels in total".into());
                }
                out.push(rgba_frame(
                    b.width(),
                    b.height(),
                    b.into_raw(),
                    n / d.max(1),
                ));
            }
            out
        }
        Format::Webp => {
            let a = webp::AnimDecoder::new(input).decode()?;
            if !a.has_animation() {
                return Ok(None);
            }
            let mut out = Vec::new();
            let mut prev = 0;
            for i in 0..a.len() {
                let f = a.get_frame(i).ok_or("bad WebP frame")?;
                check_size(f.width() as u64, f.height() as u64 * (i as u64 + 1))?;
                let end = f.get_time_ms(); // the decoder reports when each frame ends
                let data = match f.get_layout() {
                    webp::PixelLayout::Rgba => f.get_image().to_vec(),
                    _ => f
                        .get_image()
                        .chunks_exact(3)
                        .flat_map(|c| [c[0], c[1], c[2], 255])
                        .collect(),
                };
                out.push(rgba_frame(
                    f.width(),
                    f.height(),
                    data,
                    (end - prev).max(0) as u32,
                ));
                prev = end;
            }
            out
        }
        _ => return Ok(None),
    };
    Ok((frames.len() > 1).then_some(frames))
}

pub fn encode(frames: &[Frame], format: Format, quality: u8) -> Result<Vec<u8>> {
    match format {
        Format::Gif => {
            use image::codecs::gif::{GifEncoder, Repeat};
            let mut out = Vec::new();
            {
                let mut e = GifEncoder::new_with_speed(&mut out, 10);
                e.set_repeat(Repeat::Infinite).map_err(|e| e.to_string())?;
                let frames = frames.iter().map(|f| {
                    let buf = image::RgbaImage::from_raw(f.px.w, f.px.h, super::ops::rgba(&f.px))
                        .unwrap();
                    image::Frame::from_parts(buf, 0, 0, image::Delay::from_numer_denom_ms(f.ms, 1))
                });
                e.encode_frames(frames).map_err(|e| e.to_string())?;
            }
            Ok(out)
        }
        Format::Webp => webp_encode(frames, quality),
        _ => Err("animated output needs format gif or webp".into()),
    }
}

/// libwebp's animation encoder, called directly so every frame keeps its own duration.
#[allow(unsafe_code)]
fn webp_encode(frames: &[Frame], quality: u8) -> Result<Vec<u8>> {
    use libwebp_sys::*;
    let (w, h) = (frames[0].px.w as i32, frames[0].px.h as i32);
    let err = |m: &str| format!("animated WebP encode failed: {m}");
    // SAFETY: every libwebp struct is initialised by its Init call before use, every picture is
    // freed after it is added, and the encoder is deleted on every path.
    unsafe {
        let mut opts: WebPAnimEncoderOptions = std::mem::zeroed();
        if WebPAnimEncoderOptionsInitInternal(&mut opts, WebPGetMuxABIVersion()) == 0 {
            return Err(err("options"));
        }
        opts.anim_params.loop_count = 0; // forever
        let enc = WebPAnimEncoderNewInternal(w, h, &opts, WebPGetMuxABIVersion());
        if enc.is_null() {
            return Err(err("out of memory"));
        }
        let mut config: WebPConfig = std::mem::zeroed();
        WebPInitConfig(&mut config);
        config.quality = quality as f32;
        let mut t = 0i32;
        for f in frames {
            let rgba = super::ops::rgba(&f.px);
            let mut pic: WebPPicture = std::mem::zeroed();
            WebPPictureInit(&mut pic);
            pic.use_argb = 1;
            pic.width = w;
            pic.height = h;
            let ok = WebPPictureImportRGBA(&mut pic, rgba.as_ptr(), w * 4) != 0
                && WebPAnimEncoderAdd(enc, &mut pic, t, &config) != 0;
            WebPPictureFree(&mut pic);
            if !ok {
                WebPAnimEncoderDelete(enc);
                return Err(err("frame"));
            }
            t += f.ms as i32;
        }
        WebPAnimEncoderAdd(enc, std::ptr::null_mut(), t, std::ptr::null()); // end time of the last frame
        let mut data: WebPData = std::mem::zeroed();
        let ok = WebPAnimEncoderAssemble(enc, &mut data) != 0;
        WebPAnimEncoderDelete(enc);
        if !ok {
            return Err(err("assemble"));
        }
        let out = std::slice::from_raw_parts(data.bytes, data.size).to_vec();
        WebPDataClear(&mut data);
        Ok(out)
    }
}
