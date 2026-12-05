use anyhow::Result;
use image::DynamicImage;
use reqwest::Url;
use std::io::Write;
use tempfile::NamedTempFile;

use super::McatFile;
use crate::{cdp::ChromeHeadless, prompter::RUNTIME};

pub fn html_to_image(source: &McatFile) -> Result<DynamicImage> {
    let (html, _, _) = encoding_rs::UTF_8.decode(&source.bytes);
    let mut tmp_file = NamedTempFile::with_suffix(".html")?;
    tmp_file.write_all(html.as_bytes())?;
    let url = Url::from_file_path(tmp_file.path())
        .map_err(|_| anyhow::anyhow!("failed to create url for chromium"))?;

    let img_bytes: Vec<u8> = RUNTIME.block_on(async {
        let browser = ChromeHeadless::new(url.as_str()).await?;
        browser.capture_screenshot().await
    })?;

    Ok(image::load_from_memory(&img_bytes)?)
}
