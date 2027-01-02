use thiserror::Error;

#[derive(Debug, Error)]
pub enum RasterError {
    #[error(
        "Provided dimension is not a valid format. valid formats are: N%, Nc, Npx, N. 0 is not valid."
    )]
    InvalidDimensionFormat,
    #[error(
        "Provided size is not a valid format. valid format is: widthxheight e.g. 1920x1080, or 1920xauto, autox1080, autoxauto"
    )]
    InvalidSizeFormat,

    #[error("image error: {0}")]
    ImageError(#[from] image::ImageError),

    #[error("io error: {0}")]
    IoError(#[from] std::io::Error),

    #[error("Image width or height is 0")]
    EmptyImage,

    #[error("There is no video in this file")]
    EmptyVideo,

    #[error("Couldn't identify the image color type")]
    InvalidImage,

    #[cfg(all(unix, not(target_os = "android")))]
    #[error("shared memory error: {0}")]
    ShmemError(#[from] shared_memory_fork::ShmemError),

    #[cfg_attr(
        windows,
        error(
            "Playing videos needs libmpv-2.dll, get it from an mpv-dev build and put it next to the program or in your PATH"
        )
    )]
    #[cfg_attr(
        not(windows),
        error("Playing videos needs libmpv, install mpv (libmpv2 on debian and ubuntu)")
    )]
    MpvNotFound(#[from] libloading::Error),

    #[error("This is a static build, and those can't play videos")]
    MpvUnsupported,

    #[error("mpv error: {0}")]
    MpvError(String),

    #[error("resize error: {0}")]
    ResizeError(#[from] pic_scale::PicScaleError),
}
