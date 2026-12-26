pub mod archives;
pub mod docx;
pub mod error;
pub mod opendoc;
pub mod pptx;
pub mod sheets;

use std::{
    io::Read,
    iter,
    path::{Path, PathBuf},
};

use base64::Engine;
use flate2::read::GzDecoder;
use infer::{
    archive::{is_tar, is_zip},
    doc::{is_docx, is_pptx, is_xls, is_xlsx},
    is_app, is_audio, is_image as infer_is_image, is_video,
    odf::{is_odp, is_ods, is_odt},
};
use lzma_rust2::XzReader;

use crate::{archives::FileTree, error::ParsingError};

/// A file to be converted to markdown. Supports documents, spreadsheets, archives, and text.
/// See [`Self::from_bytes`] for the full list of formats.
pub struct MarkdownifyInput {
    pub bytes: Vec<u8>,

    pub id: String,
    pub path: Option<PathBuf>,
    pub ext: Option<String>,

    pub allow_inline_images: bool,
}

type Checker = fn(&[u8]) -> bool;
type Parser<'a> = &'a dyn Fn() -> Result<String, ParsingError>;

impl MarkdownifyInput {
    /// Wrapper around [`Self::from_bytes`] that reads the file and sets `ext` and `path` from the path.
    pub fn from_path(path: impl AsRef<Path>) -> Result<Self, ParsingError> {
        let path = path.as_ref();
        let bytes = std::fs::read(path).map_err(ParsingError::UnreadableFile)?;
        let mut input = Self::from_bytes(bytes, path.to_string_lossy().to_string())?;

        input.path = Some(path.to_path_buf());
        input.ext = path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_lowercase());
        Ok(input)
    }

    /// # Supported formats
    /// - **Documents**: docx, pptx, odt, odp
    /// - **Spreadsheets**: xlsx, xls, xlsm, xlsb, xla, xlam, ods, csv
    /// - **Archives**: tar, zip
    /// - **Text**: html, md
    ///
    /// # Fallbacks
    /// - **Images**: rendered inline as base64 if [`Self::allow_inline_images`] is set, otherwise as a link
    /// - **Audio/Video**: rendered as a media link
    /// - **Binary**: rendered as a binary link
    /// - **Other**: attempted as plain text and wrapped in a code block, with `ext` used as the
    ///   code block language hint if set via [`Self::set_ext`]
    ///
    /// # Extension only formats
    /// The following formats cannot be detected from magic bytes and require the file extension to be set via [`Self::set_ext`]:
    /// - **Spreadsheets**: csv, xlsm, xlsb, xla, xlam
    /// - **Text**: html, md
    ///
    /// To enable inline base64 image embedding, call [`Self::allow_inline_images`].
    ///
    /// Compressed inputs (gz, xz) are decompressed automatically before processing.
    pub fn from_bytes(bytes: impl Into<Vec<u8>>, id: String) -> Result<Self, ParsingError> {
        let bytes = bytes.into();
        // decompress if needed
        let bytes: Vec<u8> = if infer::archive::is_gz(&bytes) {
            let mut decoder = GzDecoder::new(bytes.as_slice());
            let mut out = Vec::new();
            decoder.read_to_end(&mut out)?;
            out
        } else if infer::archive::is_xz(&bytes) {
            let mut decoder = XzReader::new(bytes.as_slice(), true);
            let mut out = Vec::new();
            decoder.read_to_end(&mut out)?;
            out
        } else {
            bytes
        };

        Ok(Self {
            bytes,
            id,
            path: None,
            ext: None,
            allow_inline_images: false,
        })
    }

    /// Helps detection for formats that can't be identified by magic bytes alone (csv, html, md, etc).
    pub fn set_ext(&mut self, ext: String) {
        self.ext = Some(ext);
    }

    /// When `true`, images without a file path get inlined as base64 data URIs.
    /// Only useful when the output goes to a renderer, since base64 makes the markdown file unreadable.
    pub fn allow_inline_images(&mut self, val: bool) {
        self.allow_inline_images = val;
    }

    /// Detects the file format and converts it to markdown.
    /// Falls back to a fenced code block if the format is plain text.
    ///
    /// ```
    /// use markdownify::MarkdownifyInput;
    ///
    /// // plain text with extension wraps in a code block
    /// let mut input = MarkdownifyInput::from_bytes(b"fn main() {}".to_vec(), "test".into()).unwrap();
    /// input.set_ext("rs".into());
    /// assert_eq!(input.convert().unwrap(), "```rs\nfn main() {}\n```");
    ///
    /// // markdown passes through unchanged
    /// let mut input = MarkdownifyInput::from_bytes(b"# Hello".to_vec(), "test".into()).unwrap();
    /// input.set_ext("md".into());
    /// assert_eq!(input.convert().unwrap(), "# Hello");
    /// ```
    pub fn convert(&self) -> Result<String, ParsingError> {
        // add more here, also add ext checking in too
        let inline = self.allow_inline_images;
        let bytes = &self.bytes;
        let ext = self.ext.clone().unwrap_or_default();

        // special case for mermaid, since mmd is infested ext..
        let ext = if ext == "mmd" && is_mermaid(bytes) {
            "mermaid".to_owned()
        } else {
            ext
        };

        let handlers: &[(Checker, &[&str], Parser)] = &[
            (
                |_| false,
                &[
                    "apk", "ipa", "jar", "aar", "war", "ear", "deb", "rpm", "xpi", "crx", "nupkg",
                    "whl", "egg",
                ],
                &|| {
                    Ok(binary_fallback(
                        self.path.as_ref().map(|v| v.to_string_lossy()).as_deref(),
                        self.ext.as_deref(),
                    ))
                },
            ),
            (is_docx, &["docx", "docm", "dotx", "dotm"], &|| {
                docx::parse_docx(bytes, inline)
            }),
            (
                is_pptx,
                &["pptx", "pptm", "potx", "potm", "ppsx", "ppsm"],
                &|| pptx::parse_pptx(bytes, inline),
            ),
            (is_odt, &["odt", "ott", "odm", "oth"], &|| {
                opendoc::parse_opendoc(bytes, inline)
            }),
            (is_odp, &["odp", "otp"], &|| {
                opendoc::parse_opendoc(bytes, inline)
            }),
            (is_ods, &["ods", "ots"], &|| sheets::parse_sheets(bytes)),
            (is_xlsx, &["xlsx"], &|| sheets::parse_sheets(bytes)),
            (is_xls, &["xls"], &|| sheets::parse_sheets(bytes)),
            (is_zip, &["zip"], &|| archives::parse_zip(bytes, inline)),
            (is_tar, &["tar", "tgz", "txz"], &|| {
                archives::parse_tar(bytes, inline)
            }),
            (|_| false, &["csv", "tsv"], &|| sheets::parse_csv(bytes)),
            (
                |_| false,
                &["xlsm", "xlsb", "xla", "xlam", "xltx", "xltm"],
                &|| sheets::parse_sheets(bytes),
            ),
            (|_| false, &["html", "htm"], &|| {
                let html = parse_text(bytes)?;
                Ok(file_fallback(&html, Some("html")))
            }),
            (
                |_| false,
                &[
                    "md", "markdown", "mdown", "mkd", "mkdn", "mdwn", "mdx", "mdc", "qmd", "rmd",
                    "mmd",
                ],
                &|| parse_text(bytes),
            ),
        ];

        let result = handlers
            .iter()
            .find(|(check, exts, _)| check(bytes) || exts.contains(&ext.as_str()))
            .map(|(_, _, parse)| parse());

        if let Some(result) = result {
            Ok(result?)
        } else {
            if is_image(&self.bytes) {
                return Ok(image_fallback(
                    self.path.as_ref().map(|v| v.to_string_lossy()).as_deref(),
                    if self.allow_inline_images {
                        Some(&self.bytes)
                    } else {
                        None
                    },
                ));
            }
            if is_audio(&self.bytes) {
                return Ok(audio_fallback(
                    self.path.as_ref().map(|v| v.to_string_lossy()).as_deref(),
                ));
            }
            if is_video(&self.bytes) {
                return Ok(video_fallback(
                    self.path.as_ref().map(|v| v.to_string_lossy()).as_deref(),
                ));
            }
            if is_app(&self.bytes) {
                return Ok(binary_fallback(
                    self.path.as_ref().map(|v| v.to_string_lossy()).as_deref(),
                    self.ext.as_deref(),
                ));
            }
            // fallback for other images, just not supported by the image crate
            if infer_is_image(&self.bytes) {
                return Ok(image_fallback(
                    self.path.as_ref().map(|v| v.to_string_lossy()).as_deref(),
                    None,
                ));
            }

            // fallback
            match parse_text(&self.bytes) {
                Ok(text) => Ok(file_fallback(&text, self.ext.as_deref())),
                Err(_) => Ok(binary_fallback(
                    self.path.as_ref().map(|v| v.to_string_lossy()).as_deref(),
                    self.ext.as_deref(),
                )),
            }
        }
    }
}

