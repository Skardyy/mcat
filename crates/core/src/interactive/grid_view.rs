use std::{
    io::Write,
    ops::Range,
    sync::mpsc::{self, RecvTimeoutError},
    thread::{self, Scope},
    time::Duration,
};

use anyhow::Result;
use crossterm::{
    cursor::MoveTo,
    event::{KeyCode, KeyEvent, KeyModifiers},
    queue,
    style::Print,
};
use image::DynamicImage;
use rasteroid::{Encoder, RasterEncoder, term_misc::Wininfo};
use rayon::prelude::*;

use super::{Action, ViewerContext, store::ThumbnailSize, ui};

pub const KEYS: &[(&str, &str)] = &[
    ("hjkl / arrows", "select"),
    ("ctrl u / d", "page up / down"),
    ("g / G", "first / last"),
    ("enter / o / esc", "open"),
    ("c", "copy path"),
    ("q", "quit"),
];

const SPINNER: [char; 10] = ['⠋', '⠙', '⠹', '⠸', '⠼', '⠴', '⠦', '⠧', '⠇', '⠏'];
const SPINNER_TICK: Duration = Duration::from_millis(80);

#[derive(Clone, Copy)]
struct GridLayout {
    columns: usize,
    rows: usize,
    thumbnail_width: u16,
    thumbnail_height: u16,
    horizontal_gap: u16,
    vertical_gap: u16,
    left_margin: u16,
    top_margin: u16,
}

impl GridLayout {
    fn new((columns, rows): (u16, u16), wininfo: &Wininfo) -> Self {
        // columns and rows that fit
        let (screen_width, screen_height) = (wininfo.sc_width, wininfo.sc_height);
        let usable_height = screen_height.saturating_sub(3);
        let columns = columns.min(screen_width / 3).max(1);
        let rows = rows.min(usable_height / 2).max(1);

        // horizontal
        let horizontal_gap = (screen_width / columns / 10).max(1);
        let thumbnail_width = (screen_width.saturating_sub(horizontal_gap) / columns)
            .saturating_sub(horizontal_gap)
            .max(1);
        let used_width = horizontal_gap + columns * (thumbnail_width + horizontal_gap);

        // vertical
        let vertical_gap = (usable_height / rows / 10).max(1);
        let thumbnail_height = (usable_height / rows).saturating_sub(vertical_gap).max(1);
        let used_height = rows * (thumbnail_height + vertical_gap);

        Self {
            columns: columns as usize,
            rows: rows as usize,
            thumbnail_width,
            thumbnail_height,
            horizontal_gap,
            vertical_gap,
            left_margin: screen_width.saturating_sub(used_width) / 2,
            top_margin: usable_height.saturating_sub(used_height) / 2,
        }
    }

    fn thumbnail_size(&self, ctx: &ViewerContext) -> ThumbnailSize {
        // ascii
        let (width, height) = (self.thumbnail_width, self.thumbnail_height);
        if ctx.encoder == RasterEncoder::Ascii {
            return ThumbnailSize {
                width: format!("{width}c"),
                height: format!("{height}c"),
                is_ascii: true,
            };
        }

        // pixels
        let wininfo = ctx.wininfo;
        let cell_width = wininfo.spx_width as f32 / wininfo.sc_width as f32;
        let cell_height = wininfo.spx_height as f32 / wininfo.sc_height as f32;
        ThumbnailSize {
            width: format!("{}px", (cell_width * width as f32) as u32),
            height: format!("{}px", (cell_height * height as f32) as u32),
            is_ascii: false,
        }
    }

    fn items_per_page(&self) -> usize {
        self.columns * self.rows
    }

    fn thumbnail_position(&self, index: usize) -> (u16, u16) {
        let index_in_page = index % self.items_per_page();
        let column = (index_in_page % self.columns) as u16;
        let row = (index_in_page / self.columns) as u16;

        (
            self.left_margin
                + self.horizontal_gap
                + column * (self.thumbnail_width + self.horizontal_gap),
            self.top_margin + 1 + row * (self.thumbnail_height + self.vertical_gap),
        )
    }
}

pub struct GridView {
    layout: GridLayout,
    selected: usize,
    last_drawn_selection: Option<usize>,
}

