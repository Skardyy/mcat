mod html;
mod icon;
mod math;
mod pdf;
mod svg;
mod video;

use anyhow::{Context, Result};
use flate2::read::GzDecoder;
use image::{DynamicImage, GenericImage};
use infer::{
    app::is_exe,
    archive::is_pdf,
    image::{is_gif, is_jxl},
};
use lzma_rust2::XzReader;
use markdownify::MarkdownifyInput;
use rasteroid::{RasterEncoder, image_extended::InlineImage, term_misc::Wininfo};
use std::{
    fs,
    io::{Cursor, Read},
    path::{Path, PathBuf},
};
use tracing::{debug, info};

use self::html::html_to_image;
use self::icon::{exe_to_image, lnk_to_image, url_to_image};
use self::math::{math_to_image, math_to_line_image, math_to_svg};
use self::pdf::{pdf_to_album, pdf_to_image, tex_to_pdf, typst_to_pdf};
use self::svg::{is_mermaid, is_svg, mermaid_to_svg, svg_to_image, svg_to_line_image};
use self::video::{is_video, spawn_frames};
use crate::{
    config::{McatConfig, Theme},
    markdown_viewer,
};
pub use math::{is_latex_math, math_to_styled_svg};

static REGISTER_HEIFER: std::sync::Once = std::sync::Once::new();

fn ensure_heifer_hooks() {
    REGISTER_HEIFER.call_once(|| {
        heifer::image_crate::register_image_decoder_hooks();
    });
}

#[derive(Clone, Default, Debug, PartialEq)]
pub enum McatKind {
    #[default]
    PreMarkdown, // is the most common ones, just something that is passed into markdownify
    Markdown,
    Html,

    Video,
    Gif, // have different logic on iterm

    Image,
    Mermaid,
    Svg, // svg is handled manually, since its not supported by the image crate
    JpegXL,

    Url,
    Exe,
    Lnk,

    // has some manual handling
    Pdf,
    Tex,
    Typst,
}

impl McatKind {
    pub fn detect(bytes: Option<&[u8]>, ext: Option<&str>) -> Option<Self> {
        ensure_heifer_hooks();
        let ext = ext.unwrap_or("").to_lowercase();
        let ext = ext.as_str();

        // doesn't go well into our map
        if ext == "mmd"
            && let Some(b) = bytes
            && is_mermaid(b)
        {
            return Some(Self::Mermaid);
        }

        let handlers: &[(Checker, &[&str], McatKind)] = &[
            (is_pdf, &["pdf"], Self::Pdf),
            (is_gif, &["gif"], Self::Gif), // gif most be before video check.
            (
                |b| {
                    image::guess_format(b).is_ok()
                        || heifer::check_file_type(b) == heifer::FileTypeResult::Supported
                },
                &[
                    "png", "jpg", "jpeg", "webp", "tiff", "tif", "bmp", "ico", "avif", "avis",
                    "heic", "heif", "hif", "exr", "qoi", "hdr", "dds", "farbfeld", "pnm", "pbm",
                    "pgm", "ppm", "pam", "tga", "pcx",
                ],
                Self::Image,
            ),
            (
                is_video,
                &[
                    "mp4", "webm", "mkv", "mov", "avi", "wmv", "flv", "mpeg", "ogg", "m4v",
                ],
                Self::Video,
            ),
            (is_exe, &["exe"], Self::Exe),
            (is_jxl, &["jxl"], Self::JpegXL),
            (is_svg, &["svg"], Self::Svg),
            (|_| false, &["mermaid"], Self::Mermaid),
            (|_| false, &["html", "htm"], Self::Html),
            (
                // markdown exts need to be synced with markdownfiy.
                |_| false,
                &[
                    "md", "markdown", "mdown", "mkd", "mkdn", "mdwn", "mdx", "mdc", "qmd", "rmd",
                    "mmd",
                ],
                Self::Markdown,
            ),
            (|_| false, &["tex"], Self::Tex),
            (|_| false, &["typ"], Self::Typst),
            (|_| false, &["lnk"], Self::Lnk),
            (|_| false, &["url"], Self::Url),
        ];

        // 2 pass to make content beat ext.
        handlers
            .iter()
            .find(|(check, _, _)| bytes.map(check).unwrap_or(false))
            .or_else(|| handlers.iter().find(|(_, exts, _)| exts.contains(&ext)))
            .map(|(_, _, kind)| kind.clone())
    }

