//! Video decoded by the hardware of a phone or TV. The pictures stay in the memory of
//! the graphics processor, which also changes their size and colours: the main
//! processor of a TV is too slow for that.

use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::{c_char, c_void, CStr, CString};
use std::num::NonZeroU32;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use dh_media::decode::shown_size;
use dh_media::dhav::VideoCodec;
use glow::HasContext;
use ndk::hardware_buffer::HardwareBufferUsage;
use ndk::media::image_reader::{AcquireResult, Image, ImageFormat, ImageReader};
use ndk::media::media_codec::{
    DequeuedInputBufferResult, DequeuedOutputBufferInfoResult, MediaCodec, MediaCodecDirection,
};
use ndk::media::media_format::MediaFormat;
use slint::{BorrowedOpenGLTextureBuilder, GraphicsAPI, Rgba8Pixel, SharedPixelBuffer};

use crate::engine::{Event, Sink};
use crate::system::android;

/// Pictures that a decoder may be ahead of the window.
const AHEAD: u32 = 2;
/// The decoder gave no picture for so long that something must be wrong.
const STALLED: Duration = Duration::from_secs(2);

/// The window can show such pictures.
static READY: AtomicBool = AtomicBool::new(false);

/// Counts the decoders that were given back, or might be available now.
static GIVEN_BACK: AtomicU32 = AtomicU32::new(0);

/// Asking again for a decoder makes sense only when this has changed.
pub fn given_back() -> u32 {
    GIVEN_BACK.load(Relaxed)
}

/// Between the decoder of one camera and the window.
pub struct Frames {
    reader: Mutex<ImageReader>,
    waiting: AtomicU32,
    /// The next one is to be saved.
    full: AtomicBool,
    shape: Option<(u32, u32)>,
}

// SAFETY: Android allows the use of a reader from any thread, one at a time, which the
// lock makes sure of.
unsafe impl Send for Frames {}
unsafe impl Sync for Frames {}

pub struct Decoder {
    codec: MediaCodec,
    frames: Arc<Frames>,
    kind: VideoCodec,
    sent: i64,
    last: Instant,
    _give_back: GiveBack, // after `codec`
}

/// The caller goes on with another decoder.
#[derive(Debug)]
pub struct Failed;

impl<E: std::error::Error> From<E> for Failed {
    fn from(_: E) -> Self {
        Self
    }
}

impl Decoder {
    /// None when the device cannot do it, for example because all of its decoders are
    /// in use.
    pub fn new(
        camera: usize,
        kind: VideoCodec,
        size: Option<(u16, u16)>,
        shape: Option<(u32, u32)>,
        sink: &Arc<dyn Sink>,
    ) -> Option<Self> {
        let mime = match kind {
            VideoCodec::H264 => "video/avc",
            VideoCodec::H265 => "video/hevc",
            _ => return None,
        };
        if !READY.load(Relaxed) {
            return None;
        }
        // Only a first guess: the decoder reads the real size from the video.
        let (width, height) = size.map_or((1920, 1080), |(w, h)| (w.into(), h.into()));
        let usage = HardwareBufferUsage::GPU_SAMPLED_IMAGE;
        let mut reader =
            ImageReader::new_with_usage(width, height, ImageFormat::PRIVATE, usage, 5).ok()?;
        let listener = sink.clone();
        reader
            .set_image_listener(Box::new(move |_| listener(Event::Fresh)))
            .ok()?;
        let mut format = MediaFormat::new();
        format.set_str("mime", mime);
        format.set_i32("width", width);
        format.set_i32("height", height);
        format.set_i32("max-input-size", 4 << 20);
        // Live video should not wait inside the decoder. Older systems ignore it.
        format.set_i32("low-latency", 1);
        format.set_i32("priority", 0);
        // By its name: when all of these are in use, Android would offer one of its own
        // that is slower than FFmpeg.
        let codec = MediaCodec::from_codec_name(&android()?.decoder(mime)?)?;
        let window = reader.window().ok()?;
        codec
            .configure(&format, Some(&window), MediaCodecDirection::Decoder)
            .ok()?;
        codec.start().ok()?;
        let frames = Arc::new(Frames {
            reader: Mutex::new(reader),
            waiting: AtomicU32::new(0),
            full: AtomicBool::new(false),
            shape,
        });
        sink(Event::Surface {
            camera,
            frames: frames.clone(),
        });
        Some(Self {
            codec,
            frames,
            kind,
            sent: 0,
            last: Instant::now(),
            _give_back: GiveBack,
        })
    }

