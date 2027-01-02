//! Video playback in the terminal, with sound.
//!
//! Needs libmpv to be installed, it's looked up when a video is opened.

use std::{
    ffi::{CString, OsStr},
    io::Write,
    sync::atomic::Ordering,
    thread,
    time::{Duration, Instant},
};

use image::DynamicImage;

use crate::{
    RasterEncoder, VideoFrame, ascii_encoder,
    error::RasterError,
    image_extended::calc_fit,
    iterm_encoder, kitty_encoder,
    mpv::{self, Mpv, ObservedProperty},
    sixel_encoder,
    term_misc::{SizeDirection, Wininfo, ensure_space, setup_signal_handler},
};

const BEGIN_SYNCHRONIZED_UPDATE: &str = "\x1b[?2026h";
const END_SYNCHRONIZED_UPDATE: &str = "\x1b[?2026l";
const STRING_TERMINATOR: &str = "\x1b\\";
const RESTORE_CURSOR: &str = "\x1b[u";
const FRAME_POLL_INTERVAL: Duration = Duration::from_millis(4);
const MISSED_FRAME_TIMEOUT: Duration = Duration::from_secs(1);

/// Returns `true` if libmpv is installed, and videos can be played.
pub fn is_mpv_installed() -> bool {
    mpv::is_installed()
}

/// Plays a video in the terminal.
///
/// The video starts playing with sound once it's opened, and loops when it ends.
///
/// Use [`VideoPlayer::play_inline`] to play it like an image in the normal terminal output, or
/// call [`VideoPlayer::draw_new_frame`] from your own event loop to build an interactive player.
///
/// ```no_run
/// use std::{io::stdout, thread::sleep, time::Duration};
/// use rasteroid::{RasterEncoder, video_player::VideoPlayer};
/// use rasteroid::term_misc::{EnvIdentifiers, Wininfo};
///
/// let env = EnvIdentifiers::new();
/// let wininfo = Wininfo::new(None, None, None, None, &env)?;
/// let encoder = RasterEncoder::auto_detect(&env);
/// let mut out = stdout();
///
/// let mut player =
///     VideoPlayer::open("video.mp4", encoder, &wininfo, Some("80%"), Some("80%"))?;
/// player.seek_by(10.0)?;
/// loop {
///     // handle your keys here
///     player.draw_new_frame(&mut out, None, Some((1, 1)))?;
///     sleep(Duration::from_millis(10));
/// }
/// # Ok::<(), rasteroid::error::RasterError>(())
/// ```
pub struct VideoPlayer {
    mpv: Mpv,
    encoder: RasterEncoder,
    wininfo: Wininfo,
    frame_size: (u32, u32),
    paused: bool,
    muted: bool,
    needs_redraw: bool,
    kitty_image_id: Option<u32>,
}

impl VideoPlayer {
    /// Opens a video file or a url, and starts playing it.
    ///
    /// `width` and `height` are the box the video is fitted into, in the same format as
    /// [`InlineImage::resize_plus`](crate::image_extended::InlineImage::resize_plus).
    ///
    /// # Errors
    /// * [`RasterError::MpvNotFound`] - libmpv isn't installed
    /// * [`RasterError::MpvUnsupported`] - static musl builds can't load libmpv
    /// * [`RasterError::EmptyVideo`] - the file has no video in it
    /// * [`RasterError::MpvError`] - mpv couldn't open the file
    pub fn open(
        source: impl AsRef<OsStr>,
        encoder: RasterEncoder,
        wininfo: &Wininfo,
        width: Option<&str>,
        height: Option<&str>,
    ) -> Result<Self, RasterError> {
        let mpv = Mpv::open(source.as_ref(), &[(c"loop-file", c"inf")])?;

        let mut player = Self {
            mpv,
            encoder,
            wininfo: wininfo.clone(),
            frame_size: (0, 0),
            paused: false,
            muted: false,
            needs_redraw: true,
            kitty_image_id: None,
        };
        player.resize(wininfo, width, height)?;
        Ok(player)
    }

    /// Fits the video into a new box, for when the terminal size changes.
    ///
    /// The next [`VideoPlayer::draw_new_frame`] draws it in the new size.
    pub fn resize(
        &mut self,
        wininfo: &Wininfo,
        width: Option<&str>,
        height: Option<&str>,
    ) -> Result<(), RasterError> {
        let is_ascii = self.encoder == RasterEncoder::Ascii;
        self.frame_size = fit_video_into_box(&self.mpv, wininfo, width, height, is_ascii)?;
        self.wininfo = wininfo.clone();
        self.needs_redraw = true;
        Ok(())
    }