    pub fn from_ext(ext: &str) -> Option<Self> {
        Self::detect(None, Some(ext))
    }

    pub fn from_mime(mime: &str) -> Option<Self> {
        let mime = mime.split(';').next()?.trim();
        match mime {
            "image/gif" => Some(Self::Gif),
            "image/svg+xml" => Some(Self::Svg),
            "image/png"
            | "image/jpeg"
            | "image/webp"
            | "image/tiff"
            | "image/bmp"
            | "image/x-icon"
            | "image/vnd.microsoft.icon"
            | "image/avif"
            | "image/heic"
            | "image/heif"
            | "image/vnd.radiance"
            | "image/x-exr"
            | "image/qoi"
            | "image/x-portable-anymap"
            | "image/farbfeld"
            | "image/vnd.ms-dds" => Some(Self::Image),
            "video/mp4" | "video/webm" | "video/matroska" | "video/quicktime" | "video/avi"
            | "video/x-msvideo" | "video/x-ms-wmv" | "video/x-flv" | "video/mpeg" | "video/ogg"
            | "video/3gpp" | "video/x-m4v" => Some(Self::Video),
            "application/pdf" => Some(Self::Pdf),
            "text/x-tex" => Some(Self::Tex),
            "text/html" => Some(Self::Html),
            "application/vnd.openxmlformats-officedocument.wordprocessingml.document"
            | "application/vnd.openxmlformats-officedocument.presentationml.presentation"
            | "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet"
            | "application/vnd.ms-excel"
            | "application/vnd.oasis.opendocument.text"
            | "application/vnd.oasis.opendocument.presentation"
            | "application/vnd.oasis.opendocument.spreadsheet"
            | "application/zip"
            | "application/x-tar"
            | "application/gzip"
            | "application/x-xz"
            | "application/json"
            | "application/x-yaml" => Some(Self::PreMarkdown),
            _ if mime.starts_with("text/") => Some(Self::PreMarkdown),
            _ => None,
        }
    }
}

type Checker = fn(&[u8]) -> bool;

pub struct LineImage {
    /// fitted into 1 row, padded to whole cells
    pub image: DynamicImage,
    /// the size before fitting
    pub natural: (u32, u32),
}

pub struct McatFile {
    pub bytes: Vec<u8>,

    pub kind: McatKind,

    pub path: Option<PathBuf>,
    pub ext: Option<String>,
    pub id: Option<String>,
}

impl McatFile {
    pub fn from_path(path: impl AsRef<Path>, decompress: bool) -> Result<Self> {
        let path = path.as_ref();
        let pathbuf = path.to_path_buf();
        let ext = path.extension().map(|v| v.to_string_lossy().to_string());
        let bytes = fs::read(path)?;

        let s = Self::from_bytes(bytes, Some(pathbuf), ext, None, decompress)?;
        info!(path = %path.display(), kind = ?s.kind, "loaded file");
        Ok(s)
    }

    pub fn from_image(img: DynamicImage, path: Option<PathBuf>, id: Option<String>) -> Self {
        let mut buf = Vec::new();
        img.write_to(&mut Cursor::new(&mut buf), image::ImageFormat::Pnm)
            .expect("PAM encode should never fail");
        Self {
            bytes: buf,
            kind: McatKind::Image,
            path,
            ext: None,
            id,
        }
    }

    pub fn from_bytes(
        bytes: Vec<u8>,
        path: Option<PathBuf>,
        ext: Option<String>,
        id: Option<String>,
        decompress: bool,
    ) -> Result<Self> {
        let (bytes, decompressed) = if decompress && infer::archive::is_gz(&bytes) {
            let mut out = Vec::new();
            GzDecoder::new(bytes.as_slice()).read_to_end(&mut out)?;
            (out, true)
        } else if decompress && infer::archive::is_xz(&bytes) {
            let mut out = Vec::new();
            XzReader::new(bytes.as_slice(), true).read_to_end(&mut out)?;
            (out, true)
        } else {
            (bytes, false)
        };

        let ext = match &path {
            Some(p) if decompressed => ext_under_compression(p),
            _ => ext,
        };
        let kind = McatKind::detect(Some(&bytes), ext.as_deref()).unwrap_or_default();

        Ok(Self {
            bytes,
            kind,
            path,
            ext,
            id,
        })
    }

    pub fn to_html(&self, theme: &Theme, inline_images: bool) -> Result<String> {
        let md = self.to_markdown_input(inline_images)?.convert()?;
        let html = markdown_viewer::md_to_html(&md, theme);

        Ok(html)
    }

