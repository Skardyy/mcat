use anyhow::{Context, Result};
use infer::is_video as infer_is_video;
use rasteroid::RasterEncoder;
use std::io::Write;
use tempfile::NamedTempFile;
use tracing::debug;

use super::McatFile;
use crate::fetch_manager;

pub fn spawn_frames(
    file: &McatFile,
    enc: RasterEncoder,
    map: Option<u32>,
) -> Result<(Box<dyn Iterator<Item = rasteroid::VideoFrame>>, u32, u32)> {
    let mut command = fetch_manager::get_ffmpeg().context(
        "ffmpeg isn't installed. either install it manually, or call `mcat --fetch-ffmpeg`",
    )?;

    command.hwaccel("auto");
    let needs_loop = !matches!(
        enc,
        RasterEncoder::Kitty {
            animation_ext: true,
            ..
        }
    );
    if needs_loop {
        // kitty with the animation ext loops by itself, rasteroid impl
        command.arg("-stream_loop").arg("-1");
    }

    // -stream_loop has to seek back to the start, so make sure there is a file for it to loop
    // when needed
    let mut tmp: Option<NamedTempFile> = None;
    match &file.path {
        Some(path) => {
            command.input(path);
        }
        None if needs_loop => {
            let mut f = NamedTempFile::new()?;
            f.write_all(&file.bytes)?;
            f.flush()?;
            command.input(f.path());
            tmp = Some(f);
        }
        None => {
            command.input("pipe:0");
        }
    }
    command.no_audio();
    if let Some(idx) = map {
        command.arg("-map").arg(format!("0:{idx}"));
    }
    command.rawvideo();

    let mut child = command.spawn()?;

    if file.path.is_none() && tmp.is_none() {
        let stdin = child.take_stdin().context("failed to get ffmpeg stdin")?;
        let bytes = file.bytes.clone();
        std::thread::spawn(move || {
            let mut stdin = stdin;
            let _ = stdin.write_all(&bytes);
        });
    }

    let mut iter = child.iter()?;
    let meta = iter.collect_metadata()?;

    let out = meta
        .output_streams
        .iter()
        .find_map(|s| s.video_data())
        .context("no video stream in ffmpeg output")?;

    // a 1-fps pick is a still image, never a real track. only then look for a
    // better candidate: best resolution among the tracks that aren't stills.
    if map.is_none() && out.fps <= 1.0 {
        let better = meta
            .input_streams
            .iter()
            .filter_map(|s| s.video_data().map(|v| (s.stream_index, v)))
            .filter(|(_, v)| v.fps > 1.0)
            .max_by_key(|(_, v)| v.width * v.height);

        if let Some((idx, v)) = better {
            debug!(
                idx,
                fps = v.fps,
                w = v.width,
                h = v.height,
                "still image, remapping"
            );
            let _ = child.kill();
            return spawn_frames(file, enc, Some(idx));
        }
    }

    let (width, height) = (out.width, out.height);
    debug!(width, height, fps = out.fps, "reading frames");

    let frames = iter.filter_frames().map(move |f| {
        // the temp file must outlive ffmpeg
        let _keep = &tmp;
        let rgb = image::RgbImage::from_raw(f.width, f.height, f.data).unwrap_or_default();
        (image::DynamicImage::ImageRgb8(rgb), f.timestamp)
    });

    Ok((Box::new(frames), width, height))
}

pub fn is_video(buf: &[u8]) -> bool {
    if infer_is_video(buf) {
        return true;
    }

    // animated avif
    if buf.len() < 16 || &buf[4..8] != b"ftyp" {
        return false;
    }
    let Ok(size) = buf[0..4].try_into().map(u32::from_be_bytes) else {
        return false;
    };
    let end = (size as usize).clamp(16, buf.len());
    buf[8..end]
        .as_chunks::<4>()
        .0
        .iter()
        .any(|b| matches!(b, b"avis" | b"msf1"))
}