    /// The `(columns, rows)` the video takes in the terminal.
    pub fn size_in_cells(&self) -> Result<(u16, u16), RasterError> {
        let (width, height) = self.frame_size;
        if self.encoder == RasterEncoder::Ascii {
            return Ok((width as u16, height.div_ceil(2) as u16));
        }
        let columns = self
            .wininfo
            .dim_to_cells(&format!("{width}px"), SizeDirection::Width)?;
        let rows = self
            .wininfo
            .dim_to_cells(&format!("{height}px"), SizeDirection::Height)?;
        Ok((columns as u16, rows as u16))
    }

    /// Pauses or resumes the video.
    pub fn set_paused(&mut self, paused: bool) -> Result<(), RasterError> {
        self.mpv.set_flag_property(c"pause", paused)?;
        self.paused = paused;
        Ok(())
    }

    /// Returns `true` if the video is paused.
    pub fn is_paused(&self) -> bool {
        self.paused
    }

    /// Turns the sound off or back on.
    pub fn set_muted(&mut self, muted: bool) -> Result<(), RasterError> {
        self.mpv.set_flag_property(c"mute", muted)?;
        self.muted = muted;
        Ok(())
    }

    /// Returns `true` if the sound is off.
    pub fn is_muted(&self) -> bool {
        self.muted
    }

    /// Moves `seconds` forward, or backward when negative.
    pub fn seek_by(&mut self, seconds: f64) -> Result<(), RasterError> {
        let seconds =
            CString::new(seconds.to_string()).map_err(|e| RasterError::MpvError(e.to_string()))?;
        self.mpv
            .send_command(&[c"seek", &seconds, c"relative+exact"])
    }

    /// The current position in the video, as of the last [`VideoPlayer::draw_new_frame`] call.
    pub fn position(&self) -> Option<Duration> {
        let seconds = self.mpv.observed_value(ObservedProperty::Position)?;
        Duration::try_from_secs_f64(seconds.max(0.0)).ok()
    }

    /// The length of the video, or `None` if it isn't known. In a live stream it can keep growing.
    pub fn duration(&self) -> Option<Duration> {
        let seconds = self.mpv.observed_value(ObservedProperty::Duration)?;
        Duration::try_from_secs_f64(seconds).ok()
    }

    /// Draws the current frame if it wasn't drawn yet. Returns `false` if there was nothing new.
    ///
    /// Call it often, at least once per video frame. It also draws the new frame after seeking
    /// while paused.
    ///
    /// It doesn't start a synchronized update, wrap the call in one to avoid tearing.
    ///
    /// `offset` and `print_at` work the same as in
    /// [`Encoder::encode_image`](crate::Encoder::encode_image).
    pub fn draw_new_frame(
        &mut self,
        out: &mut impl Write,
        offset: Option<u16>,
        print_at: Option<(u16, u16)>,
    ) -> Result<bool, RasterError> {
        self.mpv.read_pending_events();
        if !self.mpv.has_new_frame() && !self.needs_redraw {
            return Ok(false);
        }
        self.redraw(out, offset, print_at)?;
        Ok(true)
    }

    /// Draws the current frame even if it was already drawn, for when the screen was cleared.
    pub fn redraw(
        &mut self,
        out: &mut impl Write,
        offset: Option<u16>,
        print_at: Option<(u16, u16)>,
    ) -> Result<(), RasterError> {
        let (width, height) = self.frame_size;
        let frame = DynamicImage::ImageRgb8(self.mpv.render_to_rgb(width, height)?);
        let wininfo = &self.wininfo;

        let mut buf = Vec::new();
        match self.encoder {
            RasterEncoder::Kitty {
                unicode_placeholder_ext,
                ..
            } => {
                let id = rand::random::<u32>();
                kitty_encoder::encode_image(
                    &frame,
                    &mut buf,
                    offset,
                    print_at,
                    wininfo,
                    unicode_placeholder_ext,
                    Some(id),
                )?;
                if let Some(previous) = self.kitty_image_id.replace(id) {
                    kitty_encoder::delete_image(&mut buf, previous, wininfo)?;
                }
            }
            RasterEncoder::Iterm => {
                iterm_encoder::encode_image(&frame, &mut buf, offset, print_at, wininfo)?
            }
            RasterEncoder::Sixel => {
                sixel_encoder::encode_image(&frame, &mut buf, offset, print_at, wininfo)?
            }
            RasterEncoder::Ascii => {
                ascii_encoder::encode_image(&frame, &mut buf, offset, print_at)?
            }
        }
        out.write_all(&buf)?;
        out.flush()?;
        self.needs_redraw = false;
        Ok(())
    }