    pub fn to_svg(&self, theme: &Theme) -> Result<String> {
        match self.kind {
            McatKind::Mermaid => mermaid_to_svg(str::from_utf8(&self.bytes)?, theme),
            McatKind::Tex if is_latex_math(&self.bytes) => {
                math_to_svg(str::from_utf8(&self.bytes)?, theme)
            }
            McatKind::Video
            | McatKind::Gif
            | McatKind::Image
            | McatKind::Svg
            | McatKind::Pdf
            | McatKind::Exe
            | McatKind::JpegXL
            | McatKind::Lnk
            | McatKind::Tex
            | McatKind::Typst
            | McatKind::PreMarkdown
            | McatKind::Markdown
            | McatKind::Html
            | McatKind::Url => anyhow::bail!("cannot turn {:?} into svg", self.kind),
        }
    }

    /// the file fitted into 1 row, and into max_width if given (the screen's width otherwise)
    pub fn to_line_image(&self, config: &McatConfig, max_width: Option<u32>) -> Result<LineImage> {
        let wininfo = config
            .wininfo
            .as_ref()
            .context("this is likely a bug, tried to convert to line image and wininfo is None")?;
        let screen_width = wininfo.spx_width as u32;
        let max_width = max_width.unwrap_or(screen_width).min(screen_width);

        match self.kind {
            McatKind::Mermaid => {
                let svg = self.to_svg(&config.theme)?;
                svg_to_line_image(svg.as_bytes(), wininfo, max_width)
            }
            McatKind::Tex if is_latex_math(&self.bytes) => {
                math_to_line_image(&self.bytes, &config.theme, wininfo, max_width)
            }
            McatKind::Video
            | McatKind::Gif
            | McatKind::Image
            | McatKind::Svg
            | McatKind::Pdf
            | McatKind::Exe
            | McatKind::JpegXL
            | McatKind::Lnk
            | McatKind::Tex
            | McatKind::Typst
            | McatKind::PreMarkdown
            | McatKind::Markdown
            | McatKind::Html
            | McatKind::Url => {
                let img = self.to_image(config, false, false)?;
                let natural = (img.width(), img.height());
                let image = img.resize_plus(
                    wininfo,
                    Some(&format!("{max_width}px")),
                    Some(&format!("{}px", line_height(wininfo))),
                    false,
                    false,
                )?;
                Ok(LineImage { image, natural })
            }
        }
    }

    pub fn to_image(&self, config: &McatConfig, pad: bool, resize: bool) -> Result<DynamicImage> {
        debug!(kind = ?self.kind, pad, resize, "converting to image");
        let wininfo = config
            .wininfo
            .as_ref()
            .context("this is likely a bug, tried to convert to image and wininfo is None")?;
        let width: Option<&str> = Some(&config.img_width);
        let height: Option<&str> = Some(&config.img_height);
        let is_ascii = config
            .encoder
            .map(|v| v == RasterEncoder::Ascii)
            .unwrap_or(false);

        let img: DynamicImage = match self.kind {
            McatKind::PreMarkdown | McatKind::Markdown => {
                let html = self.to_html(&config.theme, config.inline_images_in_md)?;
                let file = McatFile::from_bytes(
                    html.into_bytes(),
                    self.path.clone(),
                    Some("html".to_owned()),
                    self.id.clone(),
                    true,
                )?;
                html_to_image(&file)?
            }
            McatKind::Mermaid => {
                let svg = self.to_svg(&config.theme)?;
                svg_to_image(
                    svg.as_bytes(),
                    wininfo,
                    width,
                    height,
                    is_ascii,
                    pad,
                    resize,
                )?
            }
            McatKind::Html => html_to_image(self)?,
            McatKind::Video => anyhow::bail!(
                "Cannot turn video format to image, this is most likely a bug and should not reach here."
            ),
            McatKind::Gif => image::load_from_memory(&self.bytes)?,
            McatKind::Image => {
                ensure_heifer_hooks();
                image::ImageReader::new(Cursor::new(&self.bytes))
                    .with_guessed_format()?
                    .decode()?
            }
            McatKind::Svg => {
                return svg_to_image(&self.bytes, wininfo, width, height, is_ascii, pad, resize);
            }
            McatKind::Url => url_to_image(&self.bytes)?,
            McatKind::Exe => exe_to_image(&self.bytes)?,
            McatKind::Lnk => lnk_to_image(&self.bytes)?,
            McatKind::Pdf => pdf_to_image(&self.bytes, 0)?,
            McatKind::Tex if is_latex_math(&self.bytes) => {
                return math_to_image(
                    &self.bytes,
                    &config.theme,
                    wininfo,
                    width,
                    height,
                    is_ascii,
                    pad,
                    resize,
                );
            }
            McatKind::Tex => return tex_to_pdf(self)?.to_image(config, pad, resize),
            McatKind::Typst => return typst_to_pdf(self)?.to_image(config, pad, resize),
            McatKind::JpegXL => {
                let decoder =
                    jxl_oxide::integration::JxlDecoder::new(Cursor::new(self.bytes.clone()))?;
                image::DynamicImage::from_decoder(decoder)?
            }
        };

        if resize {
            Ok(img.resize_plus(wininfo, width, height, is_ascii, pad)?)
        } else {
            Ok(img)
        }
    }

