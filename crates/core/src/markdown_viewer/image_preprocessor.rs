use std::sync::LazyLock;
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};

use anyhow::Context;
use anyhow::Result;
use base64::Engine;
use comrak::nodes::{AstNode, NodeValue};
use futures::stream::{self, StreamExt};
use image::{DynamicImage, GenericImageView};
use rasteroid::Encoder;
use rasteroid::term_misc::SizeDirection;
use rasteroid::term_misc::Wininfo;
use rasteroid::{RasterEncoder, image_extended::InlineImage};
use rayon::iter::ParallelBridge;
use rayon::iter::ParallelIterator;
use regex::Regex;

use tracing::{info, info_span, warn};

use crate::mcat_file::{McatFile, McatKind, is_latex_math};
use crate::prompter::RUNTIME;
use crate::trace;
use crate::{
    config::{McatConfig, MdImageMode},
    scrapy::{MediaScrapeOptions, scrape_biggest_media},
};

use super::{base64_stash, render::UNDERLINE_OFF};

fn is_local_path(url: &str) -> bool {
    !url.starts_with("http://") && !url.starts_with("https://") && !url.starts_with("data:")
}

// Simd only exists on these two, it picks avx2/neon at runtime and falls back by itself
#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
fn base64_engine() -> base64::engine::Simd {
    base64::engine::Simd::standard(base64::engine::general_purpose::PAD)
}

#[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
fn base64_engine() -> base64::engine::GeneralPurpose {
    base64::engine::general_purpose::STANDARD
}

fn handle_data_uri(url: &str, images: &[&str]) -> Option<McatFile> {
    let rest = url.strip_prefix("data:")?;
    let (_, data) = rest.split_once("base64,")?;
    let data = base64_stash::unstash(data, images);
    let bytes = base64_engine().decode(data.as_bytes()).ok()?;
    McatFile::from_bytes(bytes, None, None, None, true).ok()
}

fn handle_local_image(
    path: &str,
    markdown_file_dir: Option<&Path>,
    merged_dirs: &[PathBuf],
) -> Result<McatFile> {
    let original_path = Path::new(path);

    // Try absolute or CWD-relative path first
    if original_path.exists() {
        return McatFile::from_path(original_path, true);
    }

    // If that fails and we have a markdown file directory, try relative to that
    if let Some(md_dir) = markdown_file_dir {
        let relative_path = md_dir.join(path);
        if relative_path.exists() {
            return McatFile::from_path(relative_path, true);
        } else {
            anyhow::bail!(
                "Local image file not found: {} (tried {} and {})",
                path,
                path,
                relative_path.display()
            )
        }
    }

    // a merged document, only taken when a single folder has it so we never guess
    let mut found = merged_dirs
        .iter()
        .map(|dir| dir.join(path))
        .filter(|p| p.exists());
    if let (Some(file), None) = (found.next(), found.next()) {
        return McatFile::from_path(file, true);
    }

    anyhow::bail!("Local image file not found: {}", path)
}

/// the mapper key of an image made from a block's content
pub fn block_key(lang: &str, literal: &str) -> String {
    format!("{lang}:{}", literal.trim())
}

/// whether an image of this size is still readable once shrunk into a row.
/// wide images take the shrinking better than tall ones
fn is_readable_in_a_line((width, height): (u32, u32), max_width: u32, wininfo: &Wininfo) -> bool {
    let row = wininfo.spx_height as f32 / wininfo.sc_height.max(1) as f32;
    // a very wide image is limited by the max width instead
    let scale = (row / height as f32).min(max_width as f32 / width as f32);
    let aspect = width as f32 / height as f32;
    scale >= (0.8 / aspect.sqrt()).clamp(0.5, 0.8)
}

pub struct ImagePreprocessor {
    pub mapper: HashMap<String, ImageElement>,
}

