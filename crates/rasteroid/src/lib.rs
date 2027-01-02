use std::{
    io::{self, Write},
    process::Command,
};

use image::DynamicImage;
use term_misc::{EnvIdentifiers, ensure_space};

use crate::{error::RasterError, term_misc::Wininfo};

pub mod ascii_encoder;
pub mod error;
pub mod image_extended;
pub mod iterm_encoder;
pub mod kitty_encoder;
mod mpv;
pub mod sixel_encoder;
pub mod term_misc;
pub mod video_player;

/// Writes images to a terminal using a specific graphics protocol.
pub trait Encoder {
    /// Returns `true` if this encoder's protocol is supported by the current terminal.
    fn is_capable(&self, env: &EnvIdentifiers) -> bool;
    /// Writes a single image to `out`.
    fn encode_image(
        &self,
        img: &DynamicImage,
        out: &mut impl Write,
        wininfo: &Wininfo,
        offset: Option<u16>,
        print_at: Option<(u16, u16)>,
    ) -> Result<(), RasterError>;
}

impl Encoder for RasterEncoder {
    fn is_capable(&self, env: &EnvIdentifiers) -> bool {
        match self {
            RasterEncoder::Kitty { .. } => kitty_encoder::is_kitty_capable(env).is_some(),
            RasterEncoder::Iterm => iterm_encoder::is_iterm_capable(env),
            RasterEncoder::Sixel => sixel_encoder::is_sixel_capable(env),
            RasterEncoder::Ascii => true,
        }
    }

    fn encode_image(
        &self,
        img: &DynamicImage,
        out: &mut impl Write,
        wininfo: &Wininfo,
        offset: Option<u16>,
        print_at: Option<(u16, u16)>,
    ) -> Result<(), RasterError> {
        let self_handle = match self {
            RasterEncoder::Iterm | RasterEncoder::Sixel => true,
            RasterEncoder::Kitty {
                unicode_placeholder_ext,
                ..
            } => !*unicode_placeholder_ext,
            RasterEncoder::Ascii => false,
        } && wininfo.is_tmux
            && !wininfo.needs_inline;
        let mut img_cells = 0;
        if self_handle {
            img_cells = wininfo.dim_to_cells(
                &format!("{}px", img.height()),
                term_misc::SizeDirection::Height,
            )?;
            ensure_space(out, img_cells as u16)?;
        }

        match self {
            RasterEncoder::Kitty {
                unicode_placeholder_ext,
                ..
            } => kitty_encoder::encode_image(
                img,
                out,
                offset,
                print_at,
                wininfo,
                *unicode_placeholder_ext,
                None,
            ),
            RasterEncoder::Iterm => {
                iterm_encoder::encode_image(img, out, offset, print_at, wininfo)
            }
            RasterEncoder::Sixel => {
                sixel_encoder::encode_image(img, out, offset, print_at, wininfo)
            }
            RasterEncoder::Ascii => ascii_encoder::encode_image(img, out, offset, print_at),
        }?;

        if self_handle {
            write!(out, "\x1B[{img_cells}B")?;
        }

        Ok(())
    }
}

/// Supported terminal image protocols.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum RasterEncoder {
    Kitty {
        animation_ext: bool,
        unicode_placeholder_ext: bool,
    },
    Iterm,
    Sixel,
    Ascii,
}
impl RasterEncoder {
    /// Picks the best protocol for the current terminal. Falls back to Ascii.
    pub fn auto_detect(env: &EnvIdentifiers) -> Self {
        let kitty = kitty_encoder::is_kitty_capable(env);
        let weak_kitty = env.is_tmux()
            && matches!(
                kitty,
                Some(Self::Kitty {
                    unicode_placeholder_ext: false,
                    ..
                })
            );

        // kitty, normal
        if let Some(k) = kitty
            && !weak_kitty
        {
            return k;
        }
        if iterm_encoder::is_iterm_capable(env) {
            return Self::Iterm;
        }
        if sixel_encoder::is_sixel_capable(env) {
            return Self::Sixel;
        }
        // kitty without unicode ext and in tmux
        // iterm and sixel seems to work better in this case
        if let Some(k) = kitty {
            return k;
        }
        Self::Ascii
    }
}

/// Toggles tmux's `allow-passthrough` setting so graphics escapes reach the outer terminal.
pub fn set_tmux_passthrough(enabled: bool) {
    let status = if enabled { "on" } else { "off" };
    let _ = Command::new("tmux")
        .args(["set", "-g", "allow-passthrough", status])
        .status();
}

fn get_tmux_terminal_name() -> Result<(String, String), io::Error> {
    let output = Command::new("tmux")
        .args([
            "display-message",
            "-p",
            "#{client_termtype}|||#{client_termname}",
        ])
        .output()?;

    let output_str = String::from_utf8_lossy(&output.stdout);
    let parts: Vec<&str> = output_str.trim().split("|||").collect();

    if parts.len() == 2 {
        Ok((parts[0].to_string(), parts[1].to_string()))
    } else {
        Err(io::Error::other("Failed to parse tmux output"))
    }
}

/// A video frame: the image and its timestamp in seconds.
pub type VideoFrame = (DynamicImage, f32);
