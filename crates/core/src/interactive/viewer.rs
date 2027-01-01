use super::grid::{self, GridAction, GridLayout};
use base64::{Engine, engine::general_purpose::STANDARD};
use crossterm::{
    cursor::{Hide, MoveTo, Show},
    event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers},
    execute, queue,
    style::Print,
    terminal::{Clear, ClearType, disable_raw_mode, enable_raw_mode},
};
use rasteroid::{image_extended::ZoomPanViewport, term_misc::Wininfo};
use std::{
    io::{self, Write},
    path::Path,
    time::Duration,
};
use unicode_width::UnicodeWidthStr;

/// marks a broken file: a faint texture with a badge in its center
pub fn show_broken(
    out: &mut impl Write,
    (x, y): (u16, u16),
    (width, height): (u16, u16),
) -> io::Result<()> {
    let texture = |n: usize| format!("\x1b[38;2;51;51;60m{}\x1b[0m", "░".repeat(n));
    let badge: String = " ! broken ".chars().take(width as usize).collect();
    let left = (width as usize - badge.width()) / 2;
    let right = width as usize - badge.width() - left;

    for row in 0..height {
        let line = if row == height.saturating_sub(1) / 2 {
            format!(
                "{}\x1b[38;2;20;20;26m\x1b[48;2;240;113;120m{badge}\x1b[0m{}",
                texture(left),
                texture(right)
            )
        } else {
            texture(width as usize)
        };
        queue!(out, MoveTo(x, y + row), Print(line))?;
    }

    Ok(())
}

pub struct StatusBar<'a> {
    pub name: &'a str,
    pub error: Option<&'a str>,
    pub index: usize,
    pub total: usize,
    pub zoom: Option<String>,
}

/// the name in the divider, with the counter and the help hint under it
pub fn show_status_bar(out: &mut impl Write, wininfo: &Wininfo, bar: StatusBar) -> io::Result<()> {
    let StatusBar {
        name,
        error,
        index,
        total,
        zoom,
    } = bar;
    let width = wininfo.sc_width as usize;
    let name_line = wininfo.sc_height.saturating_sub(2);
    let info_line = wininfo.sc_height.saturating_sub(1);

    let file_name = Path::new(name)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| name.to_owned());

    let (label, color) = match error {
        // a broken file gets its reason shown
        Some(error) => {
            let mut label = format!(" {file_name}: {error} ");
            while label.width() > width.saturating_sub(4) && label.pop().is_some() {}
            (label, "\x1b[1;37;41m")
        }
        None => (keep_end(&file_name, width.saturating_sub(4)), "\x1b[1;36m"),
    };

    let line = width.saturating_sub(label.width() + 2);
    let left = "─".repeat(line / 2);
    let right = "─".repeat(line - line / 2);

    let mut counter = format!("‹ {}/{total} ›", index + 1);
    if let Some(zoom) = zoom {
        counter.push_str(&format!(" · {zoom}x"));
    }
    let hint = "? help";
    let counter_pos = width.saturating_sub(counter.width()) / 2;
    let hint_pos = width.saturating_sub(hint.width() + 1);

    let (dim, reset) = ("\x1b[90m", "\x1b[0m");

    queue!(
        out,
        MoveTo(0, name_line),
        Print(format!(
            "{dim}{left}{reset} {color}{label}{reset} {dim}{right}{reset}"
        )),
        MoveTo(0, info_line),
        Print("\x1b[2K"), // the last counter might have been wider
        MoveTo(counter_pos as u16, info_line),
        Print(format!("{dim}{counter}{reset}")),
    )?;

    // the hint gives way to the counter on a narrow terminal
    if hint_pos > counter_pos + counter.width() {
        queue!(
            out,
            MoveTo(hint_pos as u16, info_line),
            Print(format!("{dim}{hint}{reset}")),
        )?;
    }

    Ok(())
}

