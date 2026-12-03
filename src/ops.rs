//! Edits applied after resizing, on upright sRGB pixels: rotate, flip, blur, sharpen,
//! colour (same maths as the CSS filters of the same names) and image overlays.

use super::{Pixels, Result};
use image::{DynamicImage, ImageBuffer};

#[derive(Clone, Default, serde::Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Edits {
    /// Degrees clockwise. Multiples of 90 happen before `width`/`height` apply (like sharp);
    /// other angles turn the resized image and grow the canvas to fit, filled with `background`.
    pub rotate: f32,
    pub background: Option<Color>,
    /// Mirror top-to-bottom.
    pub flip: bool,
    /// Mirror left-to-right.
    pub flop: bool,
    /// Gaussian blur radius (sigma).
    pub blur: Option<f32>,
    /// Unsharp-mask radius (sigma).
    pub sharpen: Option<f32>,
    /// Multipliers, 1 = unchanged.
    pub brightness: Option<f32>,
    pub saturation: Option<f32>,
    pub contrast: Option<f32>,
    /// Degrees around the colour wheel.
    pub hue: Option<f32>,
    pub grayscale: bool,
    pub composite: Vec<Overlay>,
    /// Drawn after `composite`.
    pub text: Vec<Text>,
}

/// `#rgb`, `#rgba`, `#rrggbb` or `#rrggbbaa`.
#[derive(Clone, Copy, serde::Deserialize)]
#[serde(try_from = "String")]
pub struct Color(pub [u8; 4]);

impl TryFrom<String> for Color {
    type Error = String;
    fn try_from(s: String) -> Result<Color> {
        let bad = || format!("bad colour \"{s}\": use #rgb, #rgba, #rrggbb or #rrggbbaa");
        let hex = s.strip_prefix('#').ok_or_else(bad)?;
        let digits: Vec<u8> = hex
            .chars()
            .map(|c| c.to_digit(16).map(|d| d as u8))
            .collect::<Option<_>>()
            .ok_or_else(bad)?;
        let v: Vec<u8> = match digits.len() {
            3 | 4 => digits.iter().map(|d| d * 17).collect(),
            6 | 8 => digits.chunks(2).map(|c| c[0] * 16 + c[1]).collect(),
            _ => return Err(bad()),
        };
        Ok(Color([v[0], v[1], v[2], *v.get(3).unwrap_or(&255)]))
    }
}

#[derive(Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Overlay {
    /// Byte range of the overlay image inside `Options::extra` (lib/api.js packs them).
    pub input: [usize; 2],
    #[serde(flatten)]
    pub at: Place,
}

#[derive(Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Text {
    pub text: String,
    /// Font size in pixels.
    #[serde(default = "text_size")]
    pub size: f32,
    pub color: Option<Color>,
    pub font_family: Option<String>,
    /// Byte range of a TTF/OTF file inside `Options::extra`.
    pub font: Option<[usize; 2]>,
    #[serde(flatten)]
    pub at: Place,
}
fn text_size() -> f32 {
    48.0
}

/// Where an overlay or text goes, and how opaque it is.
#[derive(Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Place {
    pub left: Option<i64>,
    pub top: Option<i64>,
    #[serde(default)]
    pub gravity: Gravity,
    #[serde(default = "one")]
    pub opacity: f32,
}
fn one() -> f32 {
    1.0
}

/// Where an overlay goes when `left`/`top` aren't given (sharp's names).
#[derive(Clone, Copy, Default, serde::Deserialize)]
#[serde(try_from = "String")]
pub struct Gravity(f32, f32);

impl TryFrom<String> for Gravity {
    type Error = String;
    fn try_from(s: String) -> Result<Gravity> {
        let (x, y) = match s.as_str() {
            "center" | "centre" => (0.5, 0.5),
            "north" => (0.5, 0.0),
            "northeast" => (1.0, 0.0),
            "east" => (1.0, 0.5),
            "southeast" => (1.0, 1.0),
            "south" => (0.5, 1.0),
            "southwest" => (0.0, 1.0),
            "west" => (0.0, 0.5),
            "northwest" => (0.0, 0.0),
            _ => return Err(format!("unknown gravity \"{s}\": use center, north, northeast, east, southeast, south, southwest, west or northwest")),
        };
        Ok(Gravity(x, y))
    }
}

impl Edits {
    /// Whole quarter turns (0–3), or None for other angles.
    pub fn quarter_turns(&self) -> Option<usize> {
        let r = self.rotate.rem_euclid(360.0);
        (r % 90.0 == 0.0).then_some((r / 90.0) as usize)
    }

