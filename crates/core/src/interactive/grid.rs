use std::{
    io::Write,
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
use rasteroid::{Encoder, RasterEncoder, term_misc::Wininfo};
use rayon::prelude::*;

use super::{
    store::{ImageStore, ThumbnailSize},
    viewer::{StatusBar, draw_frame, show_broken, show_status_bar},
};

#[derive(Clone, Copy)]
pub struct GridLayout {
    pub cols: usize,
    pub rows: usize,
    width: u16,
    height: u16,
    x_padding: u16,
    y_gap: u16,
    left: u16,
    top: u16,
}

impl GridLayout {
    pub fn new((cols, rows): (u16, u16), wininfo: &Wininfo) -> Self {
        // 2 lines for the status bar, and 1 for the top border
        let usable = wininfo.sc_height.saturating_sub(3);
        // a slot needs room for at least the thumbnail and its border
        let cols = cols.min(wininfo.sc_width / 3).max(1);
        let rows = rows.min(usable / 2).max(1);

        let x_padding = (wininfo.sc_width / cols / 10).max(1);
        let width = (wininfo.sc_width.saturating_sub(x_padding) / cols)
            .saturating_sub(x_padding)
            .max(1);
        let y_gap = (usable / rows / 10).max(1);
        let height = (usable / rows).saturating_sub(y_gap).max(1);

        // center whatever didn't divide evenly
        let left = wininfo
            .sc_width
            .saturating_sub(x_padding + cols * (width + x_padding))
            / 2;
        let top = usable.saturating_sub(rows * (height + y_gap)) / 2;

        Self {
            cols: cols as usize,
            rows: rows as usize,
            width,
            height,
            x_padding,
            y_gap,
            left,
            top,
        }
    }

    // rounded down, so a thumbnail never spills into its border
    fn thumbnail_size(&self, encoder: &RasterEncoder, wininfo: &Wininfo) -> ThumbnailSize {
        if encoder == &RasterEncoder::Ascii {
            return ThumbnailSize {
                width: format!("{}c", self.width),
                height: format!("{}c", self.height),
                is_ascii: true,
            };
        }
        let cell_width = wininfo.spx_width as f32 / wininfo.sc_width as f32;
        let cell_height = wininfo.spx_height as f32 / wininfo.sc_height as f32;

        ThumbnailSize {
            width: format!("{}px", (cell_width * self.width as f32) as u32),
            height: format!("{}px", (cell_height * self.height as f32) as u32),
            is_ascii: false,
        }
    }

    pub fn per_page(&self) -> usize {
        self.cols * self.rows
    }

    /// the top left cell of the thumbnail at this spot of the page
    fn position(&self, spot: usize) -> (u16, u16) {
        let col = (spot % self.cols) as u16;
        let row = (spot / self.cols) as u16;

        (
            self.left + self.x_padding + col * (self.width + self.x_padding),
            self.top + 1 + row * (self.height + self.y_gap),
        )
    }
}

pub enum GridAction {
    Select(usize),
    Open,
    Quit,
    Help,
    Copy,
    Nothing,
}

pub fn handle_key(key: KeyEvent, selected: usize, total: usize, layout: GridLayout) -> GridAction {
    let last = total.saturating_sub(1);
    let cols = layout.cols;
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);

    let target = match key.code {
        KeyCode::Char('u') if ctrl => selected.saturating_sub(layout.per_page()),
        KeyCode::Char('d') if ctrl => (selected + layout.per_page()).min(last),
        KeyCode::Char('h') | KeyCode::Left | KeyCode::Char('p') => selected.saturating_sub(1),
        KeyCode::Char('l') | KeyCode::Right | KeyCode::Char('n') => (selected + 1).min(last),
        KeyCode::Char('k') | KeyCode::Up if selected >= cols => selected - cols,
        // the last row can be shorter than the rest
        KeyCode::Char('j') | KeyCode::Down if selected / cols < last / cols => {
            (selected + cols).min(last)
        }
        KeyCode::Char('g') => 0,
        KeyCode::Char('G') => last,
        // leaving always lands on the highlighted image
        KeyCode::Enter | KeyCode::Char('o') | KeyCode::Esc => return GridAction::Open,
        KeyCode::Char('q') => return GridAction::Quit,
        KeyCode::Char('?') => return GridAction::Help,
        KeyCode::Char('c') if !ctrl => return GridAction::Copy,
        _ => selected,
    };

    if target == selected {
        GridAction::Nothing
    } else {
        GridAction::Select(target)
    }
}

pub struct Grid {
    pub layout: GridLayout,
    /// (page, selected) currently on screen, None if the screen needs a full redraw
    drawn: Option<(usize, usize)>,
}

impl Grid {
    pub fn new(layout: GridLayout) -> Self {
        Self {
            layout,
            drawn: None,
        }
    }

    pub fn invalidate(&mut self) {
        self.drawn = None;
    }

    /// redraws the whole page only when it changes, moving inside one only moves the border
    #[allow(clippy::too_many_arguments)]
    pub fn draw(
        &mut self,
        out: &mut impl Write,
        images: &ImageStore,
        selected: usize,
        encoder: &RasterEncoder,
        wininfo: &Wininfo,
    ) -> Result<()> {
        let layout = self.layout;
        let page = selected / layout.per_page();
        let first = page * layout.per_page();
        match self.drawn {
            Some((drawn_page, previous)) if drawn_page == page => {
                let mut buf = Vec::new();
                self.draw_border(&mut buf, previous - first, false)?;
                self.draw_selection(&mut buf, images, selected, wininfo)?;
                out.write_all(&buf)?;
                out.flush()?;
            }
            _ => self.draw_page(out, images, selected, encoder, wininfo)?,
        }
        self.drawn = Some((page, selected));

        Ok(())
    }

