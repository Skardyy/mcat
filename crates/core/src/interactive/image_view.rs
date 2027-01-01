use std::{io::Write, sync::Arc};

use anyhow::Result;
use crossterm::{
    event::{KeyCode, KeyEvent, KeyModifiers},
    terminal::{disable_raw_mode, enable_raw_mode},
};
use image::DynamicImage;
use rasteroid::{
    Encoder, RasterEncoder,
    image_extended::{InlineImage, ZoomPanViewport},
    term_misc::SizeDirection,
};

use super::{Action, ViewerContext, ui};

pub const KEYS: &[(&str, &str)] = &[
    ("hjkl / arrows", "move"),
    ("ctrl u / d", "move faster"),
    ("g / G", "top / bottom"),
    ("n / p", "next / previous"),
    ("+ / -", "zoom"),
    ("0", "reset"),
    ("o", "grid"),
    ("c", "copy path"),
    ("q / esc", "quit"),
];

const PAN_STEP: i32 = 50;
const FAST_PAN_STEP: i32 = 200;
const SHRINK_STEP: f32 = 0.1;
const MIN_SHRINK: f32 = 0.2;
const MAX_WIDTH_PERCENT: f32 = 80.0;

pub struct ImageView {
    selected: usize,
    decoded: usize,
    decoded_image: Arc<DynamicImage>,
    viewport: ZoomPanViewport,
    shrink: f32,
}

impl ImageView {
    pub fn new(ctx: &ViewerContext) -> Self {
        let first_image = ctx.images.decode_or_placeholder(0);
        let viewport = ZoomPanViewport::new(
            ctx.wininfo.spx_width as u32,
            ctx.wininfo.spx_height as u32,
            first_image.width(),
            first_image.height(),
        );

        Self {
            selected: 0,
            decoded: 0,
            decoded_image: first_image,
            viewport,
            shrink: 1.0,
        }
    }

    pub fn select(&mut self, index: usize) {
        self.selected = index;
    }

    pub fn handle_key(&mut self, key: KeyEvent, ctx: &ViewerContext) -> Action {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let (_, _, top, bottom) = self.viewport.get_pan_limits();
        let has_next = self.selected + 1 < ctx.images.len();
        let has_previous = self.selected > 0;

        match key.code {
            // ctrl
            KeyCode::Char('u') if ctrl => self.pan_by(0, -FAST_PAN_STEP),
            KeyCode::Char('d') if ctrl => self.pan_by(0, FAST_PAN_STEP),
            KeyCode::Char(_) if ctrl => Action::Nothing,

            // pan
            KeyCode::Char('h') | KeyCode::Left => self.pan_by(-PAN_STEP, 0),
            KeyCode::Char('l') | KeyCode::Right => self.pan_by(PAN_STEP, 0),
            KeyCode::Char('k') | KeyCode::Up => self.pan_by(0, -PAN_STEP),
            KeyCode::Char('j') | KeyCode::Down => self.pan_by(0, PAN_STEP),
            KeyCode::Char('g') => self.pan_vertically_to(top),
            KeyCode::Char('G') => self.pan_vertically_to(bottom),

            // zoom
            KeyCode::Char('+' | '=') => self.zoom_in(),
            KeyCode::Char('-') => self.zoom_out(),
            KeyCode::Char('0') => self.reset_zoom_and_pan(),

            // navigation
            KeyCode::Char('n') if has_next => self.select_and_redraw(self.selected + 1),
            KeyCode::Char('p') if has_previous => self.select_and_redraw(self.selected - 1),
            KeyCode::Char('o') => Action::OpenGrid(self.selected),

            // general
            KeyCode::Char('c') => Action::CopyPath(self.selected),
            KeyCode::Char('?') => Action::OpenHelp,
            KeyCode::Char('q') | KeyCode::Esc => Action::Quit,
            _ => Action::Nothing,
        }
    }

    fn select_and_redraw(&mut self, index: usize) -> Action {
        self.select(index);
        Action::Redraw
    }

    fn pan_by(&mut self, x: i32, y: i32) -> Action {
        Action::redraw_if(self.viewport.adjust_pan(x, y))
    }

    fn pan_vertically_to(&mut self, y: i32) -> Action {
        let changed = self.viewport.pan_y() != y;
        self.viewport.set_pan(self.viewport.pan_x(), y);
        Action::redraw_if(changed)
    }

    fn zoom_in(&mut self) -> Action {
        if self.shrink < 1.0 {
            self.shrink = (self.shrink + SHRINK_STEP).min(1.0);
        } else {
            self.viewport.set_zoom(self.viewport.zoom() + 1);
        }
        Action::Redraw
    }

