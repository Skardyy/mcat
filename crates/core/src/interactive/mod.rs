mod grid;
mod store;
mod viewer;

use std::io::Write;

use anyhow::{Context, Result};
use crossterm::terminal::{disable_raw_mode, enable_raw_mode};
use rasteroid::{Encoder, RasterEncoder, image_extended::InlineImage, term_misc};

use crate::{config::McatConfig, report_failure};

use grid::{Grid, GridLayout};
pub use store::ImageStore;
use viewer::{
    GRID_KEYS, IMAGE_KEYS, ViewerState, clear_screen, draw_frame, run_interactive_viewer,
    show_broken, show_help_popup, show_status_bar,
};

/// returns true if any of the images couldn't be decoded
pub fn run(images: ImageStore, opts: &McatConfig, out: &mut impl Write) -> Result<bool> {
    if images.len() == 0 {
        anyhow::bail!("Most likely a bug - interactive::run received 0 paths");
    }
    let wininfo = opts
        .wininfo
        .as_ref()
        .context("this is likely a bug, wininfo isn't set at interactive::run")?;
    let encoder = opts
        .encoder
        .as_ref()
        .context("this is likely a bug encoder wasn't set at interactive::run")?;

    let mut img = images.view(0);
    let container_width = wininfo.spx_width as u32;
    let container_height = wininfo.spx_height as u32;
    let image_width = img.width();
    let image_height = img.height();

    let resize_for_ascii = encoder == &RasterEncoder::Ascii;

    let height = wininfo.sc_height - 3;
    let should_disable_raw_mode = match encoder {
        RasterEncoder::Kitty {
            unicode_placeholder_ext,
            ..
        } => wininfo.is_tmux && *unicode_placeholder_ext,
        RasterEncoder::Ascii => true,
        RasterEncoder::Iterm | RasterEncoder::Sixel => false,
    };

    let mut current_index = 0;
    let max_images = images.len();
    let layout = GridLayout::new(opts.grid, wininfo);
    let mut grid = Grid::new(layout);

    std::thread::scope(|scope| {
        let result = run_interactive_viewer(
            container_width,
            container_height,
            image_width,
            image_height,
            max_images,
            layout,
            |vp, state| {
                let ViewerState {
                    current_image,
                    scale,
                    help_open,
                    grid_cursor,
                } = state;
                if help_open {
                    grid.invalidate();
                    let keys = if grid_cursor.is_some() {
                        GRID_KEYS
                    } else {
                        IMAGE_KEYS
                    };
                    let mut buf = Vec::new();
                    show_help_popup(&mut buf, wininfo.sc_width, wininfo.sc_height, keys).ok()?;
                    draw_frame(out, buf).ok()?;
                    return Some(());
                }
                if let Some(cursor) = grid_cursor {
                    grid.draw(out, &images, cursor, encoder, wininfo).ok()?;
                    grid.prefetch(scope, &images, cursor, *encoder, wininfo);
                    return Some(());
                }
                grid.invalidate();
                if current_image != current_index {
                    current_index = current_image;
                    img = images.view(current_image);
                    let width = img.width();
                    let height = img.height();
                    vp.update_image_size(width, height);
                }

                if images.error(current_image).is_some() {
                    let size = (wininfo.sc_width * 3 / 5, (height * 3 / 5).max(1));
                    let position = ((wininfo.sc_width - size.0) / 2, (height - size.1) / 2);
                    let mut buf = Vec::new();
                    show_broken(&mut buf, position, size).ok()?;
                    show_status_bar(
                        &mut buf,
                        wininfo.sc_width,
                        wininfo.sc_height,
                        &images.name(current_image),
                        images.error(current_image).as_deref(),
                        current_image,
                        max_images,
                        None,
                    )
                    .ok()?;
                    draw_frame(out, buf).ok()?;
                    return Some(());
                }

                let new_img = vp.apply_to_image(&img);
                let scale = scale.clamp(0.1, 1.0);
                let pct = (80.0 * scale).round().max(1.0) as u32;
                let h = ((height as f32) * scale).round().max(1.0) as u32;
                let img = new_img
                    .resize_plus(
                        wininfo,
                        Some(&format!("{pct}%")),
                        Some(&format!("{h}c")),
                        resize_for_ascii,
                        false,
                    )
                    .ok()?;
                let center = wininfo.center_offset(img.width() as u16, resize_for_ascii);
                let img_height_cells = if resize_for_ascii {
                    img.height() / 2
                } else {
                    wininfo
                        .dim_to_cells(
                            &format!("{}px", img.height()),
                            term_misc::SizeDirection::Height,
                        )
                        .unwrap_or(height as u32)
                };
                let v_pad = (height as u32).saturating_sub(img_height_cells) / 2;
                if should_disable_raw_mode {
                    disable_raw_mode().ok()?;
                }

                let mut buf = Vec::new();
                buf.write_all("\n".repeat(v_pad as usize).as_bytes()).ok()?;
                encoder
                    .encode_image(
                        &img,
                        &mut buf,
                        wininfo,
                        if opts.no_center { None } else { Some(center) },
                        None,
                    )
                    .ok()?;

                // the zoom only shows once it was changed
                let zoom = if scale < 1.0 {
                    Some(format!("{scale:.1}"))
                } else {
                    (vp.zoom() > 1).then(|| vp.zoom().to_string())
                };
                show_status_bar(
                    &mut buf,
                    wininfo.sc_width,
                    wininfo.sc_height,
                    &images.name(current_image),
                    None,
                    current_image,
                    max_images,
                    zoom,
                )
                .ok()?;
                draw_frame(out, buf).ok()?;
                if should_disable_raw_mode {
                    enable_raw_mode().ok()?;
                }

                Some(())
            },
        );
        images.stop_prefetch();
        result
    })?;
    clear_screen(out, None)?;
    // so the errors below don't get cleared away
    out.flush()?;

    let errors = images.errors();
    let failed = !errors.is_empty();
    for (name, error) in errors {
        report_failure(opts, name, error);
    }

    Ok(failed)
}
