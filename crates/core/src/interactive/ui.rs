use std::{
    io::{self, Write},
    path::Path,
};

use base64::{Engine, engine::general_purpose::STANDARD};
use crossterm::{
    cursor::{Hide, MoveTo, Show},
    execute, queue,
    style::Print,
    terminal::{
        Clear, ClearType, EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode,
        enable_raw_mode,
    },
};
use rasteroid::term_misc::Wininfo;
use unicode_width::UnicodeWidthStr;

use super::ViewerContext;

const RESET: &str = "\x1b[0m";
const DIM: &str = "\x1b[90m";
const CYAN: &str = "\x1b[36m";
const BOLD_CYAN: &str = "\x1b[1;36m";
const GREEN: &str = "\x1b[32m";
const WHITE_ON_RED: &str = "\x1b[1;37;41m";
const BROKEN_TEXTURE: &str = "\x1b[38;2;51;51;60m";
const BROKEN_BADGE: &str = "\x1b[38;2;20;20;26m\x1b[48;2;240;113;120m";

const BEGIN_SYNCHRONIZED_UPDATE: &str = "\x1b[?2026h";
const END_SYNCHRONIZED_UPDATE: &str = "\x1b[?2026l";
const CLEAR_LINE: &str = "\x1b[2K";

const HELP_PADDING: usize = 2;
const HELP_KEY_WIDTH: usize = 17;
const HELP_ACTION_WIDTH: usize = 17;
const HELP_WIDTH: usize = HELP_PADDING + HELP_KEY_WIDTH + HELP_ACTION_WIDTH;

pub struct TerminalGuard;

impl TerminalGuard {
    pub fn enter_fullscreen() -> io::Result<Self> {
        enable_raw_mode()?;
        let guard = Self;
        execute!(io::stdout(), EnterAlternateScreen, Hide)?;
        Ok(guard)
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        let _ = execute!(
            io::stdout(),
            Clear(ClearType::All),
            LeaveAlternateScreen,
            Show
        );
        let _ = disable_raw_mode();
    }
}

pub fn replace_screen(out: &mut impl Write, content: Vec<u8>) -> io::Result<()> {
    let mut frame = Vec::with_capacity(content.len() + 64);
    queue!(
        frame,
        Print(BEGIN_SYNCHRONIZED_UPDATE),
        Clear(ClearType::All),
        MoveTo(0, 0)
    )?;
    frame.extend_from_slice(&content);
    queue!(frame, Print(END_SYNCHRONIZED_UPDATE))?;

    out.write_all(&frame)?;
    out.flush()
}

pub fn draw_bottom_left(out: &mut impl Write, wininfo: &Wininfo, text: &str) -> io::Result<()> {
    queue!(
        out,
        MoveTo(1, wininfo.sc_height.saturating_sub(1)),
        Print(text)
    )
}

pub fn draw_status_bar(
    out: &mut impl Write,
    ctx: &ViewerContext,
    index: usize,
    zoom_label: Option<String>,
) -> io::Result<()> {
    let screen_width = ctx.wininfo.sc_width as usize;
    let divider_row = ctx.wininfo.sc_height.saturating_sub(2);
    let info_row = ctx.wininfo.sc_height.saturating_sub(1);

    // title
    let max_title_width = screen_width.saturating_sub(4);
    let file_name = file_name_or_whole(&ctx.images.display_name(index));
    let (title, title_color) = match ctx.images.decode_error(index) {
        Some(error) => {
            let title = format!(" {file_name}: {error} ");
            (truncate_end(title, max_title_width), WHITE_ON_RED)
        }
        None => (truncate_start(&file_name, max_title_width), BOLD_CYAN),
    };

    // divider
    let divider_width = screen_width.saturating_sub(title.width() + 2);
    let left = "─".repeat(divider_width / 2);
    let right = "─".repeat(divider_width - divider_width / 2);
    queue!(
        out,
        MoveTo(0, divider_row),
        Print(format!(
            "{DIM}{left}{RESET} {title_color}{title}{RESET} {DIM}{right}{RESET}"
        )),
    )?;

    // counter
    let zoom = zoom_label.map(|zoom| format!(" · {zoom}x"));
    let zoom = zoom.unwrap_or_default();
    let counter = format!("‹ {}/{} ›{zoom}", index + 1, ctx.images.len());
    let counter_x = screen_width.saturating_sub(counter.width()) / 2;
    queue!(
        out,
        MoveTo(0, info_row),
        Print(CLEAR_LINE),
        MoveTo(counter_x as u16, info_row),
        Print(format!("{DIM}{counter}{RESET}")),
    )?;

    // help hint
    let hint = "? help";
    let hint_x = screen_width.saturating_sub(hint.width() + 1);
    let hint_fits = hint_x > counter_x + counter.width();
    if hint_fits {
        queue!(
            out,
            MoveTo(hint_x as u16, info_row),
            Print(format!("{DIM}{hint}{RESET}")),
        )?;
    }

    Ok(())
}