// from the image crate, since its the only ones supported by the image crate, which most likely
// will later be used..
fn is_image(buffer: &[u8]) -> bool {
    const MAGIC: &[(&[u8], &[u8])] = &[
        (b"\x89PNG\r\n\x1a\n", b""),
        (&[0xff, 0xd8, 0xff], b""),
        (b"GIF89a", b""),
        (b"GIF87a", b""),
        (b"RIFF\0\0\0\0WEBP", b"\xFF\xFF\xFF\xFF\0\0\0\0"),
        (b"MM\x00*", b""),
        (b"II*\x00", b""),
        (b"DDS ", b""),
        (b"BM", b""),
        (&[0, 0, 1, 0], b""),
        (b"#?RADIANCE", b""),
        (b"\0\0\0\0ftypavif", b"\xFF\xFF\0\0"),
        (&[0x76, 0x2f, 0x31, 0x01], b""),
        (b"qoif", b""),
        (b"P1", b""),
        (b"P2", b""),
        (b"P3", b""),
        (b"P4", b""),
        (b"P5", b""),
        (b"P6", b""),
        (b"P7", b""),
        (b"farbfeld", b""),
    ];

    // adding this too, won't hurt..
    if infer::is_image(buffer) {
        return true;
    }

    for &(sig, mask) in MAGIC {
        if mask.is_empty() {
            if buffer.starts_with(sig) {
                return true;
            }
        } else if buffer.len() >= sig.len()
            && buffer
                .iter()
                .zip(sig)
                .zip(mask.iter().chain(iter::repeat(&0xFF)))
                .all(|((&b, &s), &m)| b & m == s)
        {
            return true;
        }
    }
    false
}

