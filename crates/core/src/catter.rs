use anyhow::{Context, Result};
use crossterm::{
    terminal::{disable_raw_mode, enable_raw_mode},
    tty::IsTty,
};
use rasteroid::{Encoder, RasterEncoder, image_extended::InlineImage, term_misc};
use rayon::iter::{IntoParallelIterator, ParallelIterator};
use std::{
    io::{Cursor, Write, stdout},
    process::{Command, Stdio},
};

use tracing::{info, warn};

use crate::{
    config::{ColorMode, McatConfig, OutputFormat},
    grid::{Grid, GridLayout},
    image_store::ImageStore,
    image_viewer::{
        GRID_KEYS, IMAGE_KEYS, ViewerState, clear_screen, draw_frame, run_interactive_viewer,
        show_broken, show_help_popup, show_status_bar,
    },
    markdown_viewer,
    mcat_file::{McatFile, McatKind},
    report_failure,
};

/// returns true if any input was left out
pub fn cat(files: Vec<McatFile>, out: &mut impl Write, config: &McatConfig) -> Result<bool> {
    let mut failed = false;
    let mf = files
        .first()
        .context("this is likely a bug, mcat cat command was passed with 0 files")?;
    let encoder = config
        .encoder
        .context("this is likely a bug, encoder wasn't set at the cat command")?;
    let wininfo = config
        .wininfo
        .as_ref()
        .context("this is likely a bug, wininfo isn't set when inlining a video")?;
    let is_tty = stdout().is_tty();

    // if we don't have tty to print to, nor the user asked for a special format, we just merge the content like a
    // normal cat command
    if !config.renders() {
        for f in &files {
            out.write_all(&f.bytes)?;
        }
        return Ok(failed);
    }

    // interactive mode
    if config
        .output
        .as_ref()
        .map(|v| v == &OutputFormat::Interactive)
        .unwrap_or(false)
    {
        let result = ImageStore::new(&files, config);
        let Some(images) = or_report(config, mf, result) else {
            return Ok(true);
        };
        return interact_with_image(images, config, out);
    }

    let mcat_file = if files.len() > 1 {
        if config.output.as_ref() == Some(&OutputFormat::Image) {
            anyhow::bail!("Cannot turn multiple files into an image.")
        };
        if files.iter().any(|v| v.kind == McatKind::Video) {
            anyhow::bail!("Cannot view multiple files if 1 of them is a video.")
        }

        // turns things that cannot be represented to images.
        let results: Vec<_> = files
            .into_par_iter()
            .map(|v| {
                let name = v.name();
                let input = v
                    .into_markdown_friendly(config)
                    .and_then(|v| v.to_markdown_input(config.inline_images_in_md));
                (name, input)
            })
            .collect();
        let (inputs, skipped) = skip_failed(config, results);
        failed |= skipped;
        let (md, errors) = markdownify::convert_files(inputs)?;
        failed |= !errors.is_empty();
        for (name, e) in errors {
            report_failure(config, name, e);
        }
        if md.is_empty() {
            return Ok(failed);
        }
        &McatFile::from_bytes(md.into_bytes(), None, Some("md".to_owned()), None, true)?
    } else {
        mf
    };

    // force certain things to be inline.
    let output = match config.output.clone() {
        Some(v) => Some(v),
        None => mcat_file
            .is_more_readable_inline(encoder)
            .then_some(OutputFormat::Inline),
    };

    // converting
    match output {
        Some(OutputFormat::Html) => {
            let result = mcat_file.to_html(&config.theme, config.inline_images_in_md);
            let Some(html) = or_report(config, mcat_file, result) else {
                return Ok(true);
            };
            out.write_all(html.as_bytes())?
        }
        Some(OutputFormat::Md) => {
            let result = mcat_file
                .to_markdown_input(config.inline_images_in_md)
                .and_then(|input| Ok(input.convert()?));
            let Some(md) = or_report(config, mcat_file, result) else {
                return Ok(true);
            };
            out.write_all(md.as_bytes())?
        }
        Some(OutputFormat::Image) => {
            let result = mcat_file.to_image(config, false, false);
            let Some(img) = or_report(config, mcat_file, result) else {
                return Ok(true);
            };
            let mut buf = Vec::new();
            img.write_to(&mut Cursor::new(&mut buf), image::ImageFormat::Png)?;
            out.write_all(&buf)?;
        }
        Some(OutputFormat::Inline) => {
            let is_ascii = config
                .encoder
                .map(|v| v == RasterEncoder::Ascii)
                .unwrap_or(false);
            if mcat_file.is_animated() {
                let result = mcat_file.to_frames(encoder);
                let Some((mut frames, mut width, _)) = or_report(config, mcat_file, result) else {
                    return Ok(true);
                };
                // frames don't give width according to the encoder
                if is_ascii {
                    width = wininfo
                        .dim_to_cells(&format!("{width}px"), term_misc::SizeDirection::Width)?;
                }
                let offset = wininfo.center_offset(width as u16, is_ascii);
                let offset = if config.no_center { None } else { Some(offset) };
                encoder.encode_frames(&mut frames, out, wininfo, offset, None)?;
            } else {
                let result = mcat_file.to_image(config, false, true);
                let Some(img) = or_report(config, mcat_file, result) else {
                    return Ok(true);
                };
                let offset = wininfo.center_offset(img.width() as u16, is_ascii);
                let offset = if config.no_center { None } else { Some(offset) };
                encoder.encode_image(&img, out, wininfo, offset, None)?;
            }
        }
        Some(OutputFormat::Interactive) => unreachable!(),
        None => {
            let result = mcat_file
                .to_markdown_input(config.inline_images_in_md)
                .and_then(|input| Ok(input.convert()?));
            let Some(md) = or_report(config, mcat_file, result) else {
                return Ok(true);
            };

            let use_color = match config.color {
                ColorMode::Never => false,
                ColorMode::Always => true,
                ColorMode::Auto => is_tty,
            };
            let content = match use_color {
                true => {
                    markdown_viewer::md_to_ansi(&md, config.clone(), mcat_file.path.as_deref())?
                }
                false => md,
            };

            let use_pager = match config.paging {
                crate::config::PagingMode::Never => false,
                crate::config::PagingMode::Always => true,
                crate::config::PagingMode::Auto => {
                    is_tty && content.lines().count() > wininfo.sc_height as usize
                }
            };

            if use_pager {
                if let Some(pager) = Pager::new(&config.pager) {
                    info!(pager = %config.pager, "using pager");
                    if pager.page(&content).is_err() {
                        warn!(pager = %config.pager, "pager failed, writing directly");
                        out.write_all(content.as_bytes())?;
                    }
                } else {
                    warn!(pager = %config.pager, "pager not found, writing directly");
                    out.write_all(content.as_bytes())?;
                }
            } else {
                out.write_all(content.as_bytes())?;
            }
        }
    }

    Ok(failed)
}