    /// Plays the video at the cursor until the process is interrupted, e.g. with `Ctrl+C`.
    ///
    /// The last frame stays on the screen, with the cursor below it.
    ///
    /// ```no_run
    /// use std::io::stdout;
    /// use rasteroid::{RasterEncoder, video_player::VideoPlayer};
    /// use rasteroid::term_misc::{EnvIdentifiers, Wininfo};
    ///
    /// let env = EnvIdentifiers::new();
    /// let wininfo = Wininfo::new(None, None, None, None, &env)?;
    /// let encoder = RasterEncoder::auto_detect(&env);
    ///
    /// let mut player = VideoPlayer::open("video.mp4", encoder, &wininfo, Some("80%"), None)?;
    /// let (columns, _) = player.size_in_cells()?;
    /// player.play_inline(&mut stdout(), Some(wininfo.center_offset(columns, true)))?;
    /// # Ok::<(), rasteroid::error::RasterError>(())
    /// ```
    pub fn play_inline(
        &mut self,
        out: &mut impl Write,
        offset: Option<u16>,
    ) -> Result<(), RasterError> {
        let shutdown = setup_signal_handler();
        let (_, rows) = self.size_in_cells()?;

        ensure_space(out, rows)?;
        write!(out, "\x1b[s")?;
        while !shutdown.load(Ordering::SeqCst) {
            let mut frame = Vec::new();
            if !self.draw_new_frame(&mut frame, offset, None)? {
                thread::sleep(FRAME_POLL_INTERVAL);
                continue;
            }
            write!(out, "{BEGIN_SYNCHRONIZED_UPDATE}{RESTORE_CURSOR}")?;
            out.write_all(&frame)?;
            write!(out, "{END_SYNCHRONIZED_UPDATE}")?;
            out.flush()?;
        }

        // replace the interrupted frame
        write!(out, "{STRING_TERMINATOR}{RESTORE_CURSOR}")?;
        if let Some(id) = self.kitty_image_id.take() {
            kitty_encoder::delete_image(out, id, &self.wininfo)?;
        }
        self.redraw(out, offset, None)?;
        write!(
            out,
            "{END_SYNCHRONIZED_UPDATE}{RESTORE_CURSOR}\x1b[{rows}B\r"
        )?;
        out.flush()?;
        Ok(())
    }
}

/// The frames of a video, from start to end.
///
/// They are read as fast as possible and without sound. To watch a video use [`VideoPlayer`],
/// this is for [`kitty_encoder::encode_animation`].
pub struct VideoFrames {
    mpv: Mpv,
    frame_size: (u32, u32),
    last_position: Option<f64>,
}

impl VideoFrames {
    /// Opens a video file or a url, to read its frames.
    ///
    /// Takes the same `width` and `height` as [`VideoPlayer::open`], and returns the same errors.
    pub fn open(
        source: impl AsRef<OsStr>,
        wininfo: &Wininfo,
        width: Option<&str>,
        height: Option<&str>,
    ) -> Result<Self, RasterError> {
        let mpv = Mpv::open(
            source.as_ref(),
            &[
                (c"pause", c"yes"),
                (c"untimed", c"yes"),
                (c"framedrop", c"no"),
                (c"keep-open", c"yes"),
                (c"aid", c"no"),
            ],
        )?;
        let frame_size = fit_video_into_box(&mpv, wininfo, width, height, false)?;
        Ok(Self {
            mpv,
            frame_size,
            last_position: None,
        })
    }

    /// The `(width, height)` of the frames.
    pub fn size_in_pixels(&self) -> (u32, u32) {
        self.frame_size
    }
}

impl Iterator for VideoFrames {
    type Item = VideoFrame;

    fn next(&mut self) -> Option<VideoFrame> {
        let (width, height) = self.frame_size;
        let waiting_since = Instant::now();
        let mut frame = None;
        if self.last_position.is_none() {
            frame = Some(self.mpv.render_to_rgb(width, height).ok()?);
        } else {
            self.mpv.send_command(&[c"frame-step"]).ok()?;
        }

        loop {
            let missed_frame = frame.is_none() && waiting_since.elapsed() > MISSED_FRAME_TIMEOUT;
            let has_new_frame = self.mpv.has_new_frame();
            let is_repaint = has_new_frame && self.mpv.is_new_frame_a_repaint();
            if has_new_frame || missed_frame {
                let rendered = self.mpv.render_to_rgb(width, height).ok()?;
                frame = if is_repaint { frame } else { Some(rendered) };
            }
            self.mpv.wait_for_event();

            let position = self.mpv.observed_value(ObservedProperty::Position);
            if position > self.last_position && frame.is_some() {
                self.last_position = position;
                return Some((DynamicImage::ImageRgb8(frame?), position? as f32));
            }
            if self.mpv.has_ended() {
                return None;
            }
        }
    }
}

fn fit_video_into_box(
    mpv: &Mpv,
    wininfo: &Wininfo,
    width: Option<&str>,
    height: Option<&str>,
    is_ascii: bool,
) -> Result<(u32, u32), RasterError> {
    let (video_width, video_height) = mpv.video_size().ok_or(RasterError::EmptyVideo)?;
    let (max_width, max_height) =
        wininfo.resolve_dims((video_width, video_height), width, height, is_ascii)?;
    let (width, height) = calc_fit(video_width, video_height, max_width, max_height);
    Ok((width.max(1), height.max(1)))
}