/// Converts multiple files into one markdown string with a file tree header.
/// Paths are made relative to their common root. Files without a path use their `id` instead.
/// Files that fail to convert are left out, and returned with their errors.
pub fn convert_files(
    files: Vec<MarkdownifyInput>,
) -> Result<(String, Vec<(String, ParsingError)>), ParsingError> {
    if files.is_empty() {
        return Ok((String::new(), Vec::new()));
    }
    let mut errors = Vec::new();

    let files: Vec<(String, MarkdownifyInput)> = files
        .into_iter()
        .map(|mut f| {
            // errors name the file as it was given
            let name = match &f.path {
                Some(p) => p.display().to_string(),
                None => f.id.clone(),
            };
            if let Some(p) = f.path {
                f.path = p.canonicalize().ok();
            }
            (name, f)
        })
        .collect();

    let common_root: PathBuf = files
        .iter()
        .filter_map(|(_, f)| f.path.as_ref()?.parent().map(|p| p.to_path_buf()))
        .fold(None::<PathBuf>, |acc, path| {
            Some(match acc {
                None => path,
                Some(common) => common
                    .components()
                    .zip(path.components())
                    .take_while(|(a, b)| a == b)
                    .map(|(a, _)| a)
                    .collect(),
            })
        })
        .unwrap_or_default();
    let common_root = if common_root.is_dir() {
        &common_root
    } else {
        common_root.parent().unwrap_or(&common_root)
    };

    let mut tree = FileTree::default();

    for (name, input) in files {
        let key = input
            .path
            .as_ref()
            .map(|p| {
                p.strip_prefix(common_root)
                    .unwrap_or(p)
                    .to_string_lossy()
                    .into_owned()
            })
            .unwrap_or_else(|| input.id.clone());

        // images are encoded while rendering, saves a copy of images that can be few mb
        if input.allow_inline_images && is_image(&input.bytes) {
            tree.add_image(key, input.bytes);
            continue;
        }

        match input.convert() {
            Ok(content) => tree.add_file(key, content),
            Err(e) => errors.push((name, e)),
        }
    }

    Ok((tree.render()?, errors))
}

fn parse_text(content: impl AsRef<[u8]>) -> Result<String, ParsingError> {
    let bytes = content.as_ref();
    let (res, encoding_used, had_errors) = encoding_rs::UTF_8.decode(bytes);
    if had_errors {
        return Err(ParsingError::ParsingError(format!(
            "Failed to decode using {:?}",
            encoding_used
        )));
    }

    Ok(res.into_owned())
}

fn file_fallback(content: &str, ext: Option<&str>) -> String {
    let ext = ext.unwrap_or("");
    let fence = code_fence(content);
    format!("{fence}{ext}\n{content}\n{fence}")
}