    fn check(&self) -> Result<()> {
        let positive = |name: &str, v: Option<f32>| match v {
            Some(v) if !(v.is_finite() && v > 0.0) => {
                Err(format!("{name} must be a positive number"))
            }
            _ => Ok(()),
        };
        positive("blur", self.blur)?;
        positive("sharpen", self.sharpen)?;
        for (name, v) in [
            ("brightness", self.brightness),
            ("saturation", self.saturation),
            ("contrast", self.contrast),
        ] {
            if v.is_some_and(|v| !(v.is_finite() && v >= 0.0)) {
                return Err(format!("{name} must be 0 or more (1 = unchanged)"));
            }
        }
        if !self.rotate.is_finite() || self.hue.is_some_and(|h| !h.is_finite()) {
            return Err("rotate and hue must be numbers".into());
        }
        Ok(())
    }
}

pub fn apply(mut p: Pixels, e: &Edits, extra: &[u8]) -> Result<Pixels> {
    e.check()?;
    match e.quarter_turns() {
        Some(q) => p = super::orient(p, [1, 6, 3, 8][q]), // EXIF codes for 0/90/180/270° clockwise
        None => p = rotate(p, e.rotate, e.background.map_or([0, 0, 0, 255], |c| c.0)),
    }
    if e.flip || e.flop {
        p = super::orient(
            p,
            if e.flip && e.flop {
                3
            } else if e.flip {
                4
            } else {
                2
            },
        );
    }
    if let Some(s) = e.blur {
        p = with_image(p, |i| i.fast_blur(s));
    }
    if let Some(s) = e.sharpen {
        p = with_image(p, |i| i.unsharpen(s, 0));
    }
    colour(&mut p, e);
    let bytes = |r: [usize; 2]| extra.get(r[0]..r[1]).ok_or("overlay bytes are missing");
    for o in &e.composite {
        composite(&mut p, &super::load(bytes(o.input)?)?, &o.at);
    }
    for t in &e.text {
        if !(t.size.is_finite() && t.size > 0.0) {
            return Err("text size must be a positive number".into());
        }
        let font = t.font.map(bytes).transpose()?;
        let color = t.color.map_or([0, 0, 0, 255], |c| c.0);
        let img = super::vector::text(&t.text, t.size, color, t.font_family.as_deref(), font)?;
        composite(&mut p, &img, &t.at);
    }
    Ok(p)
}

fn with_image(p: Pixels, f: impl FnOnce(DynamicImage) -> DynamicImage) -> Pixels {
    let Pixels {
        w,
        h,
        channels,
        data,
        icc,
    } = p;
    let img = if channels == 4 {
        DynamicImage::ImageRgba8(ImageBuffer::from_raw(w, h, data).unwrap())
    } else {
        DynamicImage::ImageRgb8(ImageBuffer::from_raw(w, h, data).unwrap())
    };
    Pixels {
        w,
        h,
        channels,
        data: f(img).into_bytes(),
        icc,
    }
}

/// One pass of a 3×3 matrix plus offset: brightness, saturation/grayscale, hue, contrast.
fn colour(p: &mut Pixels, e: &Edits) {
    let s = if e.grayscale {
        0.0
    } else {
        e.saturation.unwrap_or(1.0)
    };
    let (b, c, hue) = (
        e.brightness.unwrap_or(1.0),
        e.contrast.unwrap_or(1.0),
        e.hue.unwrap_or(0.0),
    );
    if s == 1.0 && b == 1.0 && c == 1.0 && hue % 360.0 == 0.0 {
        return;
    }
    let sat = [
        [0.213 + 0.787 * s, 0.715 - 0.715 * s, 0.072 - 0.072 * s],
        [0.213 - 0.213 * s, 0.715 + 0.285 * s, 0.072 - 0.072 * s],
        [0.213 - 0.213 * s, 0.715 - 0.715 * s, 0.072 + 0.928 * s],
    ];
    let (sn, cs) = hue.to_radians().sin_cos();
    let rot = [
        [
            0.213 + cs * 0.787 - sn * 0.213,
            0.715 - cs * 0.715 - sn * 0.715,
            0.072 - cs * 0.072 + sn * 0.928,
        ],
        [
            0.213 - cs * 0.213 + sn * 0.143,
            0.715 + cs * 0.285 + sn * 0.140,
            0.072 - cs * 0.072 - sn * 0.283,
        ],
        [
            0.213 - cs * 0.213 - sn * 0.787,
            0.715 - cs * 0.715 + sn * 0.715,
            0.072 + cs * 0.928 + sn * 0.072,
        ],
    ];
    let mut m = [[0f32; 3]; 3];
    for i in 0..3 {
        for j in 0..3 {
            m[i][j] = c * b * (0..3).map(|k| rot[i][k] * sat[k][j]).sum::<f32>();
        }
    }
    let off = 127.5 * (1.0 - c);
    for px in p.data.chunks_exact_mut(p.channels as usize) {
        let v = [px[0] as f32, px[1] as f32, px[2] as f32];
        for i in 0..3 {
            px[i] = (m[i][0] * v[0] + m[i][1] * v[1] + m[i][2] * v[2] + off)
                .round()
                .clamp(0.0, 255.0) as u8;
        }
    }
}