    pub fn codec(&self) -> VideoCodec {
        self.kind
    }

    /// Decode one frame's data. True when a picture went to the window. `full` marks
    /// the next one as wanted in its full size.
    pub fn decode(&mut self, data: &[u8], show: bool, full: bool) -> Result<bool, Failed> {
        if full {
            self.frames.full.store(true, Relaxed);
        }
        let mut shown = false;
        loop {
            match self.codec.dequeue_input_buffer(Duration::from_millis(5))? {
                DequeuedInputBufferResult::Buffer(mut buffer) => {
                    let to = buffer.buffer_mut();
                    let to = to.get_mut(..data.len()).ok_or(Failed)?;
                    for (to, from) in to.iter_mut().zip(data) {
                        to.write(*from);
                    }
                    // Only the order of these times counts.
                    let time = self.sent as u64 * 40_000;
                    self.codec
                        .queue_input_buffer(buffer, 0, data.len(), time, 0)?;
                    self.sent += 1;
                    break;
                }
                DequeuedInputBufferResult::TryAgainLater => shown |= self.release(show)?,
            }
            self.check()?;
        }
        shown |= self.release(show)?;
        self.check()?;
        Ok(shown)
    }

    fn check(&self) -> Result<(), Failed> {
        // The first pictures of a stream may be late.
        let stalled = self.sent > 25 && self.last.elapsed() > STALLED;
        (!stalled).then_some(()).ok_or(Failed)
    }

    /// Give the pictures that are ready to the window, or drop them.
    fn release(&mut self, show: bool) -> Result<bool, Failed> {
        let mut shown = false;
        let mut patience = Duration::from_millis(8);
        loop {
            match self.codec.dequeue_output_buffer(patience)? {
                DequeuedOutputBufferInfoResult::Buffer(buffer) => {
                    // A decoder that waits for the window would stop.
                    let show = show && self.frames.waiting.load(Relaxed) < AHEAD;
                    if show {
                        self.frames.waiting.fetch_add(1, Relaxed);
                    }
                    self.codec.release_output_buffer(buffer, show)?;
                    self.last = Instant::now();
                    shown |= show;
                }
                DequeuedOutputBufferInfoResult::TryAgainLater => return Ok(shown),
                _ => continue,
            }
            patience = Duration::ZERO;
        }
    }
}

impl Drop for Decoder {
    fn drop(&mut self) {
        let _ = self.codec.stop();
    }
}

/// Counts when the decoder is really gone.
struct GiveBack;

impl Drop for GiveBack {
    fn drop(&mut self) {
        GIVEN_BACK.fetch_add(1, Relaxed);
    }
}

type Pixels = SharedPixelBuffer<Rgba8Pixel>;

/// A picture that is ready to be shown.
pub struct Drawn {
    pub camera: usize,
    pub image: slint::Image,
    /// To be saved, in full size.
    pub full: Option<Pixels>,
}

/// The window's side. All of it runs while the window is being drawn.
#[derive(Default)]
pub struct Painter {
    cameras: RefCell<HashMap<usize, Shown>>,
    brush: RefCell<Option<Brush>>,
}

struct Shown {
    /// Used by the graphics processor until the next one comes. Before `frames`, to
    /// which it belongs.
    held: Option<Image>,
    frames: Arc<Frames>,
    /// Two, because Slint draws a picture again only if it is another one.
    textures: [Option<Texture>; 2],
}

#[derive(Clone, Copy)]
struct Texture {
    id: glow::NativeTexture,
    size: (u32, u32),
}

impl Painter {
    /// A new decoder for a camera. Its last picture stays until there is another.
    pub fn attach(&self, camera: usize, frames: Arc<Frames>) {
        let mut cameras = self.cameras.borrow_mut();
        let textures = cameras.remove(&camera).map_or([None; 2], |s| s.textures);
        let shown = Shown {
            held: None,
            frames,
            textures,
        };
        cameras.insert(camera, shown);
    }

    /// The window gets its surface.
    pub fn set_up(&self, api: &GraphicsAPI) {
        let GraphicsAPI::NativeOpenGL { get_proc_address } = api else {
            return;
        };
        let load = |name: &CStr| get_proc_address(name);
        // SAFETY: Slint has made its context current, and the functions are from it.
        let brush = unsafe { Brush::new(glow::Context::from_loader_function_cstr(load)) };
        READY.store(brush.is_some(), Relaxed);
        GIVEN_BACK.fetch_add(1, Relaxed);
        self.brush.replace(brush);
    }

