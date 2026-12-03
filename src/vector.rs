//! Vector inputs (SVG, PDF), rendered straight at the size the output needs so they stay sharp.

use super::{check_size, Pixels, Result};
use resvg::{tiny_skia, usvg};

/// System fonts, scanned once (none in WASM).
fn system_fonts() -> std::sync::Arc<usvg::fontdb::Database> {
    use std::sync::{Arc, OnceLock};
    static FONTS: OnceLock<Arc<usvg::fontdb::Database>> = OnceLock::new();
    FONTS
        .get_or_init(|| {
            let mut db = usvg::fontdb::Database::new();
            db.load_system_fonts();
            Arc::new(db)
        })
        .clone()
}

fn parse(svg: &[u8], fontdb: std::sync::Arc<usvg::fontdb::Database>) -> Result<usvg::Tree> {
    let mut opt = usvg::Options {
        fontdb,
        ..Default::default()
    };
    // Only images embedded as data: URLs. Never read a file an SVG names: inputs may be untrusted.
    opt.image_href_resolver.resolve_string = Box::new(|_, _| None);
    usvg::Tree::from_data(svg, &opt).map_err(|e| format!("invalid SVG: {e}"))
}

fn svg_tree(input: &[u8]) -> Result<usvg::Tree> {
    parse(input, system_fonts())
}

fn rasterize(tree: &usvg::Tree, w: u32, h: u32, t: tiny_skia::Transform) -> Result<Pixels> {
    check_size(w as u64, h as u64)?;
    let mut pm = tiny_skia::Pixmap::new(w, h).ok_or("render size is invalid")?;
    resvg::render(tree, t, &mut pm.as_mut());
    Ok(Pixels {
        w,
        h,
        channels: 4,
        data: pm.take_demultiplied(),
        icc: None,
    })
}

pub fn svg_size(input: &[u8]) -> Result<(u32, u32)> {
    let s = svg_tree(input)?.size();
    Ok((s.width().ceil() as u32, s.height().ceil() as u32))
}

pub fn svg_render(input: &[u8], w: u32, h: u32) -> Result<Pixels> {
    let tree = svg_tree(input)?;
    let s = tree.size();
    rasterize(
        &tree,
        w,
        h,
        tiny_skia::Transform::from_scale(w as f32 / s.width(), h as f32 / s.height()),
    )
}

/// Text as a transparent image cropped to its ink, laid out by usvg (`\n` starts a new line).
/// Uses `font` (TTF/OTF bytes) if given, else system fonts.
pub fn text(
    t: &str,
    size: f32,
    rgba: [u8; 4],
    family: Option<&str>,
    font: Option<&[u8]>,
) -> Result<Pixels> {
    let db = match font {
        Some(b) => {
            let mut db = usvg::fontdb::Database::new();
            db.load_font_data(b.to_vec());
            if db.is_empty() {
                return Err("text font must be a TTF, OTF or TTC file".into());
            }
            std::sync::Arc::new(db)
        }
        None => system_fonts(),
    };
    let family = match (family, font) {
        (Some(f), _) => f.to_string(),
        (None, Some(_)) => db
            .faces()
            .next()
            .and_then(|f| f.families.first())
            .map_or(String::new(), |f| f.0.clone()),
        (None, None) => "sans-serif".into(),
    };
    let esc = |s: &str| {
        s.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
            .replace('"', "&quot;")
    };
    let spans: String = t
        .split('\n')
        .enumerate()
        .map(|(i, l)| {
            format!(
                r#"<tspan x="0" dy="{}">{}</tspan>"#,
                if i == 0 { 0.0 } else { size * 1.2 },
                esc(l)
            )
        })
        .collect();
    let svg = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="1" height="1"><text y="{size}" font-family="{}" font-size="{size}" fill="rgb({},{},{})" fill-opacity="{}" xml:space="preserve">{spans}</text></svg>"#,
        esc(&family),
        rgba[0],
        rgba[1],
        rgba[2],
        rgba[3] as f32 / 255.0
    );
    let tree = parse(svg.as_bytes(), db)?;
    let Some(bb) = tree.root().abs_bounding_box().filter(|b| b.width() > 0.0) else {
        if t.trim().is_empty() {
            return Ok(Pixels {
                w: 1,
                h: 1,
                channels: 4,
                data: vec![0; 4],
                icc: None,
            });
        }
        return Err("no font found to draw the text: pass a TTF/OTF file as `font`".into());
    };
    let (w, h) = (bb.width().ceil() as u32 + 2, bb.height().ceil() as u32 + 2);
    rasterize(
        &tree,
        w,
        h,
        tiny_skia::Transform::from_translate(1.0 - bb.x(), 1.0 - bb.y()),
    )
}

fn pdf_open(input: &[u8]) -> Result<hayro::hayro_syntax::Pdf> {
    hayro::hayro_syntax::Pdf::new(input.to_vec()).map_err(|e| format!("invalid PDF: {e:?}"))
}

fn pdf_page<'a>(
    pdf: &'a hayro::hayro_syntax::Pdf,
    page: usize,
) -> Result<&'a hayro::hayro_syntax::page::Page<'a>> {
    let pages = pdf.pages();
    pages.get(page).ok_or_else(|| {
        format!(
            "page {page} doesn't exist: the PDF has {} (counting from 0)",
            pages.len()
        )
    })
}

/// Page size in points (1/72 inch), the same as pixels at 72 DPI.
pub fn pdf_size(input: &[u8], page: usize) -> Result<(u32, u32)> {
    let pdf = pdf_open(input)?;
    let (w, h) = pdf_page(&pdf, page)?.render_dimensions();
    Ok((w.ceil() as u32, h.ceil() as u32))
}

/// Renders on white, as PDF viewers do.
pub fn pdf_render(input: &[u8], page: usize, w: u32, h: u32) -> Result<Pixels> {
    use hayro::vello_cpu::{color::palette::css::WHITE, peniko::ImageAlphaType};
    if w > u16::MAX as u32 || h > u16::MAX as u32 {
        return Err("PDF output is limited to 65535 pixels per side".into());
    }
    check_size(w as u64, h as u64)?;
    let pdf = pdf_open(input)?;
    let p = pdf_page(&pdf, page)?;
    let (pw, ph) = p.render_dimensions();
    let settings = hayro::PixmapSettings {
        x_scale: w as f32 / pw,
        y_scale: h as f32 / ph,
        bg_color: WHITE,
    };
    let cache = hayro::RenderCache::new();
    let pm = hayro::render(
        p,
        &cache,
        &Default::default(),
        &Default::default(),
        &settings,
    );
    let (w, h) = (pm.width() as u32, pm.height() as u32);
    let data = pm
        .take_rgba8(ImageAlphaType::Alpha)
        .chunks_exact(4)
        .flat_map(|c| [c[0], c[1], c[2]])
        .collect();
    Ok(Pixels {
        w,
        h,
        channels: 3,
        data,
        icc: None,
    })
}