impl GridView {
    pub fn new(size: (u16, u16), ctx: &ViewerContext) -> Self {
        Self {
            layout: GridLayout::new(size, ctx.wininfo),
            selected: 0,
            last_drawn_selection: None,
        }
    }

    pub fn select(&mut self, index: usize) {
        self.selected = index;
    }

    pub fn forget_drawn_page(&mut self) {
        self.last_drawn_selection = None;
    }

    pub fn handle_key(&mut self, key: KeyEvent, ctx: &ViewerContext) -> Action {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let selected = self.selected;
        let last = ctx.images.len().saturating_sub(1);
        let columns = self.layout.columns;
        let items_per_page = self.layout.items_per_page();
        let has_row_above = selected >= columns;
        let has_row_below = selected / columns < last / columns;

        match key.code {
            // ctrl
            KeyCode::Char('u') if ctrl => self.move_to(selected.saturating_sub(items_per_page)),
            KeyCode::Char('d') if ctrl => self.move_to((selected + items_per_page).min(last)),
            KeyCode::Char(_) if ctrl => Action::Nothing,

            // selection
            KeyCode::Char('h' | 'p') | KeyCode::Left => self.move_to(selected.saturating_sub(1)),
            KeyCode::Char('l' | 'n') | KeyCode::Right => self.move_to((selected + 1).min(last)),
            KeyCode::Char('k') | KeyCode::Up if has_row_above => self.move_to(selected - columns),
            KeyCode::Char('j') | KeyCode::Down if has_row_below => {
                self.move_to((selected + columns).min(last))
            }
            KeyCode::Char('g') => self.move_to(0),
            KeyCode::Char('G') => self.move_to(last),

            // general
            KeyCode::Char('o') | KeyCode::Enter | KeyCode::Esc => Action::OpenImage(selected),
            KeyCode::Char('c') => Action::CopyPath(selected),
            KeyCode::Char('?') => Action::OpenHelp,
            KeyCode::Char('q') => Action::Quit,
            _ => Action::Nothing,
        }
    }

    fn move_to(&mut self, index: usize) -> Action {
        let changed = self.selected != index;
        self.select(index);
        Action::redraw_if(changed)
    }

    fn page_containing(&self, index: usize, ctx: &ViewerContext) -> Range<usize> {
        let items_per_page = self.layout.items_per_page();
        let start = index / items_per_page * items_per_page;
        let end = (start + items_per_page).min(ctx.images.len());
        start..end
    }

    pub fn draw(&mut self, out: &mut impl Write, ctx: &ViewerContext) -> Result<()> {
        let page = self.page_containing(self.selected, ctx);
        match self.last_drawn_selection {
            Some(previous) if page.contains(&previous) => {
                self.move_drawn_selection(out, previous, ctx)?
            }
            _ => self.draw_page_while_it_loads(out, page, ctx)?,
        }
        self.last_drawn_selection = Some(self.selected);

        Ok(())
    }