    /// The window loses its surface, and with it all textures.
    pub fn tear_down(&self) {
        READY.store(false, Relaxed);
        self.brush.replace(None);
        for shown in self.cameras.borrow_mut().values_mut() {
            shown.textures = [None; 2];
        }
    }

    /// Prepare the pictures that have come since the last time. `size` tells how large
    /// a camera is shown.
    pub fn paint(&self, size: impl Fn(usize) -> (u32, u32)) -> Vec<Drawn> {
        let brush = self.brush.borrow();
        let Some(brush) = &*brush else {
            return Vec::new();
        };
        let mut drawn = Vec::new();
        for (&camera, shown) in self.cameras.borrow_mut().iter_mut() {
            let frames = &shown.frames;
            let newest = frames.reader.lock().expect("reader lock");
            let Ok(AcquireResult::Image(image)) = newest.acquire_latest_image() else {
                continue;
            };
            drop(newest);
            frames.waiting.store(0, Relaxed);
            let max = size(camera);
            if max.0 > 0 {
                let full = frames.full.swap(false, Relaxed);
                // SAFETY: called while Slint draws, so that its context is current.
                let made =
                    unsafe { brush.draw(&image, frames.shape, max, &mut shown.textures, full) };
                if let Some((image, full)) = made {
                    drawn.push(Drawn {
                        camera,
                        image,
                        full,
                    });
                }
            }
            shown.held = Some(image);
        }
        drawn
    }
}

const EXTERNAL: u32 = 0x8D65; // GL_TEXTURE_EXTERNAL_OES
const NATIVE_BUFFER: u32 = 0x3140; // EGL_NATIVE_BUFFER_ANDROID
const NONE: i32 = 0x3038; // EGL_NONE

type NativeClientBuffer = unsafe extern "C" fn(*const c_void) -> *mut c_void;
type CreateImage =
    unsafe extern "C" fn(*mut c_void, *mut c_void, u32, *mut c_void, *const i32) -> *mut c_void;
type DestroyImage = unsafe extern "C" fn(*mut c_void, *mut c_void) -> u32;
type ImageTarget = unsafe extern "C" fn(u32, *mut c_void);

#[link(name = "EGL")]
extern "C" {
    fn eglGetProcAddress(name: *const c_char) -> *const c_void;
    fn eglGetCurrentDisplay() -> *mut c_void;
}

/// Finds a function of the graphics driver.
///
/// # Safety
/// `F` must be the type of that function.
unsafe fn function<F: Copy>(name: &str) -> Option<F> {
    let name = CString::new(name).ok()?;
    let found = eglGetProcAddress(name.as_ptr());
    (!found.is_null()).then(|| std::mem::transmute_copy(&found))
}

const VERTEX: &str = "#version 300 es
uniform vec2 part;
out vec2 at;
void main() {
    vec2 p = vec2(gl_VertexID & 1, gl_VertexID >> 1);
    at = p * part;
    gl_Position = vec4(p * 2.0 - 1.0, 0.0, 1.0);
}";

// Four places of the video for each point, or small pictures would flicker.
const FRAGMENT: &str = "#version 300 es
#extension GL_OES_EGL_image_external_essl3 : require
precision mediump float;
uniform samplerExternalOES video;
uniform highp vec2 point;
in highp vec2 at;
out vec4 color;
void main() {
    highp vec2 d = point * 0.25;
    vec3 sum = texture(video, at + d).rgb + texture(video, at - d).rgb
        + texture(video, at + vec2(d.x, -d.y)).rgb + texture(video, at + vec2(-d.x, d.y)).rgb;
    color = vec4(sum * 0.25, 1.0);
}";

struct Brush {
    gl: glow::Context,
    program: glow::NativeProgram,
    part: Option<glow::NativeUniformLocation>,
    point: Option<glow::NativeUniformLocation>,
    corners: glow::NativeVertexArray,
    target: glow::NativeFramebuffer,
    video: glow::NativeTexture,
    client_buffer: NativeClientBuffer,
    create_image: CreateImage,
    destroy_image: DestroyImage,
    image_target: ImageTarget,
}

