mod grid_view;
mod image_view;
mod store;
mod ui;

use std::{io::Write, thread::Scope, time::Duration};

use anyhow::{Context, Result};
use crossterm::event::{self, Event, KeyEvent, KeyEventKind};
use rasteroid::{RasterEncoder, term_misc::Wininfo};

use crate::{config::McatConfig, mcat_file::McatFile, report_failure};

use grid_view::GridView;
use image_view::ImageView;
use store::ImageStore;

const FRAME_DURATION: Duration = Duration::from_millis(16);

pub fn run_and_report_failed_files(
    files: &[McatFile],
    opts: &McatConfig,
    out: &mut impl Write,
) -> Result<bool> {
    // config
    let first = files
        .first()
        .context("this is likely a bug, interactive viewer received 0 files")?;
    let wininfo = opts
        .wininfo
        .as_ref()
        .context("this is likely a bug, wininfo isn't set at the interactive viewer")?;
    let encoder = opts
        .encoder
        .context("this is likely a bug, encoder wasn't set at the interactive viewer")?;

    // images
    let images = match ImageStore::new(files, opts) {
        Ok(images) => images,
        Err(e) => {
            report_failure(opts, first.name(), e);
            return Ok(true);
        }
    };

    // viewer
    let ctx = ViewerContext {
        images: &images,
        wininfo,
        encoder,
    };
    let viewer_result = std::thread::scope(|prefetch_scope| {
        let result = InteractiveViewer::new(ctx, opts.grid).run_until_quit(out, prefetch_scope);
        images.stop_prefetch();
        result
    });

    // failed files
    let errors = images.decode_errors();
    let any_failed = !errors.is_empty();
    for (name, error) in errors {
        report_failure(opts, name, error);
    }

    viewer_result?;
    Ok(any_failed)
}

#[derive(Clone, Copy)]
struct ViewerContext<'a> {
    images: &'a ImageStore<'a>,
    wininfo: &'a Wininfo,
    encoder: RasterEncoder,
}

enum Action {
    Nothing,
    Redraw,
    OpenImage(usize),
    OpenGrid(usize),
    OpenHelp,
    CopyPath(usize),
    Quit,
}

impl Action {
    fn redraw_if(changed: bool) -> Self {
        if changed { Self::Redraw } else { Self::Nothing }
    }
}

enum Mode {
    Image,
    Grid,
}

struct InteractiveViewer<'a> {
    ctx: ViewerContext<'a>,
    image_view: ImageView,
    grid_view: GridView,
    mode: Mode,
    help_open: bool,
    needs_redraw: bool,
    should_quit: bool,
}

impl<'a> InteractiveViewer<'a> {
    fn new(ctx: ViewerContext<'a>, grid_size: (u16, u16)) -> Self {
        Self {
            ctx,
            image_view: ImageView::new(&ctx),
            grid_view: GridView::new(grid_size, &ctx),
            mode: Mode::Image,
            help_open: false,
            needs_redraw: true,
            should_quit: false,
        }
    }

    fn run_until_quit(
        &mut self,
        out: &mut impl Write,
        prefetch_scope: &'a Scope<'a, '_>,
    ) -> Result<()> {
        let _guard = ui::TerminalGuard::enter_fullscreen()?;

        while !self.should_quit {
            if self.needs_redraw {
                self.draw(out, prefetch_scope)?;
                self.needs_redraw = false;
            }
            self.handle_keys_until_idle()?;
        }

        Ok(())
    }

    fn handle_keys_until_idle(&mut self) -> Result<()> {
        loop {
            if let Event::Key(key) = event::read()?
                && key.kind != KeyEventKind::Release
            {
                let action = self.handle_key(key);
                self.apply(action)?;
            }
            if self.should_quit || !event::poll(FRAME_DURATION)? {
                return Ok(());
            }
        }
    }

    fn handle_key(&mut self, key: KeyEvent) -> Action {
        if self.help_open {
            self.help_open = false;
            return Action::Redraw;
        }
        match self.mode {
            Mode::Image => self.image_view.handle_key(key, &self.ctx),
            Mode::Grid => self.grid_view.handle_key(key, &self.ctx),
        }
    }

    fn apply(&mut self, action: Action) -> Result<()> {
        match action {
            Action::Nothing => {}
            Action::Redraw => self.needs_redraw = true,
            Action::OpenImage(index) => {
                self.image_view.select(index);
                self.mode = Mode::Image;
                self.needs_redraw = true;
            }
            Action::OpenGrid(index) => {
                self.grid_view.select(index);
                self.grid_view.forget_drawn_page();
                self.mode = Mode::Grid;
                self.needs_redraw = true;
            }
            Action::OpenHelp => {
                self.grid_view.forget_drawn_page();
                self.help_open = true;
                self.needs_redraw = true;
            }
            Action::CopyPath(index) => {
                let path = self.ctx.images.absolute_path_or_name(index);
                ui::copy_to_clipboard(self.ctx.wininfo, &path)?;
            }
            Action::Quit => self.should_quit = true,
        }

        Ok(())
    }

    fn draw(&mut self, out: &mut impl Write, prefetch_scope: &'a Scope<'a, '_>) -> Result<()> {
        match (self.help_open, &self.mode) {
            (true, Mode::Image) => ui::draw_help(out, self.ctx.wininfo, image_view::KEYS)?,
            (true, Mode::Grid) => ui::draw_help(out, self.ctx.wininfo, grid_view::KEYS)?,
            (false, Mode::Image) => self.image_view.draw(out, &self.ctx)?,
            (false, Mode::Grid) => {
                self.grid_view.draw(out, &self.ctx)?;
                self.grid_view.prefetch_next_page(prefetch_scope, &self.ctx);
            }
        }

        Ok(())
    }
}