    /// turns whatever can't be rendered into markdown into an image
    pub fn into_markdown_friendly(self, config: &McatConfig) -> Result<Self> {
        match self.kind {
            McatKind::PreMarkdown | McatKind::Markdown | McatKind::Html | McatKind::Image => {
                Ok(self)
            }
            McatKind::Video => anyhow::bail!("videos can't be turned into markdown"),
            McatKind::Gif
            | McatKind::Svg
            | McatKind::Exe
            | McatKind::Lnk
            | McatKind::Pdf
            | McatKind::Tex
            | McatKind::Url
            | McatKind::JpegXL
            | McatKind::Mermaid
            | McatKind::Typst => {
                let img = self.to_image(config, false, true)?;
                Ok(Self::from_image(img, self.path, self.id))
            }
        }
    }

    pub fn is_animated(&self) -> bool {
        match self.kind {
            McatKind::Video | McatKind::Gif => true,
            McatKind::PreMarkdown
            | McatKind::Markdown
            | McatKind::Html
            | McatKind::Image
            | McatKind::Svg
            | McatKind::Url
            | McatKind::Exe
            | McatKind::Lnk
            | McatKind::Pdf
            | McatKind::Tex
            | McatKind::Typst
            | McatKind::JpegXL
            | McatKind::Mermaid => false,
        }
    }

    /// would it be better to render it as an image then markdown
    pub fn is_more_readable_inline(&self, encoder: RasterEncoder) -> bool {
        match self.kind {
            McatKind::Video
            | McatKind::Gif
            | McatKind::Image
            | McatKind::Svg
            | McatKind::Pdf
            | McatKind::Exe
            | McatKind::JpegXL
            | McatKind::Lnk => true,
            McatKind::Mermaid => encoder != RasterEncoder::Ascii,
            McatKind::Tex => encoder != RasterEncoder::Ascii && is_latex_math(&self.bytes),
            McatKind::PreMarkdown
            | McatKind::Markdown
            | McatKind::Html
            | McatKind::Url
            | McatKind::Typst => false,
        }
    }

    /// is this file cheap to render into an image
    pub fn has_cheap_thumbnail(&self) -> bool {
        match self.kind {
            McatKind::Gif
            | McatKind::Image
            | McatKind::Svg
            | McatKind::Url
            | McatKind::Exe
            | McatKind::Pdf
            | McatKind::JpegXL
            | McatKind::Mermaid
            | McatKind::Lnk => true,
            McatKind::Tex => is_latex_math(&self.bytes),
            McatKind::PreMarkdown
            | McatKind::Markdown
            | McatKind::Html
            | McatKind::Video
            | McatKind::Typst => false,
        }
    }

    pub fn to_markdown_input(&self, inline_images: bool) -> Result<MarkdownifyInput> {
        let mut input = MarkdownifyInput::from_bytes(
            self.bytes.clone(),
            self.path
                .as_ref()
                .map(|p| p.to_string_lossy().to_string())
                .unwrap_or_default(),
        )?;
        input.allow_inline_images = inline_images;
        input.path = self.path.clone();
        input.ext = self.ext.clone();
        input.id = self.id.clone().unwrap_or_default();

        Ok(input)
    }