impl Brush {
    unsafe fn new(gl: glow::Context) -> Option<Self> {
        let client_buffer = function("eglGetNativeClientBufferANDROID")?;
        let create_image = function("eglCreateImageKHR")?;
        let destroy_image = function("eglDestroyImageKHR")?;
        let image_target = function("glEGLImageTargetTexture2DOES")?;
        let program = gl.create_program().ok()?;
        for (kind, source) in [
            (glow::VERTEX_SHADER, VERTEX),
            (glow::FRAGMENT_SHADER, FRAGMENT),
        ] {
            let shader = gl.create_shader(kind).ok()?;
            gl.shader_source(shader, source);
            gl.compile_shader(shader);
            gl.attach_shader(program, shader);
            gl.delete_shader(shader);
        }
        gl.link_program(program);
        if !gl.get_program_link_status(program) {
            return None;
        }
        Some(Self {
            part: gl.get_uniform_location(program, "part"),
            point: gl.get_uniform_location(program, "point"),
            corners: gl.create_vertex_array().ok()?,
            target: gl.create_framebuffer().ok()?,
            video: gl.create_texture().ok()?,
            program,
            client_buffer,
            create_image,
            destroy_image,
            image_target,
            gl,
        })
    }

    /// Draw a picture of the video into the texture that is not on the screen.
    unsafe fn draw(
        &self,
        image: &Image,
        shape: Option<(u32, u32)>,
        max: (u32, u32),
        textures: &mut [Option<Texture>; 2],
        full: bool,
    ) -> Option<(slint::Image, Option<Pixels>)> {
        let buffer = image.hardware_buffer().ok()?;
        let whole = buffer.describe();
        // The memory is often a little larger than the picture.
        let crop = image.crop_rect().ok()?;
        let (w, h) = (crop.right - crop.left, crop.bottom - crop.top);
        let (w, h) = if w > 0 && h > 0 {
            (w as u32, h as u32)
        } else {
            (whole.width, whole.height)
        };
        let part = (
            w as f32 / whole.width.max(1) as f32,
            h as f32 / whole.height.max(1) as f32,
        );
        let display = eglGetCurrentDisplay();
        let client = (self.client_buffer)(buffer.as_ptr().cast());
        let none = std::ptr::null_mut();
        let source = (self.create_image)(display, none, NATIVE_BUFFER, client, [NONE].as_ptr());
        if source.is_null() {
            return None;
        }
        let before = State::save(&self.gl);
        let gl = &self.gl;
        gl.active_texture(glow::TEXTURE0);
        let bound = Bound::save(gl);
        gl.bind_texture(EXTERNAL, Some(self.video));
        (self.image_target)(EXTERNAL, source);
        for (what, value) in [
            (glow::TEXTURE_MIN_FILTER, glow::LINEAR),
            (glow::TEXTURE_MAG_FILTER, glow::LINEAR),
            (glow::TEXTURE_WRAP_S, glow::CLAMP_TO_EDGE),
            (glow::TEXTURE_WRAP_T, glow::CLAMP_TO_EDGE),
        ] {
            gl.tex_parameter_i32(EXTERNAL, what, value as i32);
        }
        gl.use_program(Some(self.program));
        gl.bind_vertex_array(Some(self.corners));
        gl.bind_framebuffer(glow::FRAMEBUFFER, Some(self.target));
        for off in [glow::BLEND, glow::SCISSOR_TEST, glow::STENCIL_TEST] {
            gl.disable(off);
        }
        gl.color_mask(true, true, true, true);
        gl.uniform_2_f32(self.part.as_ref(), part.0, part.1);

        let saved = full.then(|| {
            let size = shown_size((w, h), shape, crate::engine::FULL);
            let mut own = None;
            self.fill(&mut own, size, part)?;
            let mut pixels = Pixels::new(size.0, size.1);
            gl.pixel_store_i32(glow::PACK_ALIGNMENT, 4);
            let to = glow::PixelPackData::Slice(Some(pixels.make_mut_bytes()));
            gl.read_pixels(
                0,
                0,
                size.0 as i32,
                size.1 as i32,
                glow::RGBA,
                glow::UNSIGNED_BYTE,
                to,
            );
            if let Some(own) = own {
                gl.delete_texture(own.id);
            }
            Some(pixels)
        });
        textures.swap(0, 1);
        let size = shown_size((w, h), shape, max);
        let made = self.fill(&mut textures[0], size, part);

        bound.restore(gl);
        before.restore(gl);
        (self.destroy_image)(display, source);
        let id: NonZeroU32 = made?.0;
        // The texture lives until the next but one picture, or the end of the window.
        let image = BorrowedOpenGLTextureBuilder::new_gl_2d_rgba_texture(id, size.into()).build();
        Some((image, saved.flatten()))
    }

