use std::{
    ops::Range,
    path::Path,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    thread::Scope,
};

use anyhow::Result;
use image::DynamicImage;
use rasteroid::{image_extended::InlineImage, term_misc::Wininfo};
use rayon::{
    ThreadPool, ThreadPoolBuilder,
    iter::{IntoParallelIterator, ParallelIterator},
};

use crate::{config::McatConfig, mcat_file::McatFile};

enum Source<'a> {
    ManyFiles(&'a [McatFile]),
    PagesOfOneFile {
        name: String,
        path: Option<&'a Path>,
        pages: Vec<Arc<DynamicImage>>,
    },
}

pub struct ThumbnailSize {
    pub width: String,
    pub height: String,
    pub is_ascii: bool,
}

pub struct ImageStore<'a> {
    source: Source<'a>,
    config: &'a McatConfig,
    thumbnails: Vec<OnceLock<DynamicImage>>,
    errors: Vec<OnceLock<anyhow::Error>>,
    // the prefetch must not decode on the global pool: the page's threads wait there
    // for its thumbnails, so it would have no thread left to finish them with
    prefetch_pool: ThreadPool,
    // only ever one prefetch in the pool, a second one could be picked up by the
    // first mid decode and wait on the very thumbnail that one is making
    prefetching: AtomicBool,
    stopped: AtomicBool,
}

impl<'a> ImageStore<'a> {
    pub fn new(files: &'a [McatFile], config: &'a McatConfig) -> Result<Self> {
        // source
        let source = match files {
            [file] => Source::PagesOfOneFile {
                name: file.name(),
                path: file.path.as_deref(),
                pages: file.to_album(config)?.into_iter().map(Arc::new).collect(),
            },
            _ => Source::ManyFiles(files),
        };

        let len = match &source {
            Source::ManyFiles(files) => files.len(),
            Source::PagesOfOneFile { pages, .. } => pages.len(),
        };

        Ok(Self {
            thumbnails: (0..len).map(|_| OnceLock::new()).collect(),
            errors: (0..len).map(|_| OnceLock::new()).collect(),
            source,
            config,
            prefetch_pool: ThreadPoolBuilder::new().build()?,
            prefetching: AtomicBool::new(false),
            stopped: AtomicBool::new(false),
        })
    }

    pub fn len(&self) -> usize {
        self.thumbnails.len()
    }

    pub fn display_name(&self, index: usize) -> String {
        match &self.source {
            Source::ManyFiles(files) => files[index].name(),
            Source::PagesOfOneFile { pages, .. } if pages.len() > 1 => {
                format!("page {}", index + 1)
            }
            Source::PagesOfOneFile { name, .. } => name.clone(),
        }
    }

    pub fn absolute_path_or_name(&self, index: usize) -> String {
        let (path, name) = match &self.source {
            Source::ManyFiles(files) => (files[index].path.as_deref(), files[index].name()),
            Source::PagesOfOneFile { path, name, .. } => (*path, name.clone()),
        };
        path.and_then(|path| std::path::absolute(path).ok())
            .map(|path| path.to_string_lossy().into_owned())
            .unwrap_or(name)
    }

    pub fn decode_error(&self, index: usize) -> Option<String> {
        self.errors[index].get().map(|e| e.to_string())
    }

    fn is_known_broken(&self, index: usize) -> bool {
        self.errors[index].get().is_some()
    }

    pub fn decode_or_placeholder(&self, index: usize) -> Arc<DynamicImage> {
        match &self.source {
            Source::PagesOfOneFile { pages, .. } => pages[index].clone(),
            Source::ManyFiles(_) if self.is_known_broken(index) => broken_placeholder(),
            Source::ManyFiles(files) => match files[index].to_image(self.config, false, false) {
                Ok(img) => Arc::new(img),
                Err(e) => {
                    let _ = self.errors[index].set(e);
                    broken_placeholder()
                }
            },
        }
    }

    pub fn load_thumbnail(
        &self,
        index: usize,
        size: &ThumbnailSize,
        wininfo: &Wininfo,
    ) -> &DynamicImage {
        self.thumbnails[index].get_or_init(|| {
            self.decode_or_placeholder(index)
                .resize_plus(
                    wininfo,
                    Some(&size.width),
                    Some(&size.height),
                    size.is_ascii,
                    true,
                )
                .unwrap_or_else(|e| {
                    let _ = self.errors[index].set(e.into());
                    DynamicImage::new_rgba8(16, 9)
                })
        })
    }

    pub fn prefetch_thumbnails<'scope>(
        &'scope self,
        scope: &'scope Scope<'scope, '_>,
        indices: Range<usize>,
        size: ThumbnailSize,
        wininfo: &'scope Wininfo,
    ) {
        // already loaded or running
        let all_loaded = indices.clone().all(|i| self.thumbnails[i].get().is_some());
        if all_loaded || self.prefetching.swap(true, Ordering::Relaxed) {
            return;
        }

        // background
        scope.spawn(move || {
            self.prefetch_pool.install(|| {
                indices.into_par_iter().for_each(|index| {
                    if !self.stopped.load(Ordering::Relaxed) {
                        self.load_thumbnail(index, &size, wininfo);
                    }
                });
            });
            self.prefetching.store(false, Ordering::Relaxed);
        });
    }

    pub fn stop_prefetch(&self) {
        self.stopped.store(true, Ordering::Relaxed);
    }

    pub fn decode_errors(&self) -> Vec<(String, &anyhow::Error)> {
        self.errors
            .iter()
            .enumerate()
            .filter_map(|(index, error)| Some((self.display_name(index), error.get()?)))
            .collect()
    }
}

fn broken_placeholder() -> Arc<DynamicImage> {
    Arc::new(DynamicImage::new_rgba8(16, 9))
}
