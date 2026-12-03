//! Vector inputs (SVG, PDF), rendered straight at the size the output needs so they stay sharp.

use super::{check_size, Pixels, Result};
use resvg::{tiny_skia, usvg};

fn svg_tree(input: &[u8]) -> Result<usvg::Tree> {
    use std::sync::{Arc, OnceLock};
    // Scanning system fonts takes a while, so do it once. (None in WASM: text there needs a font
    // that is embedded in the SVG or drawn as paths.)
    static FONTS: OnceLock<Arc<usvg::fontdb::Database>> = OnceLock::new();
    let fontdb = FONTS
        .get_or_init(|| {
            let mut db = usvg::fontdb::Database::new();
            db.load_system_fonts();
            Arc::new(db)
        })
        .clone();
    let mut opt = usvg::Options {
        fontdb,
        ..Default::default()
    };
    // Only images embedded as data: URLs. Never read a file an SVG names: inputs may be untrusted.
    opt.image_href_resolver.resolve_string = Box::new(|_, _| None);
    usvg::Tree::from_data(input, &opt).map_err(|e| format!("invalid SVG: {e}"))
}

pub fn svg_size(input: &[u8]) -> Result<(u32, u32)> {
    let s = svg_tree(input)?.size();
    Ok((s.width().ceil() as u32, s.height().ceil() as u32))
}

pub fn svg_render(input: &[u8], w: u32, h: u32) -> Result<Pixels> {
    let tree = svg_tree(input)?;
    check_size(w as u64, h as u64)?;
    let mut pm = tiny_skia::Pixmap::new(w, h).ok_or("SVG output size is invalid")?;
    let s = tree.size();
    let t = tiny_skia::Transform::from_scale(w as f32 / s.width(), h as f32 / s.height());
    resvg::render(&tree, t, &mut pm.as_mut());
    Ok(Pixels {
        w,
        h,
        channels: 4,
        data: pm.take_demultiplied(),
        icc: None,
    })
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