    pub fn to_album(&self, config: &McatConfig) -> Result<Vec<DynamicImage>> {
        match self.kind {
            McatKind::PreMarkdown
            | McatKind::Markdown
            | McatKind::Html
            | McatKind::Gif
            | McatKind::Image
            | McatKind::Svg
            | McatKind::Url
            | McatKind::Exe
            | McatKind::JpegXL
            | McatKind::Mermaid
            | McatKind::Lnk => {
                let img = self.to_image(config, false, false)?;
                Ok(vec![img])
            }
            McatKind::Pdf => pdf_to_album(&self.bytes),
            McatKind::Tex if is_latex_math(&self.bytes) => {
                Ok(vec![self.to_image(config, false, false)?])
            }
            McatKind::Tex => tex_to_pdf(self)?.to_album(config),
            McatKind::Typst => typst_to_pdf(self)?.to_album(config),
            McatKind::Video => anyhow::bail!("interactive mode isn't supported with videos"),
        }
    }

    pub fn to_frames(
        &self,
        enc: RasterEncoder,
    ) -> Result<(Box<dyn Iterator<Item = rasteroid::VideoFrame>>, u32, u32)> {
        spawn_frames(self, enc, None)
    }
}

/// the height of an image that takes 1 row
fn line_height(wininfo: &Wininfo) -> u32 {
    let cell_height = wininfo.spx_height as f32 / wininfo.sc_height.max(1) as f32;
    // round down just incase, so it won't take another row
    (cell_height.floor() as u32).saturating_sub(1)
}

fn center_on(img: &DynamicImage, width: u32, height: u32) -> Result<DynamicImage> {
    let mut canvas = DynamicImage::new_rgba8(width, height);
    let x_offset = (width - img.width()) / 2;
    let y_offset = (height - img.height()) / 2;
    canvas.copy_from(img, x_offset, y_offset)?;
    Ok(canvas)
}

/// pads the x and y to whole terminal cells, so resizing later won't stretch the image
fn pad_to_cells(img: &DynamicImage, wininfo: &Wininfo) -> Result<DynamicImage> {
    let cell_width = wininfo.spx_width as f32 / wininfo.sc_width.max(1) as f32;
    let cell_height = wininfo.spx_height as f32 / wininfo.sc_height.max(1) as f32;
    let whole_cells = |size: u32, cell: f32| ((size as f32 / cell).ceil() * cell) as u32;
    center_on(
        img,
        whole_cells(img.width(), cell_width),
        whole_cells(img.height(), cell_height),
    )
}

fn ext_under_compression(path: &Path) -> Option<String> {
    let ext = path.extension()?.to_str()?;
    if ext.eq_ignore_ascii_case("gz") || ext.eq_ignore_ascii_case("xz") {
        ext_under_compression(Path::new(path.file_stem()?))
    } else {
        Some(ext.to_owned())
    }
}

#[cfg(test)]
mod heif_tests {
    use super::*;

