mod grid;
mod store;
mod viewer;

use std::{io::Write, sync::Arc, thread::Scope};

use anyhow::{Context, Result};
use crossterm::terminal::{disable_raw_mode, enable_raw_mode};
use image::DynamicImage;
use rasteroid::{
    Encoder, RasterEncoder,
    image_extended::{InlineImage, ZoomPanViewport},
    term_misc::{self, Wininfo},
};

use crate::{config::McatConfig, mcat_file::McatFile, report_failure};

use grid::{Grid, GridLayout};
use store::ImageStore;
use viewer::{
    GRID_KEYS, IMAGE_KEYS, StatusBar, ViewerState, clear_screen, copy_to_clipboard, draw_frame,
    run_interactive_viewer, show_broken, show_help_popup, show_status_bar,
};

/// returns true if any of the images couldn't be decoded
pub fn run(files: &[McatFile], opts: &McatConfig, out: &mut impl Write) -> Result<bool> {
    let first = files
        .first()
        .context("this is likely a bug, interactive::run received 0 files")?;
    let wininfo = opts
        .wininfo
        .as_ref()
        .context("this is likely a bug, wininfo isn't set at interactive::run")?;
    let encoder = opts
        .encoder
        .context("this is likely a bug encoder wasn't set at interactive::run")?;
    let images = match ImageStore::new(files, opts) {
        Ok(images) => images,
        Err(e) => {
            report_failure(opts, first.name(), e);
            return Ok(true);
        }
    };

    let img = images.view(0);
    let container_width = wininfo.spx_width as u32;
    let container_height = wininfo.spx_height as u32;
    let image_width = img.width();
    let image_height = img.height();
    let layout = GridLayout::new(opts.grid, wininfo);

    std::thread::scope(|scope| {
        let mut screen = Screen {
            images: &images,
            wininfo,
            encoder,
            no_center: opts.no_center,
            grid: Grid::new(layout),
            img,
            shown: 0,
        };
        let result = run_interactive_viewer(
            container_width,
            container_height,
            image_width,
            image_height,
            images.len(),
            layout,
            |index| copy_to_clipboard(wininfo, &images.location(index)),
            |vp, state| {
                let ViewerState {
                    current_image,
                    scale,
                    help_open,
                    grid_cursor,
                } = state;
                let drawn = if help_open {
                    screen.draw_help(out, grid_cursor.is_some())
                } else if let Some(cursor) = grid_cursor {
                    screen.draw_grid(out, scope, cursor)
                } else {
                    screen.draw_single(out, vp, current_image, scale)
                };
                drawn.ok()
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

// what's needed to draw, and what was drawn last
struct Screen<'a> {
    images: &'a ImageStore<'a>,
    wininfo: &'a Wininfo,
    encoder: RasterEncoder,
    no_center: bool,
    grid: Grid,
    // the full image being viewed, and its index
    img: Arc<DynamicImage>,
    shown: usize,
}

impl<'a> Screen<'a> {
    fn draw_help(&mut self, out: &mut impl Write, in_grid: bool) -> Result<()> {
        self.grid.invalidate();
        let keys = if in_grid { GRID_KEYS } else { IMAGE_KEYS };
        let mut buf = Vec::new();
        show_help_popup(
            &mut buf,
            self.wininfo.sc_width,
            self.wininfo.sc_height,
            keys,
        )?;
        draw_frame(out, buf)?;

        Ok(())
    }

    fn draw_grid(
        &mut self,
        out: &mut impl Write,
        scope: &'a Scope<'a, '_>,
        cursor: usize,
    ) -> Result<()> {
        self.grid
            .draw(out, self.images, cursor, &self.encoder, self.wininfo)?;
        self.grid
            .prefetch(scope, self.images, cursor, self.encoder, self.wininfo);

        Ok(())
    }

    fn draw_single(
        &mut self,
        out: &mut impl Write,
        vp: &mut ZoomPanViewport,
        index: usize,
        scale: f32,
    ) -> Result<()> {
        self.grid.invalidate();
        if index != self.shown {
            self.shown = index;
            self.img = self.images.view(index);
            vp.update_image_size(self.img.width(), self.img.height());
        }

        let wininfo = self.wininfo;
        // leaves room for the status bar
        let height = wininfo.sc_height - 3;
        let name = self.images.name(index);

        if let Some(error) = self.images.error(index) {
            let size = (wininfo.sc_width * 3 / 5, (height * 3 / 5).max(1));
            let position = ((wininfo.sc_width - size.0) / 2, (height - size.1) / 2);
            let mut buf = Vec::new();
            show_broken(&mut buf, position, size)?;
            let bar = StatusBar {
                name: &name,
                error: Some(&error),
                index,
                total: self.images.len(),
                zoom: None,
            };
            show_status_bar(&mut buf, wininfo, bar)?;
            draw_frame(out, buf)?;
            return Ok(());
        }

        let resize_for_ascii = self.encoder == RasterEncoder::Ascii;
        let should_disable_raw_mode = match self.encoder {
            RasterEncoder::Kitty {
                unicode_placeholder_ext,
                ..
            } => wininfo.is_tmux && unicode_placeholder_ext,
            RasterEncoder::Ascii => true,
            RasterEncoder::Iterm | RasterEncoder::Sixel => false,
        };

        let scale = scale.clamp(0.1, 1.0);
        let pct = (80.0 * scale).round().max(1.0) as u32;
        let h = ((height as f32) * scale).round().max(1.0) as u32;
        let img = vp.apply_to_image(&self.img).resize_plus(
            wininfo,
            Some(&format!("{pct}%")),
            Some(&format!("{h}c")),
            resize_for_ascii,
            false,
        )?;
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
            disable_raw_mode()?;
        }

        let mut buf = Vec::new();
        buf.write_all("\n".repeat(v_pad as usize).as_bytes())?;
        self.encoder.encode_image(
            &img,
            &mut buf,
            wininfo,
            if self.no_center { None } else { Some(center) },
            None,
        )?;

        // the zoom only shows once it was changed
        let zoom = if scale < 1.0 {
            Some(format!("{scale:.1}"))
        } else {
            (vp.zoom() > 1).then(|| vp.zoom().to_string())
        };
        let bar = StatusBar {
            name: &name,
            error: None,
            index,
            total: self.images.len(),
            zoom,
        };
        show_status_bar(&mut buf, wininfo, bar)?;
        draw_frame(out, buf)?;
        if should_disable_raw_mode {
            enable_raw_mode()?;
        }

        Ok(())
    }
}
