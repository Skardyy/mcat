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

// where the images come from
enum Source<'a> {
    // decoded on demand
    Files(&'a [McatFile]),
    // a single document, its pages come out all together
    Pages {
        name: String,
        path: Option<&'a Path>,
        pages: Vec<Arc<DynamicImage>>,
    },
}

// what to shrink an image to, for its thumbnail
pub struct ThumbnailSize {
    pub width: String,
    pub height: String,
    pub is_ascii: bool,
}

pub struct ImageStore<'a> {
    source: Source<'a>,
    config: &'a McatConfig,
    // the only images kept around, full ones are decoded when viewed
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
        // a document on its own shows all of its pages, many files are one image each
        let source = match files {
            [file] => Source::Pages {
                name: file.name(),
                path: file.path.as_deref(),
                pages: file.to_album(config)?.into_iter().map(Arc::new).collect(),
            },
            _ => Source::Files(files),
        };

        let len = match &source {
            Source::Files(files) => files.len(),
            Source::Pages { pages, .. } => pages.len(),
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

    pub fn name(&self, index: usize) -> String {
        match &self.source {
            Source::Files(files) => files[index].name(),
            // in an album the page number says more than the document's name
            Source::Pages { pages, .. } if pages.len() > 1 => format!("page {}", index + 1),
            Source::Pages { name, .. } => name.clone(),
        }
    }

    pub fn location(&self, index: usize) -> String {
        let (path, name) = match &self.source {
            Source::Files(files) => (files[index].path.as_deref(), files[index].name()),
            Source::Pages { path, name, .. } => (*path, name.clone()),
        };
        path.and_then(|path| std::path::absolute(path).ok())
            .map(|path| path.to_string_lossy().into_owned())
            .unwrap_or(name)
    }

    // why it couldn't be decoded, if it couldn't
    pub fn error(&self, index: usize) -> Option<String> {
        self.errors[index].get().map(|e| e.to_string())
    }

    // the full image, a placeholder if it's broken
    pub fn view(&self, index: usize) -> Arc<DynamicImage> {
        match &self.source {
            Source::Pages { pages, .. } => pages[index].clone(),
            // no point in trying a broken file again
            Source::Files(_) if self.errors[index].get().is_some() => placeholder(),
            Source::Files(files) => match files[index].to_image(self.config, false, false) {
                Ok(img) => Arc::new(img),
                Err(e) => {
                    let _ = self.errors[index].set(e);
                    placeholder()
                }
            },
        }
    }

    // whoever gets here first makes it, anyone else waits for it
    pub fn thumbnail(
        &self,
        index: usize,
        size: &ThumbnailSize,
        wininfo: &Wininfo,
    ) -> &DynamicImage {
        self.thumbnails[index].get_or_init(|| {
            self.view(index)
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

    // makes the thumbnails ahead of time, in the background
    pub fn prefetch_thumbnails<'scope>(
        &'scope self,
        scope: &'scope Scope<'scope, '_>,
        indices: Range<usize>,
        size: ThumbnailSize,
        wininfo: &'scope Wininfo,
    ) {
        if indices.clone().all(|i| self.thumbnails[i].get().is_some())
            || self.prefetching.swap(true, Ordering::Relaxed)
        {
            return;
        }
        scope.spawn(move || {
            self.prefetch_pool.install(|| {
                // one at a time, leaving the rest of the cores to the page on screen
                indices.into_par_iter().for_each(|index| {
                    if !self.stopped.load(Ordering::Relaxed) {
                        self.thumbnail(index, &size, wininfo);
                    }
                });
            });
            self.prefetching.store(false, Ordering::Relaxed);
        });
    }

    // lets quitting not wait for a whole page
    pub fn stop_prefetch(&self) {
        self.stopped.store(true, Ordering::Relaxed);
    }

    // what failed to decode along the way
    pub fn errors(&self) -> Vec<(String, &anyhow::Error)> {
        self.errors
            .iter()
            .enumerate()
            .filter_map(|(index, error)| Some((self.name(index), error.get()?)))
            .collect()
    }
}

// stands in for a broken file where an image is needed, the viewers draw `show_broken` instead
fn placeholder() -> Arc<DynamicImage> {
    Arc::new(DynamicImage::new_rgba8(16, 9))
}