pub fn draw_help(out: &mut impl Write, wininfo: &Wininfo, keys: &[(&str, &str)]) -> io::Result<()> {
    let mut buf = Vec::new();
    let x = wininfo.sc_width.saturating_sub(HELP_WIDTH as u16 + 2) / 2;
    let y = wininfo.sc_height.saturating_sub(keys.len() as u16 + 2) / 2;

    // top border
    let title = "─ keys ";
    let line = "─".repeat(HELP_WIDTH - title.width());
    queue!(buf, MoveTo(x, y), Print(format!("╭{title}{line}╮")))?;

    // keys
    for (row, (key, action)) in (y + 1..).zip(keys) {
        queue!(
            buf,
            MoveTo(x, row),
            Print(format!(
                "│{:HELP_PADDING$}{CYAN}{key:<HELP_KEY_WIDTH$}{RESET}{action:<HELP_ACTION_WIDTH$}│",
                ""
            ))
        )?;
    }

    // bottom border
    let line = "─".repeat(HELP_WIDTH);
    let bottom = y + 1 + keys.len() as u16;
    queue!(buf, MoveTo(x, bottom), Print(format!("╰{line}╯")))?;

    replace_screen(out, buf)
}

pub fn draw_broken(
    out: &mut impl Write,
    (x, y): (u16, u16),
    (width, height): (u16, u16),
) -> io::Result<()> {
    let width = width as usize;
    let texture = |width: usize| format!("{BROKEN_TEXTURE}{}{RESET}", "░".repeat(width));

    // badge
    let badge: String = " ! broken ".chars().take(width).collect();
    let left = (width - badge.width()) / 2;
    let right = width - badge.width() - left;
    let badge_line = format!(
        "{}{BROKEN_BADGE}{badge}{RESET}{}",
        texture(left),
        texture(right)
    );

    // lines
    let badge_row = height.saturating_sub(1) / 2;
    for row in 0..height {
        let line = if row == badge_row {
            badge_line.clone()
        } else {
            texture(width)
        };
        queue!(out, MoveTo(x, y + row), Print(line))?;
    }

    Ok(())
}

pub fn copy_to_clipboard(wininfo: &Wininfo, text: &str) -> io::Result<()> {
    let mut stdout = io::stdout();

    // osc 52
    let data = STANDARD.encode(text);
    let (prefix, suffix) = if wininfo.is_tmux {
        ("\x1bPtmux;\x1b\x1b", "\x07\x1b\\")
    } else {
        ("\x1b", "\x07")
    };
    queue!(stdout, Print(format!("{prefix}]52;c;{data}{suffix}")))?;

    // confirmation
    draw_bottom_left(&mut stdout, wininfo, &format!("{GREEN}✓ copied{RESET}"))?;
    stdout.flush()
}

fn file_name_or_whole(path: &str) -> String {
    Path::new(path)
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_owned())
}

fn truncate_end(mut text: String, max_width: usize) -> String {
    while text.width() > max_width && text.pop().is_some() {}
    text
}

fn truncate_start(text: &str, max_width: usize) -> String {
    if text.width() <= max_width {
        return text.to_owned();
    }
    let mut end = text;
    while !end.is_empty() && end.width() >= max_width {
        let mut chars = end.chars();
        chars.next();
        end = chars.as_str();
    }

    format!("…{end}")
}
