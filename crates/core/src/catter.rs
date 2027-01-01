use anyhow::{Context, Result};
use crossterm::tty::IsTty;
use image::DynamicImage;
use rasteroid::{Encoder, RasterEncoder, term_misc};
use rayon::iter::{IntoParallelIterator, ParallelIterator};
use std::{
    io::{Cursor, Write, stdout},
    process::{Command, Stdio},
};

use tracing::{Span, info, info_span, warn};

use crate::trace;
use crate::{
    config::{ColorMode, McatConfig, OutputFormat},
    interactive, markdown_viewer,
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
        return interactive::run_and_report_failed_files(&files, config, out);
    }

    let (mcat_file, merged_dirs) = if files.len() > 1 {
        if config.output.as_ref() == Some(&OutputFormat::Image) {
            anyhow::bail!("Cannot turn multiple files into an image.")
        };
        if files.iter().any(|v| v.kind == McatKind::Video) {
            anyhow::bail!("Cannot view multiple files if 1 of them is a video.")
        }

        let mut merged_dirs: Vec<_> = files
            .iter()
            .filter(|v| v.kind == McatKind::Markdown)
            .filter_map(|v| Some(v.path.as_deref()?.parent()?.to_path_buf()))
            .collect();
        merged_dirs.sort();
        merged_dirs.dedup();

        // turns things that cannot be represented to images.
        let section = trace::section!("merge files");
        let merging = Span::current();
        let results: Vec<_> = files
            .into_par_iter()
            .map(|v| {
                let name = v.name();
                let _file = info_span!(parent: &merging, "file", path = %name).entered();
                let input = v
                    .into_markdown_friendly(config)
                    .and_then(|v| v.to_markdown_input(config.inline_images_in_md));
                (name, input)
            })
            .collect();
        let (inputs, skipped) = skip_failed(config, results);
        failed |= skipped;

        let (md, errors) =
            info_span!("join markdown").in_scope(|| markdownify::convert_files(inputs))?;
        drop(section);

        failed |= !errors.is_empty();
        for (name, e) in errors {
            report_failure(config, name, e);
        }
        if md.is_empty() {
            return Ok(failed);
        }
        (
            &McatFile::from_bytes(md.into_bytes(), None, Some("md".to_owned()), None, true)?,
            merged_dirs,
        )
    } else {
        (mf, Vec::new())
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
            let result = info_span!("convert to html")
                .in_scope(|| mcat_file.to_html(&config.theme, config.inline_images_in_md));
            let Some(html) = or_report(config, mcat_file, result) else {
                return Ok(true);
            };
            out.write_all(html.as_bytes())?
        }
        Some(OutputFormat::Md) => {
            let result = {
                let _section = trace::section!("convert to markdown");
                mcat_file.to_markdown(config.inline_images_in_md)
            };
            let Some(md) = or_report(config, mcat_file, result) else {
                return Ok(true);
            };
            out.write_all(md.as_bytes())?
        }
        Some(OutputFormat::Image) => {
            let _section = trace::section!("render image");
            let result = mcat_file.to_image(config, false, false);
            let Some(img) = or_report(config, mcat_file, result) else {
                return Ok(true);
            };
            // png can't store floats
            let img = match img {
                img @ DynamicImage::ImageRgb32F(_) => img.to_rgb8().into(),
                img @ DynamicImage::ImageRgba32F(_) => img.to_rgba8().into(),
                img => img,
            };
            let mut buf = Vec::new();
            info_span!("encode image")
                .in_scope(|| img.write_to(&mut Cursor::new(&mut buf), image::ImageFormat::Png))?;
            out.write_all(&buf)?;
        }
        Some(OutputFormat::Inline) => {
            let is_ascii = config
                .encoder
                .map(|v| v == RasterEncoder::Ascii)
                .unwrap_or(false);
            if mcat_file.is_animated() {
                let _section = trace::section!("render animation");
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
                info_span!("encode frames")
                    .in_scope(|| encoder.encode_frames(&mut frames, out, wininfo, offset, None))?;
            } else {
                let _section = trace::section!("render image");
                let result = mcat_file.to_image(config, false, true);
                let Some(img) = or_report(config, mcat_file, result) else {
                    return Ok(true);
                };
                let offset = wininfo.center_offset(img.width() as u16, is_ascii);
                let offset = if config.no_center { None } else { Some(offset) };
                info_span!("encode image")
                    .in_scope(|| encoder.encode_image(&img, out, wininfo, offset, None))?;
            }
        }
        Some(OutputFormat::Interactive) => unreachable!(),
        None => {
            let result = {
                let _section = trace::section!("convert to markdown");
                mcat_file.to_markdown(config.inline_images_in_md)
            };
            let Some(md) = or_report(config, mcat_file, result) else {
                return Ok(true);
            };

            let use_color = match config.color {
                ColorMode::Never => false,
                ColorMode::Always => true,
                ColorMode::Auto => is_tty,
            };
            let content = match use_color {
                true => markdown_viewer::md_to_ansi(
                    &md,
                    config.clone(),
                    mcat_file.path.as_deref(),
                    &merged_dirs,
                )?
                .into(),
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