impl ImagePreprocessor {
    pub fn new<'a>(
        node: &'a AstNode<'a>,
        conf: &McatConfig,
        markdown_file_path: Option<&Path>,
        merged_dirs: &[PathBuf],
        images: &[&str],
    ) -> Result<Self> {
        let _section = trace::section!("image preprocessing");
        let encoder = conf
            .encoder
            .as_ref()
            .context("this is likely a bug, encoder isn't set at ImagePreprocessor new")?;
        let wininfo = conf
            .wininfo
            .as_ref()
            .context("this is likely a bug, wininfo isn't set at ImagePreprocessor new")?;
        let mut urls = Vec::new();
        extract_image_urls(node, wininfo, &mut urls);

        let render_mode = if conf.md_image != MdImageMode::Auto {
            &conf.md_image
        } else {
            match *encoder {
                RasterEncoder::Kitty {
                    unicode_placeholder_ext: true,
                    ..
                } => &MdImageMode::All,
                RasterEncoder::Kitty { .. } => &MdImageMode::Small,
                RasterEncoder::Iterm => &MdImageMode::Small,
                RasterEncoder::Sixel => &MdImageMode::Small,
                RasterEncoder::Ascii => &MdImageMode::None,
            }
        };

        let mut blocks = Vec::new();
        extract_blocks(node, &mut blocks);

        info!(
            block_count = blocks.len(),
            image_count = urls.len(),
            ?render_mode,
            "preprocessing markdown images"
        );
        let markdown_dir = markdown_file_path.and_then(|p| p.parent());
        let scrape_opts = MediaScrapeOptions {
            max_content_length: match render_mode {
                MdImageMode::All => None,
                _ => Some(50_000), // filter complex images - won't scale down good
            },
        };

        if render_mode == &MdImageMode::None || (urls.is_empty() && blocks.is_empty()) {
            return Ok(ImagePreprocessor {
                mapper: HashMap::new(),
            });
        }

        let (tx, rx) = std::sync::mpsc::channel::<(usize, ImageUrl, McatFile)>();

        let url_count = urls.len();

        // send the blocks into workers
        for (i, (key, file)) in blocks.into_iter().enumerate() {
            let url = ImageUrl {
                base_url: key.clone(),
                original_url: key,
                width: None,
                height: None,
            };
            let _ = tx.send((url_count + i, url, file));
        }

        // fetch and send urls into workers, scoped so they can borrow the stashed images
        let section = tracing::Span::current();
        let mapper: HashMap<String, ImageElement> = std::thread::scope(|scope| {
            let bar = conf.bar.clone();
            let markdown_dir = markdown_dir.map(|p| p.to_path_buf());
            scope.spawn(move || {
                RUNTIME.block_on(async {
                    stream::iter(urls.into_iter().enumerate())
                        .for_each_concurrent(16, |(i, url)| {
                            let tx = tx.clone();
                            let scrape_opts = &scrape_opts;
                            let bar = bar.as_ref();
                            let markdown_dir = markdown_dir.as_deref();
                            async move {
                                let tmp = if url.base_url.starts_with("data:") {
                                    handle_data_uri(&url.base_url, images)
                                } else if is_local_path(&url.base_url) {
                                    match handle_local_image(
                                        &url.base_url,
                                        markdown_dir,
                                        merged_dirs,
                                    ) {
                                        Ok(f) => Some(f),
                                        Err(e) => {
                                            warn!(%e);
                                            None
                                        }
                                    }
                                } else {
                                    scrape_biggest_media(&url.base_url, scrape_opts, bar)
                                        .await
                                        .ok()
                                };

                                if let Some(tmp) = tmp {
                                    let _ = tx.send((i, url, tmp));
                                }
                            }
                        })
                        .await;
                });
            });

            rx.into_iter()
                .par_bridge()
                .filter_map(|(i, url, file)| {
                    let shown = match url.base_url.starts_with("data:") {
                        true => "(in memory)",
                        false => &url.base_url,
                    };
                    let _image = info_span!(
                        parent: &section,
                        "image",
                        file = %shown,
                        kind = ?file.kind,
                        size = %format!("{:.1}MB", file.bytes.len() as f64 / 1e6)
                    )
                    .entered();
                    // inline math sits inside a line of text, so it gets 1 row in every mode
                    let is_inline = url.base_url.starts_with("inline:");
                    let img = if is_inline || render_mode == &MdImageMode::Small {
                        let is_block = i >= url_count;
                        line_image(&file, &url, is_block, conf, wininfo)
                    } else {
                        full_image(&file, &url, conf, wininfo).map(Some)
                    };

                    img.and_then(|img| {
                        img.map(|img| to_element(&img, i, encoder, wininfo))
                            .transpose()
                    })
                    .inspect_err(
                        |e| warn!(url = %url.base_url, error = %e, "failed to render image"),
                    )
                    .ok()?
                    .map(|element| (url.original_url, element))
                })
                .collect()
        });

        Ok(ImagePreprocessor { mapper })
    }
}

