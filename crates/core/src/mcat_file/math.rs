use anyhow::Result;
use image::DynamicImage;
use rasteroid::term_misc::Wininfo;
use ratex_layout::{LayoutOptions, layout, to_display_list};
use ratex_render::{RenderOptions, render_to_png};
use ratex_svg::{SvgOptions, render_to_svg};
use ratex_types::{Color as MathColor, DisplayList, MathStyle};

use super::{LineImage, line_height};
use crate::{
    config::Theme,
    mcat_file::{center_on, pad_to_cells},
};

const MATH_DELIMITERS: [(&str, &str); 3] = [("$$", "$$"), (r"\[", r"\]"), ("$", "$")];

fn math_layout(src: &str, theme: &Theme, style: MathStyle) -> Result<DisplayList> {
    let src = src.trim();
    // ratex doesn't want the delimiters
    let math = MATH_DELIMITERS
        .iter()
        .find_map(|(open, close)| src.strip_prefix(open)?.strip_suffix(close))
        .unwrap_or(src);

    let (r, g, b) = theme.to_custom().foreground.rgb();
    let channel = |c: u8| c as f32 / 255.0;
    let layout_options = LayoutOptions {
        style,
        color: MathColor::new(channel(r), channel(g), channel(b), 1.0),
        ..Default::default()
    };
    let ast =
        ratex_parser::parse(math).map_err(|e| anyhow::anyhow!("failed to parse math: {e}"))?;
    Ok(to_display_list(&layout(&ast, &layout_options)))
}

/// returns:
/// - the svg
/// - how far the formula hangs below the text's baseline, in px
pub fn math_to_styled_svg(src: &str, theme: &Theme, style: MathStyle) -> Result<(String, f32)> {
    let list = math_layout(src, theme, style)?;
    let (font_size, padding) = (16.5, 1.0);
    // ratex writes the size in pt, which is 4/3 of a pixel
    let px_to_pt = 0.75;
    let options = SvgOptions {
        font_size: font_size * px_to_pt,
        padding: padding * px_to_pt,
        stroke_width: SvgOptions::default().stroke_width * px_to_pt,
        embed_glyphs: true,
        ..Default::default()
    };
    let depth = list.depth * font_size + padding;
    Ok((render_to_svg(&list, &options), depth as f32))
}

pub fn math_to_svg(src: &str, theme: &Theme) -> Result<String> {
    let (svg, _) = math_to_styled_svg(src, theme, MathStyle::Display)?;
    Ok(svg)
}

/// draws a formula, shrinking only if it exceeds the max dimensions.
/// also returns the size it has without shrinking
fn draw_math(
    bytes: &[u8],
    theme: &Theme,
    wininfo: &Wininfo,
    style: MathStyle,
    max_width: u32,
    max_height: u32,
) -> Result<(DynamicImage, (u32, u32))> {
    let list = math_layout(str::from_utf8(bytes)?, theme, style)?;

    // the size
    let cell_height = wininfo.spx_height as f32 / wininfo.sc_height.max(1) as f32;
    let font_size = cell_height * 0.75;
    let padding = match style {
        MathStyle::Text => 1.0,
        _ => cell_height * 0.05,
    };
    let src_width = list.width as f32 * font_size + padding * 2.0;
    let src_height = (list.height + list.depth) as f32 * font_size + padding * 2.0;
    let scale = (max_width as f32 / src_width)
        .min(max_height as f32 / src_height)
        .min(1.0);

    let render_options = RenderOptions {
        font_size: font_size * scale,
        padding: padding * scale,
        background_color: MathColor::new(0.0, 0.0, 0.0, 0.0),
        ..Default::default()
    };
    let png = render_to_png(&list, &render_options)
        .map_err(|e| anyhow::anyhow!("failed to render math: {e}"))?;
    let natural = (src_width.ceil() as u32, src_height.ceil() as u32);
    Ok((image::load_from_memory(&png)?, natural))
}

pub fn math_to_line_image(
    bytes: &[u8],
    theme: &Theme,
    wininfo: &Wininfo,
    max_width: u32,
) -> Result<LineImage> {
    let (img, natural) = draw_math(
        bytes,
        theme,
        wininfo,
        MathStyle::Text,
        max_width,
        line_height(wininfo),
    )?;
    Ok(LineImage {
        image: pad_to_cells(&img, wininfo)?,
        natural,
    })
}

#[allow(clippy::too_many_arguments)]
pub fn math_to_image(
    bytes: &[u8],
    theme: &Theme,
    wininfo: &Wininfo,
    width: Option<&str>,
    height: Option<&str>,
    is_ascii: bool,
    pad: bool,
    needs_resize: bool,
) -> Result<DynamicImage> {
    let (max_width, max_height) = wininfo.resolve_dims(
        (wininfo.spx_width as u32, wininfo.spx_height as u32),
        width.filter(|_| needs_resize),
        height.filter(|_| needs_resize),
        is_ascii,
    )?;
    let cell_height = wininfo.spx_height as f32 / wininfo.sc_height.max(1) as f32;

    // if height is only a single row, render as compact, more readable
    let compact = needs_resize && !is_ascii && max_height <= cell_height.ceil() as u32;
    let (style, fit_height) = match compact {
        true => (MathStyle::Text, line_height(wininfo)),
        false => (MathStyle::Display, max_height),
    };

    let (img, _) = draw_math(bytes, theme, wininfo, style, max_width, fit_height)?;

    if pad {
        center_on(
            &img,
            img.width().max(max_width),
            img.height().max(max_height),
        )
    } else if is_ascii {
        // not possible in ascii
        Ok(img)
    } else {
        pad_to_cells(&img, wininfo)
    }
}

pub fn is_latex_math(b: &[u8]) -> bool {
    const ENVS: &[&str] = &[
        "equation", "align", "aligned", "gather", "gathered", "matrix", "pmatrix", "bmatrix",
        "vmatrix", "cases", "array", "split",
    ];
    let Ok(src) = str::from_utf8(b).map(str::trim) else {
        return false;
    };

    // one pair of delimiters around everything
    for (open, close) in MATH_DELIMITERS {
        if let Some(inner) = src.strip_prefix(open).and_then(|v| v.strip_suffix(close)) {
            return !inner.contains(close);
        }
    }

    // or one math environment around everything
    let Some((env, _)) = src.strip_prefix(r"\begin{").and_then(|v| v.split_once('}')) else {
        return false;
    };
    let end = format!(r"\end{{{env}}}");
    ENVS.contains(&env.trim_end_matches('*'))
        && src.find(&end).is_some_and(|i| i + end.len() == src.len())
}