/// A backtick fence longer than any backtick run in `content`, so a ```
/// inside the file cannot close the code block early.
fn code_fence(content: &str) -> String {
    let longest = content.split(|c| c != '`').map(str::len).max().unwrap_or(0);
    "`".repeat(longest.max(2) + 1)
}

// Simd only exists on these two, it picks avx2/neon at runtime and falls back by itself
#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
pub(crate) fn base64_engine() -> base64::engine::Simd {
    base64::engine::Simd::standard(base64::engine::general_purpose::PAD)
}

#[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
pub(crate) fn base64_engine() -> base64::engine::GeneralPurpose {
    base64::engine::general_purpose::STANDARD
}

const IMAGE_PREFIX: &str = "![Image](data:image/png;base64,";

/// how much `push_inline_image` writes
pub(crate) fn inline_image_len(bytes: &[u8]) -> usize {
    IMAGE_PREFIX.len() + bytes.len().div_ceil(3) * 4 + 1
}

pub(crate) fn push_inline_image(out: &mut String, bytes: &[u8]) {
    out.push_str(IMAGE_PREFIX);
    base64_engine().encode_string(bytes, out);
    out.push(')');
}

fn image_fallback(path: Option<&str>, bytes: Option<&[u8]>) -> String {
    if let Some(bytes) = bytes {
        // encoded straight into the result, images are big enough for a second copy to show
        let mut out = String::with_capacity(inline_image_len(bytes));
        push_inline_image(&mut out, bytes);
        return out;
    }
    let path = path.unwrap_or("");
    format!("![Image]({path})")
}

fn video_fallback(path: Option<&str>) -> String {
    let path = path.unwrap_or("");
    format!("![Video]({path})")
}

fn audio_fallback(path: Option<&str>) -> String {
    let path = path.unwrap_or("");
    format!("<audio controls src=\"{path}\"></audio>")
}

fn binary_fallback(path: Option<&str>, ext: Option<&str>) -> String {
    let path = path.unwrap_or("");
    let ext = ext.unwrap_or("Bin");
    format!("[{ext} file]({path})")
}

#[rustfmt::skip]
fn is_mermaid(b: &[u8]) -> bool {
    const KEYWORDS: &[&str] = &[
        "graph", "flowchart", "sequenceDiagram", "classDiagram",
        "stateDiagram-v2", "stateDiagram", "erDiagram", "journey",
        "gantt", "pie", "gitGraph", "mindmap", "timeline",
        "quadrantChart", "requirementDiagram", "C4Context",
        "sankey-beta", "xychart-beta", "block-beta",
    ];

    let head = &b[..b.len().min(2048)];
    let s = String::from_utf8_lossy(head);
    let mut lines = s.lines().peekable();

    // skip YAML frontmatter
    if lines.peek().map(|l| l.trim()) == Some("---") {
        lines.next();
        for line in lines.by_ref() {
            if line.trim() == "---" {
                break;
            }
        }
    }

    for line in lines {
        let line = line.trim();
        if line.is_empty() || line.starts_with("%%") {
            continue;
        }

        // first token
        let first = line.split_whitespace().next().unwrap_or("");
        let first = first.split('(').next().unwrap_or(first);
        return KEYWORDS.contains(&first);
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn convert_with_ext(bytes: &[u8], ext: &str) -> String {
        let mut input = MarkdownifyInput::from_bytes(bytes.to_vec(), "t".into()).unwrap();
        input.set_ext(ext.into());
        input.convert().unwrap()
    }

    #[test]
    fn mmd_with_diagram_is_not_treated_as_markdown() {
        let out = convert_with_ext(b"graph TD\n  A --> B", "mmd");
        assert!(out.starts_with("```"));
        assert!(out.contains("graph TD"));
    }

    #[test]
    fn code_fence_is_longer_than_backtick_runs_in_the_file() {
        let src = b"doc = \"\"\"\n```python\nprint(1)\n```\n\"\"\"";
        let out = convert_with_ext(src, "py");
        assert_eq!(
            out,
            "````py\ndoc = \"\"\"\n```python\nprint(1)\n```\n\"\"\"\n````"
        );
    }

    #[test]
    fn html_fence_is_longer_than_backtick_runs_in_the_file() {
        let out = convert_with_ext(b"<pre>````</pre>", "html");
        assert_eq!(out, "`````html\n<pre>````</pre>\n`````");
    }

    #[test]
    fn mmd_with_mathpix_content_is_markdown() {
        let out = convert_with_ext(b"# Theorem\n\n\\( x^2 \\)", "mmd");
        assert_eq!(out, "# Theorem\n\n\\( x^2 \\)");
    }
}
