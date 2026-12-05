use anyhow::Result;
use image::{DynamicImage, GenericImage};
use rasteroid::term_misc::Wininfo;
use ratex_layout::{LayoutOptions, layout, to_display_list};
use ratex_render::{RenderOptions, render_to_png};
use ratex_svg::{SvgOptions, render_to_svg};
use ratex_types::{Color as MathColor, DisplayList, MathStyle};

use crate::config::Theme;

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

pub fn math_to_svg(src: &str, theme: &Theme) -> Result<String> {
    let list = math_layout(src, theme, MathStyle::Display)?;
    // ratex writes the size in pt, which is 4/3 of a pixel
    let px_to_pt = 0.75;
    let options = SvgOptions {
        font_size: 16.5 * px_to_pt,
        padding: px_to_pt,
        stroke_width: SvgOptions::default().stroke_width * px_to_pt,
        embed_glyphs: true,
        ..Default::default()
    };
    Ok(render_to_svg(&list, &options))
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
    let row = cell_height.ceil() as u32;
    // if height is more then a single row, render as compact, more readable
    let compact = needs_resize && !is_ascii && max_height <= row;

    let style = if compact {
        MathStyle::Text
    } else {
        MathStyle::Display
    };
    let list = math_layout(str::from_utf8(bytes)?, theme, style)?;

    // the size
    let font_size = cell_height * 0.75;
    let padding = if compact { 1.0 } else { cell_height * 0.05 };
    let src_width = list.width as f32 * font_size + padding * 2.0;
    let src_height = (list.height + list.depth) as f32 * font_size + padding * 2.0;

    // a slightly tall one is still readable when shrunk to the row, past that it isn't
    if compact && src_height > cell_height * 1.25 {
        anyhow::bail!("formula is too tall for a single row");
    }

    let fit_height = match compact {
        // round down just incase, so it won't take another row
        true => cell_height.floor() - 1.0,
        false => max_height as f32,
    };
    let scale = (max_width as f32 / src_width)
        .min(fit_height / src_height)
        .min(1.0);

    let render_options = RenderOptions {
        font_size: font_size * scale,
        padding: padding * scale,
        background_color: MathColor::new(0.0, 0.0, 0.0, 0.0),
        ..Default::default()
    };
    let png = render_to_png(&list, &render_options)
        .map_err(|e| anyhow::anyhow!("failed to render math: {e}"))?;
    let img = image::load_from_memory(&png)?;

    // pad the x and y to whole terminal cells, so resize later won't strech the image
    let cell_width = wininfo.spx_width as f32 / wininfo.sc_width.max(1) as f32;
    let whole_cells = |size: u32, cell: f32| ((size as f32 / cell).ceil() * cell) as u32;
    let (canvas_width, canvas_height) = if pad {
        (img.width().max(max_width), img.height().max(max_height))
    } else if is_ascii {
        // not possible in ascii
        return Ok(img);
    } else {
        (
            whole_cells(img.width(), cell_width),
            whole_cells(img.height(), cell_height),
        )
    };

    let mut canvas = DynamicImage::new_rgba8(canvas_width, canvas_height);
    let x_offset = (canvas_width - img.width()) / 2;
    let y_offset = (canvas_height - img.height()) / 2;
    canvas.copy_from(&img, x_offset, y_offset)?;
    Ok(canvas)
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