pub fn rgba(p: &Pixels) -> Vec<u8> {
    if p.channels == 4 {
        return p.data.clone();
    }
    p.data
        .chunks_exact(3)
        .flat_map(|c| [c[0], c[1], c[2], 255])
        .collect()
}

/// Turn by any angle (bilinear), growing the canvas to hold the corners.
fn rotate(p: Pixels, deg: f32, bg: [u8; 4]) -> Pixels {
    let (sn, cs) = deg.to_radians().sin_cos();
    let (w, h) = (p.w as f32, p.h as f32);
    let nw = (w * cs.abs() + h * sn.abs()).round().max(1.0) as usize;
    let nh = (w * sn.abs() + h * cs.abs()).round().max(1.0) as usize;
    let ch = if p.channels == 4 || bg[3] < 255 { 4 } else { 3 };
    let src = if ch == 4 { rgba(&p) } else { p.data.clone() };
    let (sw, sh) = (p.w as i64, p.h as i64);
    let at = |x: i64, y: i64, k: usize| -> f32 {
        if x < 0 || y < 0 || x >= sw || y >= sh {
            bg[k] as f32
        } else {
            src[(y * sw + x) as usize * ch + k] as f32
        }
    };
    let mut data = vec![0u8; nw * nh * ch];
    for y in 0..nh {
        for x in 0..nw {
            let (dx, dy) = (
                x as f32 + 0.5 - nw as f32 / 2.0,
                y as f32 + 0.5 - nh as f32 / 2.0,
            );
            let sx = cs * dx + sn * dy + w / 2.0 - 0.5;
            let sy = -sn * dx + cs * dy + h / 2.0 - 0.5;
            let (x0, y0) = (sx.floor(), sy.floor());
            let (fx, fy) = (sx - x0, sy - y0);
            let (x0, y0) = (x0 as i64, y0 as i64);
            for k in 0..ch {
                let top = at(x0, y0, k) * (1.0 - fx) + at(x0 + 1, y0, k) * fx;
                let bot = at(x0, y0 + 1, k) * (1.0 - fx) + at(x0 + 1, y0 + 1, k) * fx;
                data[(y * nw + x) * ch + k] = (top * (1.0 - fy) + bot * fy).round() as u8;
            }
        }
    }
    Pixels {
        w: nw as u32,
        h: nh as u32,
        channels: ch as u8,
        data,
        icc: None,
    }
}

/// Alpha-blend `ov` onto `p` ("over"), clipped to the canvas.
fn composite(p: &mut Pixels, ov: &Pixels, o: &Place) {
    let (bw, bh, ow, oh) = (p.w as i64, p.h as i64, ov.w as i64, ov.h as i64);
    let left = o
        .left
        .unwrap_or(((bw - ow) as f32 * o.gravity.0).round() as i64);
    let top = o
        .top
        .unwrap_or(((bh - oh) as f32 * o.gravity.1).round() as i64);
    let (bc, oc) = (p.channels as usize, ov.channels as usize);
    let opacity = o.opacity.clamp(0.0, 1.0);
    for y in top.max(0)..(top + oh).min(bh) {
        for x in left.max(0)..(left + ow).min(bw) {
            let s = &ov.data[(((y - top) * ow + (x - left)) as usize) * oc..][..oc];
            let a = if oc == 4 { s[3] as f32 / 255.0 } else { 1.0 } * opacity;
            let d = &mut p.data[((y * bw + x) as usize) * bc..][..bc];
            let da = if bc == 4 { d[3] as f32 / 255.0 } else { 1.0 };
            let out_a = a + da * (1.0 - a);
            if out_a > 0.0 {
                for k in 0..3 {
                    d[k] = ((s[k] as f32 * a + d[k] as f32 * da * (1.0 - a)) / out_a).round() as u8;
                }
            }
            if bc == 4 {
                d[3] = (out_a * 255.0).round() as u8;
            }
        }
    }
}