    pub fn prefetch_next_page<'a>(&self, scope: &'a Scope<'a, '_>, ctx: &ViewerContext<'a>) {
        let next_page_start = self.page_containing(self.selected, ctx).end;
        if next_page_start == ctx.images.len() {
            return;
        }
        ctx.images.prefetch_thumbnails(
            scope,
            self.page_containing(next_page_start, ctx),
            self.layout.thumbnail_size(ctx),
            ctx.wininfo,
        );
    }

    fn move_drawn_selection(
        &self,
        out: &mut impl Write,
        previous: usize,
        ctx: &ViewerContext,
    ) -> Result<()> {
        let mut buf = Vec::new();
        self.erase_border(&mut buf, previous)?;
        self.draw_selection(&mut buf, ctx)?;
        out.write_all(&buf)?;
        out.flush()?;

        Ok(())
    }

    fn draw_page_while_it_loads(
        &self,
        out: &mut impl Write,
        page: Range<usize>,
        ctx: &ViewerContext,
    ) -> Result<()> {
        let (images, wininfo) = (ctx.images, ctx.wininfo);
        let thumbnail_size = self.layout.thumbnail_size(ctx);
        let total = page.len();

        thread::scope(|scope| {
            // load in the background
            let (sender, receiver) = mpsc::channel();
            scope.spawn(move || {
                page.into_par_iter().for_each_with(sender, |sender, index| {
                    let thumbnail = images.load_thumbnail(index, &thumbnail_size, wininfo);
                    let _ = sender.send((index, thumbnail));
                });
            });

            let mut buf = Vec::new();
            let mut loaded = 0;
            let mut spinner_frames = SPINNER.iter().cycle();
            let mut old_page_cleared = false;
            let mut finished = false;
            while !finished {
                match receiver.recv_timeout(SPINNER_TICK) {
                    // thumbnail
                    Ok((index, thumbnail)) => {
                        self.draw_thumbnail(&mut buf, index, thumbnail, ctx)?;
                        loaded += 1;
                        if !old_page_cleared {
                            continue;
                        }
                    }
                    // spinner
                    Err(RecvTimeoutError::Timeout) => {
                        self.draw_selection(&mut buf, ctx)?;
                        let spinner = spinner_frames.next().unwrap_or(&SPINNER[0]);
                        ui::draw_bottom_left(
                            &mut buf,
                            wininfo,
                            &format!("\x1b[90m{spinner} {loaded}/{total}\x1b[0m"),
                        )?;
                    }
                    // selection
                    Err(RecvTimeoutError::Disconnected) => {
                        self.draw_selection(&mut buf, ctx)?;
                        finished = true;
                    }
                }

                // output
                let drawn = std::mem::take(&mut buf);
                if old_page_cleared {
                    out.write_all(&drawn)?;
                    out.flush()?;
                } else {
                    ui::replace_screen(out, drawn)?;
                    old_page_cleared = true;
                }
            }

            Ok(())
        })
    }

    fn draw_thumbnail(
        &self,
        buf: &mut Vec<u8>,
        index: usize,
        thumbnail: &DynamicImage,
        ctx: &ViewerContext,
    ) -> Result<()> {
        let (x, y) = self.layout.thumbnail_position(index);

        // broken
        if ctx.images.decode_error(index).is_some() {
            let size = (self.layout.thumbnail_width, self.layout.thumbnail_height);
            return Ok(ui::draw_broken(buf, (x, y), size)?);
        }

        // image
        let scroll_safe_position = MoveTo(0, 0);
        queue!(buf, scroll_safe_position)?;
        ctx.encoder
            .encode_image(thumbnail, buf, ctx.wininfo, None, Some((x + 1, y + 1)))?;

        Ok(())
    }

    fn draw_selection(&self, buf: &mut Vec<u8>, ctx: &ViewerContext) -> Result<()> {
        self.draw_border(buf, self.selected)?;
        ui::draw_status_bar(buf, ctx, self.selected, None)?;

        Ok(())
    }

    fn draw_border(&self, buf: &mut Vec<u8>, index: usize) -> Result<()> {
        let line = "─".repeat(self.layout.thumbnail_width as usize);
        self.draw_around_thumbnail(buf, index, &format!("╭{line}╮"), "│", &format!("╰{line}╯"))
    }

    fn erase_border(&self, buf: &mut Vec<u8>, index: usize) -> Result<()> {
        let blank_line = " ".repeat(self.layout.thumbnail_width as usize + 2);
        self.draw_around_thumbnail(buf, index, &blank_line, " ", &blank_line)
    }

    fn draw_around_thumbnail(
        &self,
        buf: &mut Vec<u8>,
        index: usize,
        top: &str,
        side: &str,
        bottom: &str,
    ) -> Result<()> {
        let (x, y) = self.layout.thumbnail_position(index);
        let (left, right) = (x - 1, x + self.layout.thumbnail_width);
        let (above, below) = (y - 1, y + self.layout.thumbnail_height);

        queue!(buf, Print("\x1b[1;36m"), MoveTo(left, above), Print(top))?;
        for row in y..below {
            queue!(buf, MoveTo(left, row), Print(side))?;
            queue!(buf, MoveTo(right, row), Print(side))?;
        }
        queue!(buf, MoveTo(left, below), Print(bottom), Print("\x1b[0m"))?;

        Ok(())
    }
}
