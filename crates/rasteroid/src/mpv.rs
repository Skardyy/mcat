use std::{
    ffi::{CStr, CString, OsStr, c_char, c_double, c_int, c_void},
    ptr::{null, null_mut},
    sync::OnceLock,
};

use image::RgbImage;
use libloading::Library;

use crate::error::RasterError;

#[cfg(target_os = "macos")]
const LIBRARY_NAMES: &[&str] = &[
    "libmpv.2.dylib",
    "/opt/homebrew/lib/libmpv.2.dylib",
    "/usr/local/lib/libmpv.2.dylib",
];
#[cfg(target_os = "windows")]
const LIBRARY_NAMES: &[&str] = &["libmpv-2.dll"];
#[cfg(target_os = "android")]
const LIBRARY_NAMES: &[&str] = &["libmpv.so"];
#[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "android")))]
const LIBRARY_NAMES: &[&str] = &["libmpv.so.2"];

const EVENT_NONE: c_int = 0;
const EVENT_SHUTDOWN: c_int = 1;
const EVENT_END_FILE: c_int = 7;
const EVENT_FILE_LOADED: c_int = 8;
const EVENT_PLAYBACK_RESTART: c_int = 21;
const EVENT_PROPERTY_CHANGE: c_int = 22;
const EVENT_HOOK: c_int = 25;

const FORMAT_FLAG: c_int = 3;
const FORMAT_DOUBLE: c_int = 5;

const RENDER_END: c_int = 0;
const RENDER_API_TYPE: c_int = 1;
const RENDER_NEXT_FRAME_INFO: c_int = 11;
const RENDER_BLOCK_FOR_TARGET_TIME: c_int = 12;
const RENDER_SW_SIZE: c_int = 17;
const RENDER_SW_FORMAT: c_int = 18;
const RENDER_SW_STRIDE: c_int = 19;
const RENDER_SW_POINTER: c_int = 20;
const RENDER_UPDATE_FRAME: u64 = 1;
const FRAME_INFO_REDRAW: u64 = 2;

#[derive(Clone, Copy)]
pub enum ObservedProperty {
    Width,
    Height,
    Position,
    Duration,
}

const OBSERVED_PROPERTIES: [(ObservedProperty, &CStr); 4] = [
    (ObservedProperty::Width, c"dwidth"),
    (ObservedProperty::Height, c"dheight"),
    (ObservedProperty::Position, c"time-pos"),
    (ObservedProperty::Duration, c"duration"),
];

const EVENT_WAIT_SECONDS: f64 = 0.001;
const PIXEL_ALIGNMENT: usize = 64;

#[repr(C)]
struct Handle {
    _opaque: [u8; 0],
}

#[repr(C)]
struct RenderContext {
    _opaque: [u8; 0],
}

#[repr(C)]
struct RenderParam {
    kind: c_int,
    data: *mut c_void,
}

