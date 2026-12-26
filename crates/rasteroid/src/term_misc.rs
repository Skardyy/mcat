use std::{
    collections::HashMap,
    env, f32,
    io::Write,
    sync::{Arc, atomic::AtomicBool},
};

use base64::{Engine, engine::general_purpose};
use crossterm::terminal::{size, window_size};
use signal_hook::consts::signal::*;
use signal_hook::flag;

use crate::{error::RasterError, get_tmux_terminal_name};

/// Terminal window dimensions in both cells and pixels.
///
/// `sc_*` fields are cell counts, `spx_*` fields are pixel sizes.
#[derive(Clone, Debug)]
pub struct Wininfo {
    pub sc_width: u16,
    pub sc_height: u16,
    pub spx_width: u16,
    pub spx_height: u16,
    pub is_tmux: bool,
    pub needs_inline: bool,
}

// Simd only exists on these two, it picks avx2/neon at runtime and falls back by itself
#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
pub(crate) fn base64_engine() -> base64::engine::Simd {
    base64::engine::Simd::standard(general_purpose::PAD)
}

#[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
pub(crate) fn base64_engine() -> general_purpose::GeneralPurpose {
    general_purpose::STANDARD
}

/// Encodes raw image bytes as base64.
pub fn image_to_base64(img: &[u8]) -> String {
    base64_engine().encode(img)
}

/// Turns a horizontal cell offset into a `\x1b[NC` escape sequence. Returns `""` for `None`.
///
/// ```
/// use rasteroid::term_misc::offset_to_terminal;
///
/// let esc = offset_to_terminal(Some(4));
/// assert_eq!(esc, "\x1b[4C");
///
/// let none = offset_to_terminal(None);
/// assert_eq!(none, "");
/// ```
pub fn offset_to_terminal(offset: Option<u16>) -> String {
    match offset {
        Some(offset) => format!("\x1b[{}C", offset),
        None => "".to_string(),
    }
}

/// Turns an `(x, y)` position into a `\x1b[y;xH` cursor escape. Returns `""` for `None`.
///
/// ```
/// use rasteroid::term_misc::loc_to_terminal;
///
/// let esc = loc_to_terminal(Some((10, 5)));
/// assert_eq!(esc, "\x1b[5;10H");
///
/// let none = loc_to_terminal(None);
/// assert_eq!(none, "");
/// ```
pub fn loc_to_terminal(at: Option<(u16, u16)>) -> String {
    match at {
        Some((x, y)) => format!("\x1b[{y};{x}H"),
        None => "".to_string(),
    }
}

fn parse_dimension(s: &str) -> Result<(Option<u16>, Option<u16>), RasterError> {
    let parts: Vec<&str> = s.splitn(2, 'x').collect();
    if parts.len() != 2 {
        return Err(RasterError::InvalidSizeFormat);
    }
    let parse = |p: &str| -> Result<Option<u16>, RasterError> {
        if p.eq_ignore_ascii_case("auto") {
            Ok(None)
        } else {
            p.parse::<u16>()
                .map(Some)
                .map_err(|_| RasterError::InvalidSizeFormat)
        }
    };
    Ok((parse(parts[0])?, parse(parts[1])?))
}