/// reports the inputs that failed, and returns the rest along with whether any was skipped
fn skip_failed<T>(config: &McatConfig, results: Vec<(String, Result<T>)>) -> (Vec<T>, bool) {
    let total = results.len();
    let kept: Vec<T> = results
        .into_iter()
        .filter_map(|(name, result)| result.map_err(|e| report_failure(config, name, e)).ok())
        .collect();
    let skipped = kept.len() < total;

    (kept, skipped)
}

/// reports the error if the file couldn't be converted
fn or_report<T>(config: &McatConfig, file: &McatFile, result: Result<T>) -> Option<T> {
    result
        .map_err(|e| report_failure(config, file.name(), e))
        .ok()
}

/// returns true if any of the images couldn't be decoded
fn interact_with_image(
    images: ImageStore,
    opts: &McatConfig,
    out: &mut impl Write,
) -> Result<bool> {
    if images.len() == 0 {
        anyhow::bail!("Most likely a bug - interact_with_image received 0 paths");
    }
    let wininfo = opts
        .wininfo
        .as_ref()
        .context("this is likely a bug, wininfo isn't set at interact_with_image")?;
    let encoder = opts
        .encoder
        .as_ref()
        .context("this is likely a bug encoder wasn't set at interact_with_image")?;

    let mut img = images.view(0);
    let container_width = wininfo.spx_width as u32;
    let container_height = wininfo.spx_height as u32;
    let image_width = img.width();
    let image_height = img.height();

    let resize_for_ascii = encoder == &RasterEncoder::Ascii;

    let height = wininfo.sc_height - 3;
    let should_disable_raw_mode = match encoder {
        RasterEncoder::Kitty {
            unicode_placeholder_ext,
            ..
        } => wininfo.is_tmux && *unicode_placeholder_ext,
        RasterEncoder::Ascii => true,
        RasterEncoder::Iterm | RasterEncoder::Sixel => false,
    };

    let mut current_index = 0;
    let max_images = images.len();
    let layout = GridLayout::new(opts.grid, wininfo);
    let mut grid = Grid::new(layout);

    std::thread::scope(|scope| {
        let result = run_interactive_viewer(
            container_width,
            container_height,
            image_width,
            image_height,
            max_images,
            layout,
            |vp, state| {
                let ViewerState {
                    current_image,
                    scale,
                    help_open,
                    grid_cursor,
                } = state;
                if help_open {
                    grid.invalidate();
                    let keys = if grid_cursor.is_some() {
                        GRID_KEYS
                    } else {
                        IMAGE_KEYS
                    };
                    let mut buf = Vec::new();
                    show_help_popup(&mut buf, wininfo.sc_width, wininfo.sc_height, keys).ok()?;
                    draw_frame(out, buf).ok()?;
                    return Some(());
                }
                if let Some(cursor) = grid_cursor {
                    grid.draw(out, &images, cursor, encoder, wininfo).ok()?;
                    grid.prefetch(scope, &images, cursor, *encoder, wininfo);
                    return Some(());
                }
                grid.invalidate();
                if current_image != current_index {
                    current_index = current_image;
                    img = images.view(current_image);
                    let width = img.width();
                    let height = img.height();
                    vp.update_image_size(width, height);
                }

                if images.error(current_image).is_some() {
                    let size = (wininfo.sc_width * 3 / 5, (height * 3 / 5).max(1));
                    let position = ((wininfo.sc_width - size.0) / 2, (height - size.1) / 2);
                    let mut buf = Vec::new();
                    show_broken(&mut buf, position, size).ok()?;
                    show_status_bar(
                        &mut buf,
                        wininfo.sc_width,
                        wininfo.sc_height,
                        &images.name(current_image),
                        images.error(current_image).as_deref(),
                        current_image,
                        max_images,
                        None,
                    )
                    .ok()?;
                    draw_frame(out, buf).ok()?;
                    return Some(());
                }

                let new_img = vp.apply_to_image(&img);
                let scale = scale.clamp(0.1, 1.0);
                let pct = (80.0 * scale).round().max(1.0) as u32;
                let h = ((height as f32) * scale).round().max(1.0) as u32;
                let img = new_img
                    .resize_plus(
                        wininfo,
                        Some(&format!("{pct}%")),
                        Some(&format!("{h}c")),
                        resize_for_ascii,
                        false,
                    )
                    .ok()?;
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
                    disable_raw_mode().ok()?;
                }

                let mut buf = Vec::new();
                buf.write_all("\n".repeat(v_pad as usize).as_bytes()).ok()?;
                encoder
                    .encode_image(
                        &img,
                        &mut buf,
                        wininfo,
                        if opts.no_center { None } else { Some(center) },
                        None,
                    )
                    .ok()?;

                // the zoom only shows once it was changed
                let zoom = if scale < 1.0 {
                    Some(format!("{scale:.1}"))
                } else {
                    (vp.zoom() > 1).then(|| vp.zoom().to_string())
                };
                show_status_bar(
                    &mut buf,
                    wininfo.sc_width,
                    wininfo.sc_height,
                    &images.name(current_image),
                    None,
                    current_image,
                    max_images,
                    zoom,
                )
                .ok()?;
                draw_frame(out, buf).ok()?;
                if should_disable_raw_mode {
                    enable_raw_mode().ok()?;
                }

                Some(())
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

pub struct Pager {
    command: String,
    args: Vec<String>,
}

impl Pager {
    pub fn command_and_args_from_string(full: &str) -> Option<(String, Vec<String>)> {
        let parts = shell_words::split(full).ok()?;
        let (cmd, args) = parts.split_first()?;
        Some((cmd.clone(), args.to_vec()))
    }
    pub fn new(def_command: &str) -> Option<Self> {
        let (command, args) = Pager::command_and_args_from_string(def_command)?;
        if which::which(&command).is_ok() {
            return Some(Self { command, args });
        }
        None
    }

    pub fn page(&self, content: &str) -> Result<()> {
        let mut child = Command::new(&self.command)
            .args(&self.args)
            .stdin(Stdio::piped())
            .spawn()?;

        if let Some(stdin) = child.stdin.as_mut() {
            // ignoring cuz the pipe will break when the user quits most likely
            let _ = stdin.write_all(content.as_bytes());
        }

        child.wait()?;

        Ok(())
    }
}