/// the image fitted into 1 row. None if it's a block that isn't readable like that
fn line_image(
    file: &McatFile,
    url: &ImageUrl,
    is_block: bool,
    conf: &McatConfig,
    wininfo: &Wininfo,
) -> Result<Option<DynamicImage>> {
    let limit = (wininfo.spx_width as f32 * 0.8) as u32;
    let max_width = url.width.unwrap_or(limit).min(limit);
    let line = file.to_line_image(conf, Some(max_width))?;

    if is_block && !is_readable_in_a_line(line.natural, max_width, wininfo) {
        info!(url = %url.base_url, "block isn't readable in a single row");
        return Ok(None);
    }
    Ok(Some(line.image))
}

/// the image at its own size, within the limits
fn full_image(
    file: &McatFile,
    url: &ImageUrl,
    conf: &McatConfig,
    wininfo: &Wininfo,
) -> Result<DynamicImage> {
    let img = file.to_image(conf, false, false)?;

    // math is already sized to the cells, only shrink the too wide ones
    if file.kind == McatKind::Tex && is_latex_math(&file.bytes) {
        if img.width() as f32 > wininfo.spx_width as f32 * 0.8 {
            return Ok(img.resize_plus(wininfo, Some("80%"), None, false, false)?);
        }
        return Ok(img);
    }

    let (width, height) = img.dimensions();
    let width = url.width.unwrap_or(width);
    let height = url.height.unwrap_or(height);

    // force 80% width, 40% height on the image
    let width_fm = if width as f32 > wininfo.spx_width as f32 * 0.8 {
        "80%"
    } else {
        &format!("{width}px")
    };
    let one_cell_px = wininfo
        .dim_to_px("1c", SizeDirection::Height)?
        .saturating_sub(1); // it ceils, so we must make sure 1c
    let height_fm = if height as f32 > wininfo.spx_height as f32 * 0.4 {
        "40%"
    } else if height <= one_cell_px * 2 {
        // TODO: after fixing line splitting for images remove that
        // small images cap to 1 cell to prevent line splitting
        &format!("{one_cell_px}px")
    } else {
        &format!("{height}px")
    };

    Ok(img.resize_plus(wininfo, Some(width_fm), Some(height_fm), false, false)?)
}

/// encodes the image and makes its placeholder
#[tracing::instrument(name = "encode image", skip_all)]
fn to_element(
    img: &DynamicImage,
    id: usize,
    encoder: &RasterEncoder,
    wininfo: &Wininfo,
) -> Result<ImageElement> {
    let mut buffer = Vec::new();
    encoder.encode_image(img, &mut buffer, wininfo, None, None)?;

    let img_str = String::from_utf8(buffer).unwrap_or_default();
    let placeholder = create_placeholder(wininfo, &img_str, id, encoder, img.width());

    Ok(ImageElement {
        is_ok: true,
        placeholder,
        img: img_str,
    })
}

fn create_placeholder(
    wininfo: &Wininfo,
    img: &str,
    id: usize,
    inline_encoder: &RasterEncoder,
    width: u32,
) -> String {
    let fg_color = 16 + (id % 216);
    let bg_color = 16 + ((id / 216) % 216);

    let (width, height) = match inline_encoder {
        RasterEncoder::Kitty {
            unicode_placeholder_ext: true,
            ..
        } => {
            let placeholder = "\u{10EEEE}";
            let first_line = img.lines().next().unwrap_or("");
            let width = first_line.matches(placeholder).count();
            let count = img.lines().count();
            (width, count)
        }
        _ => {
            let width = wininfo
                .dim_to_cells(&format!("{width}px"), SizeDirection::Width)
                .unwrap_or(1) as usize;
            (width, 1)
        }
    };

    let line = format!(
        "\x1b[38;5;{}m\x1b[48;5;{}m{}\x1b[0m",
        fg_color,
        bg_color,
        "█".repeat(width)
    );
    vec![line; height].join("\n")
}

pub struct ImageElement {
    pub is_ok: bool,
    pub placeholder: String,
    pub img: String,
}

// swaps every placeholder line for the matching line of its image, building the text once
pub fn insert_images<'a>(text: &str, images: impl Iterator<Item = &'a ImageElement>) -> String {
    let images: Vec<(&str, Vec<&str>)> = images
        .filter(|image| image.is_ok)
        .filter_map(|image| {
            let placeholder = image.placeholder.lines().next().filter(|l| !l.is_empty())?;
            Some((placeholder, image.img.lines().collect()))
        })
        .collect();

    let mut found: Vec<(usize, usize, &str)> = Vec::new();
    for (placeholder, lines) in &images {
        for ((at, _), line) in text.match_indices(placeholder).zip(lines.iter().cycle()) {
            found.push((at, placeholder.len(), line));
        }
    }
    found.sort_unstable_by_key(|(at, ..)| *at);

    let extra: usize = found
        .iter()
        .map(|(.., line)| line.len() + UNDERLINE_OFF.len())
        .sum();
    let mut out = String::with_capacity(text.len() + extra);
    let mut done = 0;
    for (at, len, line) in found {
        out.push_str(&text[done..at]);
        out.push_str(UNDERLINE_OFF);
        out.push_str(line);
        done = at + len;
    }
    out.push_str(&text[done..]);
    out
}