pub const IMAGE_KEYS: &[(&str, &str)] = &[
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

pub const GRID_KEYS: &[(&str, &str)] = &[
    ("hjkl / arrows", "select"),
    ("ctrl u / d", "page up / down"),
    ("g / G", "first / last"),
    ("enter / o / esc", "open"),
    ("c", "copy path"),
    ("q", "quit"),
];

/// a box in the middle of the screen, listing the keys
pub fn show_help_popup(
    out: &mut impl Write,
    term_width: u16,
    term_height: u16,
    keys: &[(&str, &str)],
) -> io::Result<()> {
    const INNER: usize = 36;

    let (highlight, reset) = ("\x1b[36m", "\x1b[0m");
    let x = term_width.saturating_sub(INNER as u16 + 2) / 2;
    let mut y = term_height.saturating_sub(keys.len() as u16 + 2) / 2;

    let title = format!("╭─ keys {}╮", "─".repeat(INNER - 7));
    queue!(out, MoveTo(x, y), Print(title))?;
    for (key, action) in keys {
        y += 1;
        queue!(
            out,
            MoveTo(x, y),
            Print(format!("│  {highlight}{key:<15}{reset}{action:<19}│"))
        )?;
    }
    y += 1;
    queue!(out, MoveTo(x, y), Print(format!("╰{}╯", "─".repeat(INNER))))?;

    Ok(())
}

pub fn copy_to_clipboard(wininfo: &Wininfo, text: &str) -> io::Result<()> {
    let data = STANDARD.encode(text);
    let (prefix, suffix) = if wininfo.is_tmux {
        ("\x1bPtmux;\x1b\x1b", "\x07\x1b\\")
    } else {
        ("\x1b", "\x07")
    };
    let info_line = wininfo.sc_height.saturating_sub(1);

    execute!(
        io::stdout(),
        Print(format!("{prefix}]52;c;{data}{suffix}")),
        MoveTo(1, info_line),
        Print("\x1b[32m✓ copied\x1b[0m"),
    )
}

/// cuts the start of a long name, so the number and extension stay readable
fn keep_end(name: &str, room: usize) -> String {
    if name.width() <= room {
        return name.to_owned();
    }
    let mut end = name;
    while !end.is_empty() && end.width() >= room {
        let mut chars = end.chars();
        chars.next();
        end = chars.as_str();
    }

    format!("…{end}")
}

const SYNC_START: &[u8] = b"\x1b[?2026h";
const SYNC_END: &[u8] = b"\x1b[?2026l";

pub fn draw_frame(out: &mut impl Write, frame: Vec<u8>) -> io::Result<()> {
    let mut buffer: Vec<u8> = Vec::with_capacity(frame.len() + 64);

    buffer.extend_from_slice(SYNC_START);
    queue!(buffer, Clear(ClearType::All), MoveTo(0, 0))?;
    buffer.extend_from_slice(&frame);
    buffer.extend_from_slice(SYNC_END);

    out.write_all(&buffer)?;
    out.flush()
}

pub fn clear_screen(
    stdout: &mut impl std::io::Write,
    addon: Option<Vec<u8>>,
) -> std::io::Result<()> {
    let mut buffer: Vec<u8> = Vec::new();
    queue!(buffer, Clear(ClearType::All), MoveTo(0, 0))?;
    if let Some(val) = addon {
        buffer.extend_from_slice(&val);
    }

    stdout.write_all(&buffer)?;
    Ok(())
}

/// hides the cursor and turns on raw mode
struct TerminalGuard;

impl TerminalGuard {
    fn new() -> io::Result<Self> {
        enable_raw_mode()?;
        let guard = Self;
        execute!(io::stdout(), Hide)?;
        Ok(guard)
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        let _ = execute!(io::stdout(), Show);
        let _ = disable_raw_mode();
    }
}

/// what the screen should show
#[derive(Clone, Copy)]
pub struct ViewerState {
    pub current_image: usize,
    pub scale: f32,
    pub help_open: bool,
    /// the highlighted item while in the grid, None when viewing a single image
    pub grid_cursor: Option<usize>,
}

pub fn run_interactive_viewer(
    container_width: u32,
    container_height: u32,
    image_width: u32,
    image_height: u32,
    max_images: usize,
    grid: GridLayout,
    copy: impl Fn(usize) -> io::Result<()>,
    mut callback: impl FnMut(&mut ZoomPanViewport, ViewerState) -> Option<()>,
) -> std::io::Result<()> {
    let _guard = TerminalGuard::new()?;

    let mut viewport =
        ZoomPanViewport::new(container_width, container_height, image_width, image_height);
    let mut current_image = 0;

    // above 1 zoom is crop using the viewport, below is just making the image smaller.
    const MIN_SCALE: f32 = 0.2;
    const SCALE_STEP: f32 = 0.1;
    let mut scale: f32 = 1.0;
    let mut help_open = false;
    let mut grid_cursor: Option<usize> = None;

    // Initial callback
    let mut should_quit = callback(
        &mut viewport,
        ViewerState {
            current_image,
            scale,
            help_open,
            grid_cursor,
        },
    );
    let mut last_callback_time = std::time::Instant::now();
    let callback_throttle = std::time::Duration::from_millis(16);
    let mut needs_redraw = false;

    'outer: while should_quit.is_some() {
        while event::poll(Duration::from_millis(16))? {
            // ~60fps
            if let Event::Key(key) = event::read()? {
                if key.kind == KeyEventKind::Release {
                    continue;
                }
                // any key closes the help, and does nothing else
                if help_open {
                    help_open = false;
                    needs_redraw = true;
                    continue;
                }
                if let Some(index) = grid_cursor {
                    match grid::handle_key(key, index, max_images, grid) {
                        GridAction::Select(target) => grid_cursor = Some(target),
                        GridAction::Open => {
                            current_image = index;
                            grid_cursor = None;
                        }
                        GridAction::Help => help_open = true,
                        GridAction::Copy => {
                            copy(index)?;
                            continue;
                        }
                        GridAction::Quit => break 'outer,
                        GridAction::Nothing => continue,
                    }
                    needs_redraw = true;
                    continue;
                }
                let mut clicked_correct_key = false;
                match key {
                    // Quit (q or ESC)
                    KeyEvent {
                        code: KeyCode::Char('q'),
                        modifiers: KeyModifiers::NONE,
                        ..
                    }
                    | KeyEvent {
                        code: KeyCode::Esc, ..
                    } => break 'outer,

                    // next image
                    KeyEvent {
                        code: KeyCode::Char('n'),
                        modifiers: KeyModifiers::NONE,
                        ..
                    } if current_image + 1 < max_images => {
                        clicked_correct_key = true;
                        current_image += 1;
                    }

                    // previous image
                    KeyEvent {
                        code: KeyCode::Char('p'),
                        modifiers: KeyModifiers::NONE,
                        ..
                    } if current_image != 0 => {
                        clicked_correct_key = true;
                        current_image -= 1;
                    }

                    //left
                    KeyEvent {
                        code: KeyCode::Left,
                        ..
                    }
                    | KeyEvent {
                        code: KeyCode::Char('h'),
                        modifiers: KeyModifiers::NONE,
                        ..
                    } if viewport.adjust_pan(-50, 0) => {
                        clicked_correct_key = true;
                    }

                    // right
                    KeyEvent {
                        code: KeyCode::Right,
                        modifiers: KeyModifiers::NONE,
                        ..
                    }
                    | KeyEvent {
                        code: KeyCode::Char('l'),
                        modifiers: KeyModifiers::NONE,
                        ..
                    } if viewport.adjust_pan(50, 0) => {
                        clicked_correct_key = true;
                    }

                    // up
                    KeyEvent {
                        code: KeyCode::Up,
                        modifiers: KeyModifiers::NONE,
                        ..
                    }
                    | KeyEvent {
                        code: KeyCode::Char('k'),
                        modifiers: KeyModifiers::NONE,
                        ..
                    } if viewport.adjust_pan(0, -50) => {
                        clicked_correct_key = true;
                    }

                    // down
                    KeyEvent {
                        code: KeyCode::Down,
                        modifiers: KeyModifiers::NONE,
                        ..
                    }
                    | KeyEvent {
                        code: KeyCode::Char('j'),
                        modifiers: KeyModifiers::NONE,
                        ..
                    } if viewport.adjust_pan(0, 50) => {
                        clicked_correct_key = true;
                    }

                    // stronger up
                    KeyEvent {
                        code: KeyCode::Char('u'),
                        modifiers: KeyModifiers::CONTROL,
                        ..
                    } if viewport.adjust_pan(0, -200) => {
                        clicked_correct_key = true;
                    }

                    // stronger down
                    KeyEvent {
                        code: KeyCode::Char('d'),
                        modifiers: KeyModifiers::CONTROL,
                        ..
                    } if viewport.adjust_pan(0, 200) => {
                        clicked_correct_key = true;
                    }

                    // Zoom (+, - or =)
                    KeyEvent {
                        code: KeyCode::Char('+'),
                        modifiers: KeyModifiers::NONE,
                        ..
                    }
                    | KeyEvent {
                        code: KeyCode::Char('='),
                        modifiers: KeyModifiers::NONE,
                        ..
                    } => {
                        clicked_correct_key = true;
                        if scale < 1.0 {
                            scale = (scale + SCALE_STEP).min(1.0);
                        } else {
                            viewport.set_zoom(viewport.zoom() + 1);
                        }
                    }
                    KeyEvent {
                        code: KeyCode::Char('-'),
                        modifiers: KeyModifiers::NONE,
                        ..
                    } => {
                        if viewport.zoom() > 1 {
                            clicked_correct_key = true;
                            viewport.set_zoom(viewport.zoom() - 1);
                        } else if scale > MIN_SCALE {
                            clicked_correct_key = true;
                            scale = (scale - SCALE_STEP).max(MIN_SCALE);
                        }
                    }

                    KeyEvent {
                        code: KeyCode::Char('g'),
                        modifiers: KeyModifiers::NONE,
                        ..
                    } => {
                        let (_, _, y, _) = viewport.get_pan_limits();
                        if viewport.pan_y() != y {
                            clicked_correct_key = true;
                            viewport.set_pan(viewport.pan_x(), y);
                        }
                    }
                    KeyEvent {
                        code: KeyCode::Char('G'),
                        modifiers: KeyModifiers::SHIFT,
                        ..
                    } => {
                        let (_, _, _, y) = viewport.get_pan_limits();
                        if viewport.pan_y() != y {
                            clicked_correct_key = true;
                            viewport.set_pan(viewport.pan_x(), y);
                        }
                    }

                    // Reset (0)
                    KeyEvent {
                        code: KeyCode::Char('0'),
                        modifiers: KeyModifiers::NONE,
                        ..
                    } => {
                        clicked_correct_key = true;
                        viewport.set_zoom(1);
                        viewport.set_pan(0, 0);
                        scale = 1.0;
                    }

                    KeyEvent {
                        code: KeyCode::Char('o'),
                        modifiers: KeyModifiers::NONE,
                        ..
                    } => {
                        clicked_correct_key = true;
                        grid_cursor = Some(current_image);
                    }

                    KeyEvent {
                        code: KeyCode::Char('c'),
                        modifiers: KeyModifiers::NONE,
                        ..
                    } => copy(current_image)?,

                    KeyEvent {
                        code: KeyCode::Char('?'),
                        ..
                    } => {
                        clicked_correct_key = true;
                        help_open = true;
                    }

                    _ => {}
                }

                // Mark redraw as needed and let the render scheduler handle throttling.
                if clicked_correct_key {
                    needs_redraw = true;
                }
            }
        }

        if needs_redraw {
            let now = std::time::Instant::now();
            if now.duration_since(last_callback_time) >= callback_throttle {
                let state = ViewerState {
                    current_image,
                    scale,
                    help_open,
                    grid_cursor,
                };
                should_quit = callback(&mut viewport, state);
                last_callback_time = now;
                needs_redraw = false;
            }
        }
    }

    Ok(())
}