#[repr(C)]
struct FrameInfo {
    flags: u64,
    target_time: i64,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Event {
    id: c_int,
    error: c_int,
    reply_userdata: u64,
    data: *mut c_void,
}

#[repr(C)]
struct EndFile {
    reason: c_int,
    error: c_int,
}

#[repr(C)]
struct PropertyChange {
    name: *const c_char,
    format: c_int,
    data: *mut c_void,
}

#[repr(C)]
struct Hook {
    name: *const c_char,
    id: u64,
}

#[repr(C, align(64))]
#[derive(Clone, Copy)]
struct PixelBlock([u8; PIXEL_ALIGNMENT]);

macro_rules! libmpv {
    ($($field:ident = $symbol:literal: fn($($arg:ty),*) $(-> $ret:ty)?;)*) => {
        struct LibMpv {
            $($field: unsafe extern "C" fn($($arg),*) $(-> $ret)?,)*
            _library: Library,
        }

        impl LibMpv {
            fn load_functions(library: Library) -> Result<Self, libloading::Error> {
                Ok(Self {
                    $($field: *unsafe { library.get($symbol) }?,)*
                    _library: library,
                })
            }
        }
    };
}

libmpv! {
    create = c"mpv_create": fn() -> *mut Handle;
    initialize = c"mpv_initialize": fn(*mut Handle) -> c_int;
    terminate_destroy = c"mpv_terminate_destroy": fn(*mut Handle);
    set_option_string = c"mpv_set_option_string": fn(*mut Handle, *const c_char, *const c_char) -> c_int;
    get_property = c"mpv_get_property": fn(*mut Handle, *const c_char, c_int, *mut c_void) -> c_int;
    command_async = c"mpv_command_async": fn(*mut Handle, u64, *mut *const c_char) -> c_int;
    set_property_async = c"mpv_set_property_async": fn(*mut Handle, u64, *const c_char, c_int, *mut c_void) -> c_int;
    set_property_string = c"mpv_set_property_string": fn(*mut Handle, *const c_char, *const c_char) -> c_int;
    hook_add = c"mpv_hook_add": fn(*mut Handle, u64, *const c_char, c_int) -> c_int;
    hook_continue = c"mpv_hook_continue": fn(*mut Handle, u64) -> c_int;
    observe_property = c"mpv_observe_property": fn(*mut Handle, u64, *const c_char, c_int) -> c_int;
    wait_event = c"mpv_wait_event": fn(*mut Handle, c_double) -> *mut Event;
    error_string = c"mpv_error_string": fn(c_int) -> *const c_char;
    render_context_create = c"mpv_render_context_create": fn(*mut *mut RenderContext, *mut Handle, *mut RenderParam) -> c_int;
    render_context_get_info = c"mpv_render_context_get_info": fn(*mut RenderContext, RenderParam) -> c_int;
    render_context_update = c"mpv_render_context_update": fn(*mut RenderContext) -> u64;
    render_context_render = c"mpv_render_context_render": fn(*mut RenderContext, *mut RenderParam) -> c_int;
    render_context_free = c"mpv_render_context_free": fn(*mut RenderContext);
}

impl LibMpv {
    fn load() -> Result<&'static Self, RasterError> {
        static LIBMPV: OnceLock<LibMpv> = OnceLock::new();

        if cfg!(all(target_env = "musl", target_feature = "crt-static")) {
            return Err(RasterError::MpvUnsupported);
        }
        if let Some(loaded) = LIBMPV.get() {
            return Ok(loaded);
        }

        let mut result = unsafe { Library::new(LIBRARY_NAMES[0]) };
        for name in &LIBRARY_NAMES[1..] {
            result = result.or_else(|_| unsafe { Library::new(*name) });
        }
        let libmpv = Self::load_functions(result?)?;
        Ok(LIBMPV.get_or_init(|| libmpv))
    }

    fn check_status(&self, status: c_int) -> Result<(), RasterError> {
        if status >= 0 {
            return Ok(());
        }
        let message = unsafe { CStr::from_ptr((self.error_string)(status)) };
        Err(RasterError::MpvError(message.to_string_lossy().into()))
    }
}

pub fn is_installed() -> bool {
    LibMpv::load().is_ok()
}

pub struct Mpv {
    lib: &'static LibMpv,
    handle: *mut Handle,
    render_context: *mut RenderContext,
    observed_values: [Option<f64>; OBSERVED_PROPERTIES.len()],
    pixels: Vec<PixelBlock>,
}

impl Mpv {
    fn new(options: &[(&CStr, &CStr)]) -> Result<Self, RasterError> {
        let lib = LibMpv::load()?;
        let handle = unsafe { (lib.create)() };
        if handle.is_null() {
            return Err(RasterError::MpvError("failed to create a player".into()));
        }
        let mut mpv = Self {
            lib,
            handle,
            render_context: null_mut(),
            observed_values: [None; OBSERVED_PROPERTIES.len()],
            pixels: Vec::new(),
        };

        // options
        let options = options.iter().chain(&[
            (c"vo", c"libmpv"),
            (c"hwdec", c"auto-copy-safe"),
            (c"osd-font-provider", c"none"),
        ]);
        for (name, value) in options {
            lib.check_status(unsafe {
                (lib.set_option_string)(handle, name.as_ptr(), value.as_ptr())
            })?;
        }
        lib.check_status(unsafe { (lib.initialize)(handle) })?;

        // observed properties
        for (property, name) in OBSERVED_PROPERTIES {
            lib.check_status(unsafe {
                (lib.observe_property)(handle, property as u64, name.as_ptr(), FORMAT_DOUBLE)
            })?;
        }

        // rotation
        lib.check_status(unsafe {
            (lib.set_option_string)(handle, c"video-rotate".as_ptr(), c"no".as_ptr())
        })?;
        lib.check_status(unsafe { (lib.hook_add)(handle, 0, c"on_preloaded".as_ptr(), 0) })?;

        // software renderer
        let mut params = [
            RenderParam {
                kind: RENDER_API_TYPE,
                data: c"sw".as_ptr() as *mut c_void,
            },
            RenderParam {
                kind: RENDER_END,
                data: null_mut(),
            },
        ];
        lib.check_status(unsafe {
            (lib.render_context_create)(&mut mpv.render_context, handle, params.as_mut_ptr())
        })?;

        Ok(mpv)
    }