    fn zoom_out(&mut self) -> Action {
        if self.viewport.zoom() > 1 {
            self.viewport.set_zoom(self.viewport.zoom() - 1);
        } else if self.shrink > MIN_SHRINK {
            self.shrink = (self.shrink - SHRINK_STEP).max(MIN_SHRINK);
        } else {
            return Action::Nothing;
        }
        Action::Redraw
    }

    fn reset_zoom_and_pan(&mut self) -> Action {
        self.viewport.set_zoom(1);
        self.viewport.set_pan(0, 0);
        self.shrink = 1.0;
        Action::Redraw
    }

    fn zoom_label_unless_default(&self) -> Option<String> {
        if self.shrink < 1.0 {
            Some(format!("{:.1}", self.shrink))
        } else {
            (self.viewport.zoom() > 1).then(|| self.viewport.zoom().to_string())
        }
    }

    pub fn draw(&mut self, out: &mut impl Write, ctx: &ViewerContext) -> Result<()> {
        self.decode_selected_image(ctx);
        let mut frame = Vec::new();

        // content
        let is_broken = ctx.images.decode_error(self.selected).is_some();
        if is_broken {
            draw_broken_in_center(&mut frame, ctx)?;
        } else {
            self.draw_image_in_center(&mut frame, ctx)?;
        }

        // status bar
        let zoom_label = self.zoom_label_unless_default().filter(|_| !is_broken);
        ui::draw_status_bar(&mut frame, ctx, self.selected, zoom_label)?;

        // output
        let pause_raw_mode = encoder_separates_lines_with_newlines(ctx);
        if pause_raw_mode {
            disable_raw_mode()?;
        }
        ui::replace_screen(out, frame)?;
        if pause_raw_mode {
            enable_raw_mode()?;
        }

        Ok(())
    }

    fn decode_selected_image(&mut self, ctx: &ViewerContext) {
        if self.decoded == self.selected {
            return;
        }
        self.decoded = self.selected;
        self.decoded_image = ctx.images.decode_or_placeholder(self.selected);
        self.viewport
            .update_image_size(self.decoded_image.width(), self.decoded_image.height());
    }

    fn draw_image_in_center(&self, frame: &mut Vec<u8>, ctx: &ViewerContext) -> Result<()> {
        let wininfo = ctx.wininfo;
        let is_ascii = ctx.encoder == RasterEncoder::Ascii;
        let available_height = height_above_status_bar(ctx);

        // crop and resize
        let width_percent = (MAX_WIDTH_PERCENT * self.shrink).round() as u32;
        let height_cells = (available_height as f32 * self.shrink).round().max(1.0) as u32;
        let image = self
            .viewport
            .apply_to_image(&self.decoded_image)
            .resize_plus(
                wininfo,
                Some(&format!("{width_percent}%")),
                Some(&format!("{height_cells}c")),
                is_ascii,
                false,
            )?;

        // vertical center
        let image_height_cells = if is_ascii {
            image.height() / 2
        } else {
            wininfo
                .dim_to_cells(&format!("{}px", image.height()), SizeDirection::Height)
                .unwrap_or(available_height as u32)
        };
        let lines_above = (available_height as u32).saturating_sub(image_height_cells) / 2;
        frame.write_all("\n".repeat(lines_above as usize).as_bytes())?;

        // image
        let cells_before = wininfo.center_offset(image.width() as u16, is_ascii);
        ctx.encoder
            .encode_image(&image, frame, wininfo, Some(cells_before), None)?;

        Ok(())
    }
}

fn draw_broken_in_center(frame: &mut Vec<u8>, ctx: &ViewerContext) -> Result<()> {
    let available_width = ctx.wininfo.sc_width;
    let available_height = height_above_status_bar(ctx);

    let width = available_width * 3 / 5;
    let height = (available_height * 3 / 5).max(1);
    let x = (available_width - width) / 2;
    let y = (available_height - height) / 2;
    ui::draw_broken(frame, (x, y), (width, height))?;

    Ok(())
}

fn height_above_status_bar(ctx: &ViewerContext) -> u16 {
    ctx.wininfo.sc_height - 3
}

fn encoder_separates_lines_with_newlines(ctx: &ViewerContext) -> bool {
    match ctx.encoder {
        RasterEncoder::Kitty {
            unicode_placeholder_ext,
            ..
        } => ctx.wininfo.is_tmux && unicode_placeholder_ext,
        RasterEncoder::Ascii => true,
        RasterEncoder::Iterm | RasterEncoder::Sixel => false,
    }
}