impl Wininfo {
    /// Detects terminal dimensions automatically and applies any overrides.
    ///
    /// # Arguments
    /// * `spx` - Optional pixel bounding box override (e.g. `"1920x1080"`, `"autox1080"`, `"1920xauto"`)
    /// * `sc` - Optional column x row bounding box override (e.g. `"100x20"`, `"autox20"`, `"100xauto"`)
    /// * `scalex` - Optional scale multiplier applied over spx and sc
    /// * `scaley` - Optional scale multiplier applied over spx and sc
    /// * `env` - Terminal env identifiers used for auto detection
    ///
    /// ```
    /// use rasteroid::term_misc::{EnvIdentifiers, Wininfo};
    ///
    /// let env = EnvIdentifiers::new();
    ///
    /// // explicit overrides
    /// let w = Wininfo::new(Some("1920x1080"), Some("100x50"), None, None, &env).unwrap();
    /// assert_eq!(w.spx_width, 1920);
    /// assert_eq!(w.spx_height, 1080);
    /// assert_eq!(w.sc_width, 100);
    /// assert_eq!(w.sc_height, 50);
    ///
    /// // scale halves everything
    /// let w = Wininfo::new(Some("1920x1080"), Some("100x50"), Some(0.5), Some(0.5), &env).unwrap();
    /// assert_eq!(w.spx_width, 960);
    /// assert_eq!(w.sc_width, 50);
    /// ```
    pub fn new(
        spx: Option<&str>,
        sc: Option<&str>,
        scalex: Option<f32>,
        scaley: Option<f32>,
        env: &EnvIdentifiers,
    ) -> Result<Self, RasterError> {
        let mut spx_width = 0;
        let mut spx_height = 0;
        if let Ok(res) = window_size() {
            // ioctl for unix
            spx_width = res.width;
            spx_height = res.height;
        } else {
            // do windows api here
            #[cfg(windows)]
            if let Some(size) = get_size_windows() {
                spx_width = size.0;
                spx_height = size.1;
            }
        }
        let (mut sc_width, mut sc_height) = size().unwrap_or((0, 0));

        if let Some(spx) = spx {
            let (w, h) = parse_dimension(spx)?;
            if let Some(w) = w {
                spx_width = w;
            }
            if let Some(h) = h {
                spx_height = h;
            }
        }
        if let Some(sc) = sc {
            let (w, h) = parse_dimension(sc)?;
            if let Some(w) = w {
                sc_width = w;
            }
            if let Some(h) = h {
                sc_height = h;
            }
        }

        let scalex = scalex.unwrap_or(1.0);
        let scaley = scaley.unwrap_or(1.0);

        // fallback, spx is most likely to be the issue, if sc is not set its unusable anyways imo
        if sc_width == 0 {
            sc_width = 80;
        }
        if sc_height == 0 {
            sc_height = 24;
        }
        if spx_width == 0 {
            spx_width = 1920;
        }
        if spx_height == 0 {
            spx_height = 1080;
        }

        Ok(Wininfo {
            sc_height: (sc_height as f32 * scaley) as u16,
            sc_width: (sc_width as f32 * scalex) as u16,
            spx_height: (spx_height as f32 * scaley) as u16,
            spx_width: (spx_width as f32 * scalex) as u16,
            is_tmux: env.is_tmux(),
            needs_inline: false,
        })
    }
}

/// Used by [`Wininfo::dim_to_px`] and [`Wininfo::dim_to_cells`] to pick the right axis.
pub enum SizeDirection {
    Width,
    Height,
}

impl Wininfo {
    /// Returns the cell offset needed to horizontally center an image in the terminal.
    ///
    /// ```
    /// use rasteroid::term_misc::{EnvIdentifiers, Wininfo};
    ///
    /// let env = EnvIdentifiers::new();
    /// let wininfo = Wininfo::new(Some("1920x1080"), Some("100x50"), None, None, &env).unwrap();
    ///
    /// // cell mode: (100 - 40) / 2 = 30
    /// assert_eq!(wininfo.center_offset(40, true), 30);
    ///
    /// // pixel mode: (1920 - 960) / 2 = 480px, then 480 / (1920/100) = 25 cells
    /// assert_eq!(wininfo.center_offset(960, false), 25);
    /// ```
    pub fn center_offset(&self, image_width: u16, is_cells: bool) -> u16 {
        let offset = if is_cells {
            (self.sc_width as f32 - image_width as f32) / 2.0
        } else {
            let offset_x = (self.spx_width as f32 - image_width as f32) / 2.0;
            offset_x / (self.spx_width as f32 / self.sc_width as f32)
        };
        offset.max(0.0).round() as u16
    }