    /// Draw the video into a texture of this size.
    unsafe fn fill(
        &self,
        texture: &mut Option<Texture>,
        size: (u32, u32),
        part: (f32, f32),
    ) -> Option<glow::NativeTexture> {
        let gl = &self.gl;
        let (w, h) = (size.0 as i32, size.1 as i32);
        if let Some(old) = texture.take_if(|t| t.size != size) {
            gl.delete_texture(old.id);
        }
        let id = match texture {
            Some(t) => t.id,
            None => {
                let id = gl.create_texture().ok()?;
                gl.bind_texture(glow::TEXTURE_2D, Some(id));
                gl.tex_storage_2d(glow::TEXTURE_2D, 1, glow::RGBA8, w, h);
                *texture = Some(Texture { id, size });
                id
            }
        };
        let (to, at) = (glow::FRAMEBUFFER, glow::COLOR_ATTACHMENT0);
        gl.framebuffer_texture_2d(to, at, glow::TEXTURE_2D, Some(id), 0);
        gl.viewport(0, 0, w, h);
        gl.uniform_2_f32(self.point.as_ref(), part.0 / w as f32, part.1 / h as f32);
        gl.draw_arrays(glow::TRIANGLE_STRIP, 0, 4);
        Some(id)
    }
}

/// Slint does not expect anyone else to change these.
struct State {
    program: Option<glow::NativeProgram>,
    corners: Option<glow::NativeVertexArray>,
    draw: Option<glow::NativeFramebuffer>,
    read: Option<glow::NativeFramebuffer>,
    unit: u32,
    viewport: [i32; 4],
    enabled: [(u32, bool); 3],
    mask: [bool; 4],
    pack: i32,
}

impl State {
    unsafe fn save(gl: &glow::Context) -> Self {
        let mut viewport = [0; 4];
        gl.get_parameter_i32_slice(glow::VIEWPORT, &mut viewport);
        Self {
            program: gl.get_parameter_program(glow::CURRENT_PROGRAM),
            corners: gl.get_parameter_vertex_array(glow::VERTEX_ARRAY_BINDING),
            draw: gl.get_parameter_framebuffer(glow::DRAW_FRAMEBUFFER_BINDING),
            read: gl.get_parameter_framebuffer(glow::READ_FRAMEBUFFER_BINDING),
            unit: gl.get_parameter_i32(glow::ACTIVE_TEXTURE) as u32,
            viewport,
            enabled: [glow::BLEND, glow::SCISSOR_TEST, glow::STENCIL_TEST]
                .map(|what| (what, gl.is_enabled(what))),
            mask: gl.get_parameter_bool_array(glow::COLOR_WRITEMASK),
            pack: gl.get_parameter_i32(glow::PACK_ALIGNMENT),
        }
    }

    unsafe fn restore(self, gl: &glow::Context) {
        gl.use_program(self.program);
        gl.bind_vertex_array(self.corners);
        gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, self.draw);
        gl.bind_framebuffer(glow::READ_FRAMEBUFFER, self.read);
        gl.active_texture(self.unit);
        let [x, y, w, h] = self.viewport;
        gl.viewport(x, y, w, h);
        for (what, _) in self.enabled.into_iter().filter(|e| e.1) {
            gl.enable(what);
        }
        let [r, g, b, a] = self.mask;
        gl.color_mask(r, g, b, a);
        gl.pixel_store_i32(glow::PACK_ALIGNMENT, self.pack);
    }
}

/// What the first texture unit had.
struct Bound {
    flat: Option<glow::NativeTexture>,
    external: Option<glow::NativeTexture>,
}

impl Bound {
    unsafe fn save(gl: &glow::Context) -> Self {
        Self {
            flat: gl.get_parameter_texture(glow::TEXTURE_BINDING_2D),
            external: gl.get_parameter_texture(0x8D67), // GL_TEXTURE_BINDING_EXTERNAL_OES
        }
    }

    unsafe fn restore(self, gl: &glow::Context) {
        gl.bind_texture(glow::TEXTURE_2D, self.flat);
        gl.bind_texture(EXTERNAL, self.external);
    }
}
