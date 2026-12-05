use super::McatFile;
use super::McatKind;
use anyhow::{Context, Result};
use hayro::{RenderCache, hayro_syntax::Pdf};
use image::DynamicImage;
use std::{fs, path::PathBuf, process::Command, sync::Arc};
use tempfile::NamedTempFile;

pub fn tex_to_pdf(file: &McatFile) -> Result<McatFile> {
    let (path, _temp_input) = input_path(file, ".tex")?;

    let temp_dir = tempfile::tempdir()?;
    let name = path.file_stem().context("no file stem")?.to_string_lossy();
    let temp_pdf = temp_dir.path().join(format!("{name}.pdf"));

    // try tectonic first
    let mut last_stderr = String::new();
    let compiled = match Command::new("tectonic")
        .args([
            "--outdir",
            &temp_dir.path().to_string_lossy(),
            &path.to_string_lossy(),
        ])
        .output()
    {
        Ok(o) if o.status.success() && temp_pdf.exists() => true,
        Ok(o) => {
            last_stderr = String::from_utf8_lossy(&o.stderr).into_owned();
            false
        }
        Err(_) => false,
    };

    // fallback to pdflatex
    let compiled = compiled
        || match Command::new("pdflatex")
            .args([
                &format!("-output-directory={}", temp_dir.path().to_string_lossy()),
                "-interaction=nonstopmode",
                &path.to_string_lossy(),
            ])
            .output()
        {
            Ok(o) if o.status.success() && temp_pdf.exists() => true,
            Ok(o) => {
                last_stderr = String::from_utf8_lossy(&o.stderr).into_owned();
                false
            }
            Err(_) => false,
        };

    if !compiled {
        if last_stderr.is_empty() {
            anyhow::bail!("failed to compile tex to pdf. install tectonic or pdflatex");
        } else {
            anyhow::bail!("failed to compile tex to pdf:\n{last_stderr}");
        }
    }

    Ok(pdf_file(file, fs::read(&temp_pdf)?))
}

pub fn typst_to_pdf(file: &McatFile) -> Result<McatFile> {
    let (path, _temp_input) = input_path(file, ".typ")?;

    let temp_pdf = NamedTempFile::with_suffix(".pdf")?;
    let output_path = temp_pdf.path().to_path_buf();

    let output = Command::new("typst")
        .args([
            "compile",
            "--format",
            "pdf",
            &path.to_string_lossy(),
            &output_path.to_string_lossy(),
        ])
        .output();

    match output {
        Ok(o) if o.status.success() && output_path.exists() => {}
        Ok(o) => {
            let stderr = String::from_utf8_lossy(&o.stderr);
            if stderr.is_empty() {
                anyhow::bail!("typst failed to compile");
            } else {
                anyhow::bail!("typst failed to compile:\n{stderr}");
            }
        }
        Err(_) => anyhow::bail!("failed to run typst. is it installed?"),
    }

    Ok(pdf_file(file, fs::read(&output_path)?))
}

fn render_pdf_page<'a>(
    pdf: &'a Pdf,
    page_index: usize,
    cache: Option<&'a RenderCache<'a>>,
) -> Result<DynamicImage> {
    let pages = pdf.pages();
    let page = pages
        .get(page_index)
        .context("PDF page index out of bounds")?;

    let render_settings = hayro::RenderSettings {
        bg_color: hayro::vello_cpu::color::AlphaColor::WHITE,
        ..Default::default()
    };
    let cache = match cache {
        Some(v) => v,
        None => &RenderCache::new(),
    };
    let pixmap = hayro::render(
        page,
        cache,
        &hayro::hayro_interpret::InterpreterSettings::default(),
        &render_settings,
    );

    let width = pixmap.width() as u32;
    let height = pixmap.height() as u32;
    let rgba: Vec<u8> = pixmap
        .data()
        .iter()
        .flat_map(|p| {
            let a = p.a;
            if a == 0 {
                [0, 0, 0, 0]
            } else {
                // unpremultiply
                let r = ((p.r as u16 * 255) / a as u16) as u8;
                let g = ((p.g as u16 * 255) / a as u16) as u8;
                let b = ((p.b as u16 * 255) / a as u16) as u8;
                [r, g, b, a]
            }
        })
        .collect();

    let img = image::RgbaImage::from_raw(width, height, rgba)
        .context("failed to create image from PDF pixmap")?;
    Ok(DynamicImage::ImageRgba8(img))
}

pub fn pdf_to_image(bytes: &[u8], page_index: usize) -> Result<DynamicImage> {
    let pdf = Pdf::new(Arc::new(bytes.to_vec()))
        .map_err(|e| anyhow::anyhow!("failed to load PDF: {e:?}"))?;
    render_pdf_page(&pdf, page_index, None)
}

pub fn pdf_to_album(bytes: &[u8]) -> Result<Vec<DynamicImage>> {
    let pdf = Pdf::new(Arc::new(bytes.to_vec()))
        .map_err(|e| anyhow::anyhow!("failed to load PDF: {e:?}"))?;
    let page_count = pdf.pages().len();
    let cache = RenderCache::new();
    (0..page_count)
        .map(|i| render_pdf_page(&pdf, i, Some(&cache)))
        .collect()
}

/// get the file path of the pdf or create temp file for it if just bytes
fn input_path(file: &McatFile, suffix: &str) -> Result<(PathBuf, Option<NamedTempFile>)> {
    if let Some(path) = &file.path {
        return Ok((path.clone(), None));
    }
    // latex refuses to write next to hidden files, have to put prefix
    let temp = tempfile::Builder::new()
        .prefix("mcat")
        .suffix(suffix)
        .tempfile()?;
    fs::write(temp.path(), &file.bytes)?;
    Ok((temp.path().to_path_buf(), Some(temp)))
}

/// the pdf file that was compiled out of `source`
fn pdf_file(source: &McatFile, bytes: Vec<u8>) -> McatFile {
    McatFile {
        bytes,
        kind: McatKind::Pdf,
        path: source.path.clone(),
        ext: Some("pdf".to_owned()),
        id: source.id.clone(),
    }
}