    /// Parses a dimension string into pixels.
    ///
    /// Accepts: `"1920"` or `"1920px"` (pixels), `"40c"` (cells), `"80%"` (percentage of terminal).
    ///
    /// ```
    /// use rasteroid::term_misc::{EnvIdentifiers, Wininfo, SizeDirection};
    ///
    /// let env = EnvIdentifiers::new();
    /// let wininfo = Wininfo::new(Some("1920x1080"), Some("100x50"), None, None, &env).unwrap();
    ///
    /// // plain number and px suffix both give pixels directly
    /// assert_eq!(wininfo.dim_to_px("1920", SizeDirection::Width).unwrap(), 1920);
    /// assert_eq!(wininfo.dim_to_px("1920px", SizeDirection::Width).unwrap(), 1920);
    ///
    /// // cells to pixels: 10 cells * (1920/100) = 192
    /// assert_eq!(wininfo.dim_to_px("10c", SizeDirection::Width).unwrap(), 192);
    ///
    /// // percentage: 50% of 1080 = 540
    /// assert_eq!(wininfo.dim_to_px("50%", SizeDirection::Height).unwrap(), 540);
    /// ```
    pub fn dim_to_px(&self, dim: &str, direction: SizeDirection) -> Result<u32, RasterError> {
        if let Ok(num) = dim.parse::<u32>() {
            return Ok(num);
        }

        let not_px = dim.ends_with("c") || dim.ends_with("%");
        let (spx, sc) = if not_px {
            match direction {
                SizeDirection::Width => (self.spx_width, self.sc_width),
                SizeDirection::Height => (self.spx_height, self.sc_height),
            }
        } else {
            (1, 1)
        };

        if dim.ends_with("px") {
            if let Ok(num) = dim.trim_end_matches("px").parse::<u32>() {
                return Ok(num);
            }
        } else if dim.ends_with("c") {
            if let Ok(num) = dim.trim_end_matches("c").parse::<u16>() {
                let value = (spx as f32 / sc as f32 * num as f32).ceil() as u32;
                return Ok(value);
            }
        } else if dim.ends_with("%")
            && let Ok(num) = dim.trim_end_matches("%").parse::<f32>()
        {
            let normalized_percent = num / 100.0;
            let value = (spx as f32 * normalized_percent).ceil() as u32;
            return Ok(value);
        }

        Err(RasterError::InvalidDimensionFormat)
    }

    /// applies the requested `width` and `height` over `original`, a `None` side stays as it is.
    /// the result is in pixels, or for ascii in columns by half rows.
    pub fn resolve_dims(
        &self,
        original: (u32, u32),
        width: Option<&str>,
        height: Option<&str>,
        is_ascii: bool,
    ) -> Result<(u32, u32), RasterError> {
        let width = match width {
            Some(w) if is_ascii => self.dim_to_cells(w, SizeDirection::Width)?,
            Some(w) => self.dim_to_px(w, SizeDirection::Width)?,
            None => original.0,
        };
        let height = match height {
            // in ascii we use half blocks, so mul by 2
            Some(h) if is_ascii => self.dim_to_cells(h, SizeDirection::Height)? * 2,
            Some(h) => self.dim_to_px(h, SizeDirection::Height)?,
            None => original.1,
        };
        Ok((width, height))
    }

    /// Parses a dimension string into terminal cells.
    ///
    /// Accepts: `"40"` or `"40c"` (cells), `"1920px"` (pixels), `"80%"` (percentage of terminal).
    ///
    /// ```
    /// use rasteroid::term_misc::{EnvIdentifiers, Wininfo, SizeDirection};
    ///
    /// let env = EnvIdentifiers::new();
    /// let wininfo = Wininfo::new(Some("1920x1080"), Some("100x50"), None, None, &env).unwrap();
    ///
    /// // plain number and c suffix both give cells directly
    /// assert_eq!(wininfo.dim_to_cells("40", SizeDirection::Width).unwrap(), 40);
    /// assert_eq!(wininfo.dim_to_cells("40c", SizeDirection::Width).unwrap(), 40);
    ///
    /// // pixels to cells: 1920px / (1920/100) = 100 cells
    /// assert_eq!(wininfo.dim_to_cells("1920px", SizeDirection::Width).unwrap(), 100);
    ///
    /// // percentage: 50% of 50 rows = 25
    /// assert_eq!(wininfo.dim_to_cells("50%", SizeDirection::Height).unwrap(), 25);
    /// ```
    pub fn dim_to_cells(&self, dim: &str, direction: SizeDirection) -> Result<u32, RasterError> {
        if let Ok(num) = dim.parse::<u32>() {
            return Ok(num);
        }

        let needs_calc = dim.ends_with("px") || dim.ends_with("%");
        let (spx, sc) = if needs_calc {
            match direction {
                SizeDirection::Width => (self.spx_width, self.sc_width),
                SizeDirection::Height => (self.spx_height, self.sc_height),
            }
        } else {
            (1, 1)
        };

        if dim.ends_with("c") {
            if let Ok(num) = dim.trim_end_matches("c").parse::<u32>() {
                return Ok(num);
            }
        } else if dim.ends_with("px") {
            if let Ok(px) = dim.trim_end_matches("px").parse::<u32>() {
                if sc == 0 || spx == 0 {
                    return Err(RasterError::InvalidDimensionFormat);
                }
                let value = (px as f32 / (spx as f32 / sc as f32)).ceil() as u32;
                return Ok(value);
            }
        } else if dim.ends_with("%")
            && let Ok(percent) = dim.trim_end_matches("%").parse::<f32>()
        {
            let normalized = percent / 100.0;
            let value = (sc as f32 * normalized).ceil() as u32;
            return Ok(value);
        }

        Err(RasterError::InvalidDimensionFormat)
    }
}