    /// gets the next page ready ahead of time, for skimming through
    pub fn prefetch<'scope>(
        &self,
        scope: &'scope Scope<'scope, '_>,
        images: &'scope ImageStore<'scope>,
        selected: usize,
        encoder: RasterEncoder,
        wininfo: &'scope Wininfo,
    ) {
        let per_page = self.layout.per_page();
        let first = (selected / per_page + 1) * per_page;
        let end = (first + per_page).min(images.len());
        let size = self.layout.thumbnail_size(&encoder, wininfo);
        images.prefetch_thumbnails(scope, first..end, size, wininfo);
    }

    /// replaces the screen with the page. thumbnails that have to be waited for show up as they
    /// get ready, next to a spinner
    fn draw_page(
        &self,
        out: &mut impl Write,
        images: &ImageStore,
        selected: usize,
        encoder: &RasterEncoder,
        wininfo: &Wininfo,
    ) -> Result<()> {
        const SPINNER: [char; 10] = ['⠋', '⠙', '⠹', '⠸', '⠼', '⠴', '⠦', '⠧', '⠇', '⠏'];
        const TICK: Duration = Duration::from_millis(80);

        let layout = self.layout;
        let first = selected / layout.per_page() * layout.per_page();
        let end = (first + layout.per_page()).min(images.len());
        let size = layout.thumbnail_size(encoder, wininfo);
        let info_line = wininfo.sc_height.saturating_sub(1);

        thread::scope(|scope| {
            let (tx, rx) = mpsc::channel();
            scope.spawn(move || {
                (first..end).into_par_iter().for_each_with(tx, |tx, index| {
                    let _ = tx.send((index, images.thumbnail(index, &size, wininfo)));
                });
            });

            let mut buf = Vec::new();
            let (mut done, mut frame) = (0, 0);
            let (mut cleared, mut finished) = (false, false);
            while !finished {
                match rx.recv_timeout(TICK) {
                    Ok((index, thumbnail)) => {
                        done += 1;
                        let (x, y) = layout.position(index - first);
                        if images.error(index).is_some() {
                            show_broken(&mut buf, (x, y), (layout.width, layout.height))?;
                        } else {
                            // encoders may scroll to make room, which is harmless from the top
                            queue!(buf, MoveTo(0, 0))?;
                            let at = Some((x + 1, y + 1));
                            encoder.encode_image(thumbnail, &mut buf, wininfo, None, at)?;
                        }
                        // in time, don't clear
                        if !cleared {
                            continue;
                        }
                    }
                    Err(RecvTimeoutError::Timeout) => {
                        self.draw_selection(&mut buf, images, selected, wininfo)?;
                        let spin = SPINNER[frame % SPINNER.len()];
                        let count = end - first;
                        frame += 1;
                        queue!(
                            buf,
                            MoveTo(1, info_line),
                            Print(format!("\x1b[90m{spin} {done}/{count}\x1b[0m"))
                        )?;
                    }
                    // the status bar clears its line, which takes the spinner with it
                    Err(RecvTimeoutError::Disconnected) => {
                        self.draw_selection(&mut buf, images, selected, wininfo)?;
                        finished = true;
                    }
                }

                // clears the old page only once: after 80ms with no thumbnail, or when
                // all of them are in, whichever comes first
                if cleared {
                    out.write_all(&buf)?;
                    out.flush()?;
                    buf.clear();
                } else {
                    draw_frame(out, std::mem::take(&mut buf))?;
                    cleared = true;
                }
            }
            Ok(())
        })
    }

    /// the border and status bar of the selected item
    fn draw_selection(
        &self,
        buf: &mut Vec<u8>,
        images: &ImageStore,
        selected: usize,
        wininfo: &Wininfo,
    ) -> Result<()> {
        self.draw_border(buf, selected % self.layout.per_page(), true)?;
        let (name, error) = (images.name(selected), images.error(selected));
        let bar = StatusBar {
            name: &name,
            error: error.as_deref(),
            index: selected,
            total: images.len(),
            zoom: None,
        };
        show_status_bar(buf, wininfo, bar)?;
        Ok(())
    }

    /// draws the border around an item as text, or erases it
    fn draw_border(&self, buf: &mut Vec<u8>, spot: usize, visible: bool) -> Result<()> {
        let layout = self.layout;
        let (x, y) = layout.position(spot);
        let (left, right) = (x - 1, x + layout.width);
        let width = layout.width as usize;

        let (top, side, bottom) = if visible {
            let line = "─".repeat(width);
            (format!("╭{line}╮"), "│", format!("╰{line}╯"))
        } else {
            let blank = " ".repeat(width + 2);
            (blank.clone(), " ", blank)
        };

        queue!(buf, Print("\x1b[1;36m"), MoveTo(left, y - 1), Print(top))?;
        for row in y..y + layout.height {
            queue!(buf, MoveTo(left, row), Print(side))?;
            queue!(buf, MoveTo(right, row), Print(side))?;
        }
        queue!(
            buf,
            MoveTo(left, y + layout.height),
            Print(bottom),
            Print("\x1b[0m")
        )?;

        Ok(())
    }
}