    const ROTATED_HEIC: &[u8] = &[
        0x00, 0x00, 0x00, 0x24, 0x66, 0x74, 0x79, 0x70, 0x68, 0x65, 0x69, 0x63, 0x00, 0x00, 0x00,
        0x00, 0x6d, 0x69, 0x66, 0x31, 0x4d, 0x69, 0x50, 0x72, 0x6d, 0x69, 0x61, 0x66, 0x4d, 0x69,
        0x48, 0x42, 0x68, 0x65, 0x69, 0x63, 0x00, 0x00, 0x01, 0x86, 0x6d, 0x65, 0x74, 0x61, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x21, 0x68, 0x64, 0x6c, 0x72, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x70, 0x69, 0x63, 0x74, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x24, 0x64, 0x69, 0x6e, 0x66, 0x00,
        0x00, 0x00, 0x1c, 0x64, 0x72, 0x65, 0x66, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01,
        0x00, 0x00, 0x00, 0x0c, 0x75, 0x72, 0x6c, 0x20, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00,
        0x0e, 0x70, 0x69, 0x74, 0x6d, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x23,
        0x69, 0x69, 0x6e, 0x66, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x15, 0x69,
        0x6e, 0x66, 0x65, 0x02, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x68, 0x76, 0x63, 0x31,
        0x00, 0x00, 0x00, 0x00, 0xe6, 0x69, 0x70, 0x72, 0x70, 0x00, 0x00, 0x00, 0xc5, 0x69, 0x70,
        0x63, 0x6f, 0x00, 0x00, 0x00, 0x13, 0x63, 0x6f, 0x6c, 0x72, 0x6e, 0x63, 0x6c, 0x78, 0x00,
        0x02, 0x00, 0x02, 0x00, 0x06, 0x80, 0x00, 0x00, 0x00, 0x0c, 0x63, 0x6c, 0x6c, 0x69, 0x00,
        0xcb, 0x00, 0x40, 0x00, 0x00, 0x00, 0x14, 0x69, 0x73, 0x70, 0x65, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x08, 0x00, 0x00, 0x00, 0x10, 0x00, 0x00, 0x00, 0x09, 0x69, 0x72, 0x6f,
        0x74, 0x01, 0x00, 0x00, 0x00, 0x10, 0x70, 0x69, 0x78, 0x69, 0x00, 0x00, 0x00, 0x00, 0x03,
        0x08, 0x08, 0x08, 0x00, 0x00, 0x00, 0x71, 0x68, 0x76, 0x63, 0x43, 0x01, 0x03, 0x70, 0x00,
        0x00, 0x00, 0xb0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x1e, 0xf0, 0x00, 0xfc, 0xfd, 0xf8, 0xf8,
        0x00, 0x00, 0x0b, 0x03, 0xa0, 0x00, 0x01, 0x00, 0x17, 0x40, 0x01, 0x0c, 0x01, 0xff, 0xff,
        0x03, 0x70, 0x00, 0x00, 0x03, 0x00, 0xb0, 0x00, 0x00, 0x03, 0x00, 0x00, 0x03, 0x00, 0x1e,
        0x70, 0x24, 0xa1, 0x00, 0x01, 0x00, 0x23, 0x42, 0x01, 0x01, 0x03, 0x70, 0x00, 0x00, 0x03,
        0x00, 0xb0, 0x00, 0x00, 0x03, 0x00, 0x00, 0x03, 0x00, 0x1e, 0xa0, 0x14, 0x20, 0x41, 0xc0,
        0x9b, 0x0c, 0xe2, 0x1e, 0xe4, 0x59, 0x54, 0xdc, 0x08, 0x08, 0x18, 0x02, 0xa2, 0x00, 0x01,
        0x00, 0x09, 0x44, 0x01, 0xc0, 0x61, 0x72, 0xc8, 0x40, 0x53, 0x24, 0x00, 0x00, 0x00, 0x19,
        0x69, 0x70, 0x6d, 0x61, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x01, 0x06,
        0x81, 0x02, 0x03, 0x05, 0x86, 0x84, 0x00, 0x00, 0x00, 0x1e, 0x69, 0x6c, 0x6f, 0x63, 0x00,
        0x00, 0x00, 0x00, 0x44, 0x00, 0x00, 0x01, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00,
        0x01, 0xba, 0x00, 0x00, 0x00, 0x55, 0x00, 0x00, 0x00, 0x01, 0x6d, 0x64, 0x61, 0x74, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x65, 0x00, 0x00, 0x00, 0x51, 0x28, 0x01, 0xaf, 0xa3,
        0x6b, 0x1a, 0x61, 0x53, 0xaa, 0x31, 0x46, 0x40, 0xc8, 0xb6, 0xce, 0x50, 0x94, 0xb9, 0xe3,
        0x5b, 0xe4, 0x7b, 0x8b, 0x2a, 0xd5, 0x51, 0x81, 0x66, 0x85, 0x7b, 0x5c, 0xfe, 0x34, 0x6a,
        0x78, 0x5b, 0x06, 0x27, 0x41, 0xfe, 0xbd, 0x54, 0xd9, 0x3a, 0x6a, 0xdf, 0x37, 0xe9, 0xfd,
        0xf1, 0x34, 0x03, 0xff, 0x68, 0x04, 0x25, 0x76, 0x42, 0x76, 0x15, 0x62, 0xa4, 0x4b, 0xff,
        0xac, 0xf2, 0xdf, 0xd4, 0x56, 0xbe, 0xf9, 0x35, 0x68, 0x0c, 0xd0, 0x23, 0x7c, 0xcc, 0xe7,
        0x8b, 0x62,
    ];

    #[test]
    fn detects_and_decodes_heic() {
        assert_eq!(
            McatKind::detect(Some(ROTATED_HEIC), None),
            Some(McatKind::Image)
        );
        assert_eq!(McatKind::from_ext("heic"), Some(McatKind::Image));
        assert_eq!(McatKind::from_mime("image/heic"), Some(McatKind::Image));

        ensure_heifer_hooks();
        let img = image::ImageReader::new(Cursor::new(ROTATED_HEIC))
            .with_guessed_format()
            .unwrap()
            .decode()
            .unwrap();
        assert_eq!((img.width(), img.height()), (16, 8));
    }
}