// gross estimation winsize for windows..
#[cfg(windows)]
fn get_size_windows() -> Option<(u16, u16)> {
    use windows::Win32::UI::WindowsAndMessaging::{
        AdjustWindowRect, GWL_STYLE, GetWindowLongW, WINDOW_STYLE,
    };
    use windows::Win32::{
        Foundation::{HWND, RECT},
        UI::WindowsAndMessaging::{GetClientRect, GetForegroundWindow},
    };

    let foreground_window: HWND = unsafe { GetForegroundWindow() };
    if foreground_window.is_invalid() {
        return None;
    }

    let mut client_rect = RECT::default();
    unsafe { GetClientRect(foreground_window, &mut client_rect) }.ok()?;

    let style = unsafe { GetWindowLongW(foreground_window, GWL_STYLE) };
    let mut frame_rect = RECT {
        left: 0,
        right: 0,
        bottom: 0,
        top: 0,
    };
    unsafe {
        let _ = AdjustWindowRect(&mut frame_rect, WINDOW_STYLE(style as u32), false);
    }
    let frame_width = frame_rect.right - frame_rect.left;
    let frame_height = frame_rect.bottom - frame_rect.top;

    let width = (client_rect.right - client_rect.left - frame_width) as u16;
    let height = (client_rect.bottom - client_rect.top - frame_height) as u16;

    Some((width, height))
}

/// Snapshot of terminal environment variables (TERM, TERM_PROGRAM, TMUX, etc).
///
/// Used to detect which image protocol the terminal supports.
#[derive(Clone)]
pub struct EnvIdentifiers {
    pub data: HashMap<String, String>,
    pub is_kitty: bool,
    pub is_sixel: bool,
    pub bg: Option<(u8, u8, u8)>,
}

impl Default for EnvIdentifiers {
    fn default() -> Self {
        Self::with_probe(true)
    }
}

impl EnvIdentifiers {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_probe(probe: bool) -> Self {
        let keys = vec![
            "TERM",
            "TERM_PROGRAM",
            "LC_TERMINAL",
            "VIM_TERMINAL",
            "KITTY_WINDOW_ID",
            "KONSOLE_VERSION",
            "WT_PROFILE_ID",
            "TMUX",
        ];
        let mut result = HashMap::new();

        for &key in &keys {
            if let Ok(value) = env::var(key) {
                result.insert(key.to_string(), value.to_lowercase());
            }
        }

        result.insert("OS".to_string(), env::consts::OS.to_string());

        let mut env = EnvIdentifiers {
            data: result,
            is_kitty: false,
            is_sixel: false,
            bg: None,
        };
        let is_tmux = env.is_tmux();
        if is_tmux {
            crate::set_tmux_passthrough(true);
        }
        let is_kitty_env = crate::kitty_encoder::is_kitty_capable(&env).is_some();
        let (is_kitty, is_sixel, bg) = if probe {
            probe_graphics_caps(is_tmux, is_kitty_env).unwrap_or((is_kitty_env, false, None))
        } else {
            (is_kitty_env, false, None)
        };
        env.is_kitty = is_kitty;
        env.is_sixel = is_sixel;
        env.bg = bg;
        env.check_tmux_term();
        env
    }