    pub fn open(source: &OsStr, options: &[(&CStr, &CStr)]) -> Result<Self, RasterError> {
        let source = CString::new(source.as_encoded_bytes())
            .map_err(|e| RasterError::MpvError(e.to_string()))?;
        let mut mpv = Self::new(options)?;
        mpv.load_file(&source)?;
        Ok(mpv)
    }

    fn load_file(&mut self, source: &CStr) -> Result<(), RasterError> {
        self.send_command(&[c"loadfile", source])?;

        let mut is_first_frame_shown = false;
        while !is_first_frame_shown || self.video_size().is_none() {
            self.discard_new_frame()?;
            let event = self.next_event(EVENT_WAIT_SECONDS);
            match event.id {
                EVENT_FILE_LOADED if !self.has_video_track() => {
                    return Err(RasterError::EmptyVideo);
                }
                EVENT_PLAYBACK_RESTART => is_first_frame_shown = true,
                EVENT_HOOK => {
                    let hook = unsafe { &*(event.data as *const Hook) };
                    self.apply_rotation()?;
                    self.lib
                        .check_status(unsafe { (self.lib.hook_continue)(self.handle, hook.id) })?;
                }
                EVENT_END_FILE => {
                    let end = unsafe { &*(event.data as *const EndFile) };
                    self.lib.check_status(end.error)?;
                    return Err(RasterError::EmptyVideo);
                }
                EVENT_SHUTDOWN => return Err(RasterError::EmptyVideo),
                _ => {}
            }
        }
        Ok(())
    }

    pub fn send_command(&self, args: &[&CStr]) -> Result<(), RasterError> {
        let mut args: Vec<*const c_char> = args.iter().map(|arg| arg.as_ptr()).collect();
        args.push(null());
        self.lib
            .check_status(unsafe { (self.lib.command_async)(self.handle, 0, args.as_mut_ptr()) })
    }

    pub fn observed_value(&self, property: ObservedProperty) -> Option<f64> {
        self.observed_values[property as usize]
    }

    pub fn video_size(&self) -> Option<(u32, u32)> {
        let width = self.observed_value(ObservedProperty::Width)? as u32;
        let height = self.observed_value(ObservedProperty::Height)? as u32;
        (width > 0 && height > 0).then_some((width, height))
    }

    fn discard_new_frame(&mut self) -> Result<(), RasterError> {
        if self.has_new_frame() {
            self.render_to_rgb(1, 1)?;
        }
        Ok(())
    }

    fn has_video_track(&self) -> bool {
        self.read_number_property(c"current-tracks/video/id")
            .is_some()
    }

    fn apply_rotation(&self) -> Result<(), RasterError> {
        let track_count = self
            .read_number_property(c"track-list/count")
            .unwrap_or(0.0) as usize;
        let rotation = (0..track_count).find_map(|track| {
            let name = CString::new(format!("track-list/{track}/demux-rotation")).ok()?;
            self.read_number_property(&name)
        });
        let filter = match rotation.map(|degrees| degrees as u32) {
            Some(90) => c"lavfi=[transpose=clock]",
            Some(180) => c"lavfi=[hflip,vflip]",
            Some(270) => c"lavfi=[transpose=cclock]",
            _ => return Ok(()),
        };
        self.lib.check_status(unsafe {
            (self.lib.set_property_string)(self.handle, c"vf".as_ptr(), filter.as_ptr())
        })
    }

    fn read_number_property(&self, name: &CStr) -> Option<f64> {
        let mut value: c_double = 0.0;
        let status = unsafe {
            (self.lib.get_property)(
                self.handle,
                name.as_ptr(),
                FORMAT_DOUBLE,
                (&raw mut value).cast(),
            )
        };
        (status >= 0).then_some(value)
    }