#[derive(Debug)]
struct ImageUrl {
    base_url: String,
    original_url: String,
    width: Option<u32>,
    height: Option<u32>,
}

static SIZE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(\d+[a-z%]*)?x(\d+[a-z%]*)?$").unwrap());

fn extract_image_urls<'a>(node: &'a AstNode<'a>, wininfo: &Wininfo, urls: &mut Vec<ImageUrl>) {
    let data = node.data.borrow();
    if let NodeValue::Image(image_node) = &data.value {
        // split before matching: an embedded image makes a url of many megabytes.
        // a `#` not followed by a size is part of the name, as in `c#.png`
        let url = image_node.url.as_str();
        let sized = url
            .rsplit_once('#')
            .and_then(|(base, size)| Some((base, SIZE_RE.captures(size)?)));
        let (base_url, captures) = match sized {
            Some((base, captures)) => (base, Some(captures)),
            None => (url, None),
        };
        if !base_url.is_empty() {
            let dim = |i| captures.as_ref().and_then(|c| c.get(i));
            let width =
                dim(1).and_then(|v| wininfo.dim_to_px(v.as_str(), SizeDirection::Width).ok());
            let height =
                dim(2).and_then(|v| wininfo.dim_to_px(v.as_str(), SizeDirection::Height).ok());

            // if no explicit width and we're in a table, cap to column share
            let width = width.or_else(|| table_column_width(node, wininfo));

            urls.push(ImageUrl {
                base_url: base_url.to_owned(),
                original_url: image_node.url.clone(),
                width,
                height,
            });
        }
    }

    for child in node.children() {
        extract_image_urls(child, wininfo, urls);
    }
}

/// if the node can be rendered as an image too, e.g. latex math and mermaid
pub fn node_as_image<'a>(node: &'a AstNode<'a>) -> Option<(String, McatFile)> {
    let data = node.data.borrow();
    let (key, kind, source) = match &data.value {
        NodeValue::Math(m) => {
            let lang = if m.display_math { "math" } else { "inline" };
            (
                block_key(lang, &m.literal),
                McatKind::Tex,
                as_math(&m.literal)?,
            )
        }
        NodeValue::CodeBlock(c) => {
            let lang = c.info.trim();
            let (kind, source) = match lang {
                "math" => (McatKind::Tex, as_math(&c.literal)?),
                "mermaid" | "mmd" => (McatKind::Mermaid, c.literal.clone()),
                _ => return None,
            };
            (block_key(lang, &c.literal), kind, source)
        }
        _ => return None,
    };

    let file = McatFile {
        bytes: source.into_bytes(),
        kind,
        path: None,
        ext: None,
        id: None,
    };
    Some((key, file))
}

/// adds the `$$` that is_latex_math looks for, if it isn't there already
fn as_math(literal: &str) -> Option<String> {
    if is_latex_math(literal.as_bytes()) {
        return Some(literal.to_owned());
    }
    let wrapped = format!("$${}$$", literal.trim());
    is_latex_math(wrapped.as_bytes()).then_some(wrapped)
}

fn extract_blocks<'a>(node: &'a AstNode<'a>, blocks: &mut Vec<(String, McatFile)>) {
    for (key, file) in node.descendants().filter_map(node_as_image) {
        if !blocks.iter().any(|(k, _)| *k == key) {
            blocks.push((key, file));
        }
    }
}

fn table_column_width<'a>(node: &'a AstNode<'a>, wininfo: &Wininfo) -> Option<u32> {
    let mut current = node.parent()?;
    loop {
        let data = current.data.borrow();
        if let NodeValue::Table(_) = &data.value {
            let row = current.first_child()?;
            let col_count = row.children().count().max(1);
            drop(data);

            let usable = (wininfo.spx_width as f32 * 0.9) as u32;
            return Some(usable / col_count as u32);
        }
        drop(data);
        current = current.parent()?;
    }
}