    pub fn check_tmux_term(&mut self) {
        if self.is_tmux() {
            let (term_type, term_name) = get_tmux_terminal_name().unwrap_or_default();
            self.data
                .insert("TMUX_ORIGINAL_TERM".into(), term_name.to_lowercase());
            self.data
                .insert("TMUX_ORIGINAL_SPEC".into(), term_type.to_lowercase());
        }
    }

    pub fn has_key(&self, key: &str) -> bool {
        self.data.contains_key(key)
    }

    pub fn contains(&self, key: &str, substr: &str) -> bool {
        if self.has_key(key) {
            return self.data.get(key).is_some_and(|f| f.contains(substr));
        }
        false
    }

    pub fn term_contains(&self, term: &str) -> bool {
        [
            "TERM_PROGRAM",
            "TERM",
            "LC_TERMINAL",
            "TMUX_ORIGINAL_TERM",
            "TMUX_ORIGINAL_SPEC",
        ]
        .iter()
        .any(|key| self.contains(key, term))
    }

    pub fn is_tmux(&self) -> bool {
        self.term_contains("tmux") || self.has_key("TMUX")
    }
}

/// Scrolls the terminal down by `height` lines and moves the cursor back up,
/// so there's room to draw content below without overwriting existing text.
///
/// ```
/// use rasteroid::term_misc::ensure_space;
///
/// let mut buf = Vec::new();
/// ensure_space(&mut buf, 3).unwrap();
/// assert_eq!(buf, b"\n\n\n\x1B[3A");
/// ```
pub fn ensure_space(out: &mut impl Write, height: u16) -> Result<(), RasterError> {
    write!(out, "{}", "\n".repeat(height as usize))?;
    write!(out, "\x1B[{height}A")?;
    Ok(())
}

/// Registers handlers for SIGINT, SIGTERM (and SIGHUP/SIGQUIT on unix, SIGBREAK on windows).
/// Returns a bool that flips to `true` when any of those signals fire.
pub fn setup_signal_handler() -> Arc<AtomicBool> {
    let shutdown = Arc::new(AtomicBool::new(false));

    // Register signal handlers
    flag::register(SIGINT, Arc::clone(&shutdown)).unwrap();
    flag::register(SIGTERM, Arc::clone(&shutdown)).unwrap();
    #[cfg(windows)]
    {
        flag::register(SIGBREAK, Arc::clone(&shutdown)).unwrap();
    }
    #[cfg(unix)]
    {
        flag::register(SIGHUP, Arc::clone(&shutdown)).unwrap();
        flag::register(SIGQUIT, Arc::clone(&shutdown)).unwrap();
    }

    shutdown
}

fn is_ssh() -> bool {
    env::var_os("SSH_CONNECTION").is_some()
        || env::var_os("SSH_TTY").is_some()
        || env::var_os("SSH_CLIENT").is_some()
}

