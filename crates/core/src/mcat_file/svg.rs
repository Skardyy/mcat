use anyhow::{Context, Result};
use image::{DynamicImage, GenericImage};
use rasteroid::term_misc::Wininfo;
use resvg::{
    tiny_skia,
    usvg::{self, Options, Tree},
};
use std::sync::{Arc, LazyLock};

use super::pad_to_cells;
use super::{LineImage, line_height};
use crate::config::Theme;

pub fn mermaid_to_svg(source: &str, theme: &Theme) -> Result<String> {
    let mut opts = mermaid_rs_renderer::RenderOptions::modern();
    opts.theme = theme.to_custom().to_mermaid_theme();
    mermaid_rs_renderer::render_with_options(source, opts)
}

static FONTDB: LazyLock<Arc<fontdb::Database>> = LazyLock::new(|| {
    let mut db = fontdb::Database::new();
    db.load_system_fonts();
    Arc::new(db)
});

fn parse_svg(bytes: &[u8]) -> Result<Tree> {
    let has_text = bytes.windows(5).any(|w| w == b"<text");
    let opt = Options {
        fontdb: if has_text {
            FONTDB.clone()
        } else {
            Default::default()
        },
        text_rendering: usvg::TextRendering::OptimizeLegibility,
        ..Default::default()
    };

    Ok(Tree::from_data(bytes, &opt)?)
}

fn render_svg(tree: &Tree, target_width: u32, target_height: u32) -> Result<DynamicImage> {
    let size = tree.size();
    let scale_x = target_width as f32 / size.width();
    let scale_y = target_height as f32 / size.height();
    let scale = scale_x.min(scale_y);

    let mut pixmap = tiny_skia::Pixmap::new(target_width, target_height)
        .context("Failed to create pixmap for svg")?;
    let transform = tiny_skia::Transform::from_scale(scale, scale);
    resvg::render(tree, transform, &mut pixmap.as_mut());

    // tiny skia premultiplies the colors by alpha, the image crate expects them straight
    let rgba = pixmap
        .pixels()
        .iter()
        .flat_map(|p| {
            let c = p.demultiply();
            [c.red(), c.green(), c.blue(), c.alpha()]
        })
        .collect();
    let img = image::RgbaImage::from_raw(target_width, target_height, rgba)
        .context("Failed to create image buffer from svg pixmap")?;
    Ok(DynamicImage::ImageRgba8(img))
}

pub fn svg_to_image(
    bytes: &[u8],
    wininfo: &Wininfo,
    width: Option<&str>,
    height: Option<&str>,
    is_ascii: bool,
    pad: bool,
    needs_resize: bool,
) -> Result<DynamicImage> {
    let tree = parse_svg(bytes)?;
    let pixmap_size = tree.size();
    let src_width = pixmap_size.width();
    let src_height = pixmap_size.height();

    let original = (
        (src_width as u32).min(wininfo.spx_width as u32),
        (src_height as u32).min(wininfo.spx_height as u32),
    );
    let (width, height) = wininfo.resolve_dims(
        original,
        width.filter(|_| needs_resize),
        height.filter(|_| needs_resize),
        is_ascii,
    )?;
    let (target_width, target_height) =
        rasteroid::image_extended::calc_fit(src_width as u32, src_height as u32, width, height);
    let dyn_img = render_svg(&tree, target_width, target_height)?;

    if pad && (target_width != width || target_height != height) {
        let mut new_img = DynamicImage::new_rgba8(width, height);
        let x_offset = if width == target_width {
            0
        } else {
            (width - target_width) / 2
        };
        let y_offset = if height == target_height {
            0
        } else {
            (height - target_height) / 2
        };
        new_img.copy_from(&dyn_img, x_offset, y_offset)?;
        return Ok(new_img);
    }

    Ok(dyn_img)
}

pub fn svg_to_line_image(bytes: &[u8], wininfo: &Wininfo, max_width: u32) -> Result<LineImage> {
    let tree = parse_svg(bytes)?;
    let size = tree.size();
    let scale = (max_width as f32 / size.width())
        .min(line_height(wininfo) as f32 / size.height())
        .min(1.0);
    let img = render_svg(
        &tree,
        ((size.width() * scale) as u32).max(1),
        ((size.height() * scale) as u32).max(1),
    )?;
    Ok(LineImage {
        image: pad_to_cells(&img, wininfo)?,
        natural: (size.width().ceil() as u32, size.height().ceil() as u32),
    })
}

pub fn is_svg(b: &[u8]) -> bool {
    let head = &b[..b.len().min(2048)];
    let s = String::from_utf8_lossy(head);
    let mut rest = s.as_ref();

    loop {
        rest = rest.trim_start();
        let Some(after_lt) = rest.strip_prefix('<') else {
            return false;
        };
        let Some(gt) = after_lt.find('>') else {
            return false;
        };
        let tag = &after_lt[..gt];

        if tag.starts_with('?') || tag.starts_with('!') {
            rest = &after_lt[gt + 1..];
            continue;
        }

        return tag.starts_with("svg")
            && matches!(
                tag.as_bytes().get(3),
                None | Some(b' ' | b'\t' | b'\n' | b'\r' | b'/')
            );
    }
}

#[rustfmt::skip]
pub fn is_mermaid(b: &[u8]) -> bool {
    const KEYWORDS: &[&str] = &[
        "graph", "flowchart", "sequenceDiagram", "classDiagram",
        "stateDiagram-v2", "stateDiagram", "erDiagram", "journey",
        "gantt", "pie", "gitGraph", "mindmap", "timeline",
        "quadrantChart", "requirementDiagram", "C4Context",
        "sankey-beta", "xychart-beta", "block-beta",
    ];

    let head = &b[..b.len().min(2048)];
    let s = String::from_utf8_lossy(head);
    let mut lines = s.lines().peekable();

    // skip YAML frontmatter
    if lines.peek().map(|l| l.trim()) == Some("---") {
        lines.next();
        for line in lines.by_ref() {
            if line.trim() == "---" {
                break;
            }
        }
    }

    for line in lines {
        let line = line.trim();
        if line.is_empty() || line.starts_with("%%") {
            continue;
        }

        // first token
        let first = line.split_whitespace().next().unwrap_or("");
        let first = first.split('(').next().unwrap_or(first);
        return KEYWORDS.contains(&first);
    }
    false
}