    fn next_event(&mut self, timeout: f64) -> Event {
        let event = unsafe { *(self.lib.wait_event)(self.handle, timeout) };
        if event.id == EVENT_PROPERTY_CHANGE {
            let change = unsafe { &*(event.data as *const PropertyChange) };
            self.observed_values[event.reply_userdata as usize] = (change.format == FORMAT_DOUBLE)
                .then(|| unsafe { *(change.data as *const c_double) });
        }
        event
    }

    pub fn set_flag_property(&self, name: &CStr, value: bool) -> Result<(), RasterError> {
        let mut value = value as c_int;
        self.lib.check_status(unsafe {
            (self.lib.set_property_async)(
                self.handle,
                0,
                name.as_ptr(),
                FORMAT_FLAG,
                (&raw mut value).cast(),
            )
        })
    }

    pub fn has_ended(&self) -> bool {
        let mut has_ended: c_int = 0;
        let status = unsafe {
            (self.lib.get_property)(
                self.handle,
                c"eof-reached".as_ptr(),
                FORMAT_FLAG,
                (&raw mut has_ended).cast(),
            )
        };
        status < 0 || has_ended != 0
    }

    pub fn wait_for_event(&mut self) {
        self.next_event(EVENT_WAIT_SECONDS);
    }

    pub fn read_pending_events(&mut self) {
        while self.next_event(0.0).id != EVENT_NONE {}
    }

    pub fn has_new_frame(&self) -> bool {
        let flags = unsafe { (self.lib.render_context_update)(self.render_context) };
        flags & RENDER_UPDATE_FRAME != 0
    }

    pub fn is_new_frame_a_repaint(&self) -> bool {
        let mut info = FrameInfo {
            flags: 0,
            target_time: 0,
        };
        let param = RenderParam {
            kind: RENDER_NEXT_FRAME_INFO,
            data: (&raw mut info).cast(),
        };
        let status = unsafe { (self.lib.render_context_get_info)(self.render_context, param) };
        status >= 0 && info.flags & FRAME_INFO_REDRAW != 0
    }

    pub fn render_to_rgb(&mut self, width: u32, height: u32) -> Result<RgbImage, RasterError> {
        // aligned buffer
        let mut stride = (width as usize * 4).next_multiple_of(PIXEL_ALIGNMENT);
        let blocks = stride / PIXEL_ALIGNMENT * height as usize;
        self.pixels.resize(blocks, PixelBlock([0; PIXEL_ALIGNMENT]));

        // render
        let mut size = [width as c_int, height as c_int];
        let mut block_for_target_time: c_int = 0;
        let mut params = [
            RenderParam {
                kind: RENDER_SW_SIZE,
                data: (&raw mut size).cast(),
            },
            RenderParam {
                kind: RENDER_SW_FORMAT,
                data: c"rgb0".as_ptr() as *mut c_void,
            },
            RenderParam {
                kind: RENDER_SW_STRIDE,
                data: (&raw mut stride).cast(),
            },
            RenderParam {
                kind: RENDER_SW_POINTER,
                data: self.pixels.as_mut_ptr().cast(),
            },
            RenderParam {
                kind: RENDER_BLOCK_FOR_TARGET_TIME,
                data: (&raw mut block_for_target_time).cast(),
            },
            RenderParam {
                kind: RENDER_END,
                data: null_mut(),
            },
        ];
        self.lib.check_status(unsafe {
            (self.lib.render_context_render)(self.render_context, params.as_mut_ptr())
        })?;

        // rgb0 to rgb
        let mut rgb = Vec::with_capacity(width as usize * height as usize * 3);
        for row in self.pixels.chunks_exact(stride / PIXEL_ALIGNMENT) {
            let pixels = row.iter().flat_map(|block| block.0.as_chunks::<4>().0);
            for [r, g, b, _] in pixels.take(width as usize) {
                rgb.extend_from_slice(&[*r, *g, *b]);
            }
        }
        RgbImage::from_raw(width, height, rgb).ok_or(RasterError::InvalidImage)
    }
}

impl Drop for Mpv {
    fn drop(&mut self) {
        unsafe {
            if !self.render_context.is_null() {
                let _ = self.discard_new_frame();
                (self.lib.render_context_free)(self.render_context);
            }
            (self.lib.terminate_destroy)(self.handle);
        }
    }
}