#[cfg(unix)]
#[allow(clippy::type_complexity)]
fn probe_graphics_caps(
    is_tmux: bool,
    skip_kitty_query: bool,
) -> std::io::Result<(bool, bool, Option<(u8, u8, u8)>)> {
    use std::fs::OpenOptions;
    use std::io::{Read, Write};
    use std::os::fd::AsRawFd;
    use std::time::{Duration, Instant};

    let mut tty = OpenOptions::new().read(true).write(true).open("/dev/tty")?;
    let fd = tty.as_raw_fd();

    let old = unsafe {
        // touching the tty from a background process group raises SIGTTOU/SIGTTIN and stops us
        if libc::tcgetpgrp(fd) != libc::getpgrp() {
            return Err(std::io::Error::other("not in the foreground process group"));
        }

        // lock on the tty, having 2 mcats probing at the same time will make both stuck
        libc::flock(fd, libc::LOCK_EX);
        let mut o: libc::termios = std::mem::zeroed();
        if libc::tcgetattr(fd, &mut o) != 0 {
            return Err(std::io::Error::last_os_error());
        }
        let mut raw = o;
        // disable only canon and echo mode
        raw.c_lflag &= !(libc::ICANON | libc::ECHO | libc::ISIG);
        // stop buffering, might be default for most anyways, just in case..
        raw.c_cc[libc::VMIN] = 1;
        raw.c_cc[libc::VTIME] = 0;
        if libc::tcsetattr(fd, libc::TCSANOW, &raw) != 0 {
            return Err(std::io::Error::last_os_error());
        }
        o
    };

    #[allow(clippy::type_complexity)]
    let result = (|| -> std::io::Result<(bool, bool, Option<(u8, u8, u8)>)> {
        let kitty: &[u8] = if is_tmux {
            b"\x1bPtmux;\x1b\x1b_Gi=31,s=1,v=1,a=q,t=d,f=24;AAAA\x1b\x1b\\\x1b\\"
        } else {
            b"\x1b_Gi=31,s=1,v=1,a=q,t=d,f=24;AAAA\x1b\\"
        };
        let bg: &[u8] = if is_tmux {
            b"\x1bPtmux;\x1b\x1b]11;?\x1b\x1b\\\x1b\\"
        } else {
            b"\x1b]11;?\x1b\\"
        };
        let da1: &[u8] = if is_tmux {
            b"\x1bPtmux;\x1b\x1b[c\x1b\\"
        } else {
            b"\x1b[c"
        };

        let mut query: Vec<u8> = Vec::new();
        if !skip_kitty_query {
            query.extend_from_slice(kitty);
        }
        query.extend_from_slice(bg);
        query.extend_from_slice(da1);
        tty.write_all(&query)?;
        tty.flush()?;

        let mut buf = Vec::with_capacity(256);
        let timeout_ms = if is_ssh() { 1000 } else { 250 };
        let deadline = Instant::now() + Duration::from_millis(timeout_ms);
        let mut chunk = [0u8; 128];
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            // macOS poll(2) does not support tty devices, so wait with select(2) instead
            let mut tv = libc::timeval {
                tv_sec: left.as_secs() as _,
                tv_usec: left.subsec_micros() as _,
            };
            let ready = unsafe {
                let mut fds: libc::fd_set = std::mem::zeroed();
                libc::FD_ZERO(&mut fds);
                libc::FD_SET(fd, &mut fds);
                libc::select(
                    fd + 1,
                    &mut fds,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    &mut tv,
                ) > 0
                    && libc::FD_ISSET(fd, &fds)
            };
            if !ready {
                break;
            }
            let n = tty.read(&mut chunk)?;
            if n == 0 {
                break;
            }
            buf.extend_from_slice(&chunk[..n]);
            if buf
                .windows(3)
                .position(|w| w == b"\x1b[?")
                .is_some_and(|s| buf[s..].contains(&b'c'))
            {
                break;
            }
        }

        let kitty = skip_kitty_query || buf.windows(10).any(|w| w == b"\x1b_Gi=31;OK");
        let sixel = buf
            .windows(3)
            .position(|w| w == b"\x1b[?")
            .map(|s| &buf[s + 3..])
            .and_then(|r| r.iter().position(|&b| b == b'c').map(|e| &r[..e]))
            .map(|p| p.split(|&b| b == b';').any(|x| x == b"4"))
            .unwrap_or(false);

        let bg = buf
            .windows(9)
            .position(|w| w == b"\x1b]11;rgb:")
            .map(|s| &buf[s + 9..])
            .and_then(|r| {
                let end = r.iter().position(|&b| b == 0x07 || b == 0x1b)?;
                let ch: Vec<u8> = std::str::from_utf8(&r[..end])
                    .ok()?
                    .split('/')
                    .filter_map(|c| {
                        let v = u32::from_str_radix(c, 16).ok()? as f64;
                        let max = 16f64.powi(c.len() as i32) - 1.0;
                        Some((v / max * 255.0).round() as u8)
                    })
                    .collect();
                (ch.len() == 3).then(|| (ch[0], ch[1], ch[2]))
            });

        Ok((kitty, sixel, bg))
    })();

    unsafe {
        libc::tcsetattr(fd, libc::TCSAFLUSH, &old);
    }
    result
}

#[cfg(windows)]
#[allow(clippy::type_complexity)]
fn probe_graphics_caps(
    _is_tmux: bool,
    _skip_kitty_query: bool,
) -> std::io::Result<(bool, bool, Option<(u8, u8, u8)>)> {
    // can't really test on windows, also might just not be really supported on windows anyways..
    Ok((false, false, None))
}
