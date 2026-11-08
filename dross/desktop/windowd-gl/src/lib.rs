//! Oscar's compositor through OpenGL ES on Mesa, for Cedar. The scene is the same
//! `canvas::Painter` calls as every other renderer. It draws straight into two
//! VRAM scanout surfaces that gpud shares by dma-buf, and each frame flips at
//! vblank. Window pixels are textures, uploaded only when a window changes.
//! The window server records each frame and moves on; a thread of its own holds
//! the GL context, replays the frame, waits for the GPU and waits for the vblank.
//! Without a scanout token it draws off screen on Mesa's software rasterizer and
//! copies each frame to the display memory, so QEMU can run all of this.
use dross_rt::{Error, Handle, bootstrap::Bootstrap, sys};
use noto_sans_mono_bitmap::{FontWeight, RasterHeight, get_raster, get_raster_width};
use oscar_desktop::canvas::{Canvas, Painter, Rect, STIPPLE};
use oscar_desktop_native::windowd::Flipper;
use std::collections::HashMap;
use std::ffi::{CStr, CString, c_char, c_int, c_uint, c_void};
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};

type EglDisplay = *mut c_void;
type GlEnum = c_uint;
const EGL_PLATFORM_SURFACELESS_MESA: GlEnum = 0x31DD;
const EGL_OPENGL_ES_API: GlEnum = 0x30A0;
const EGL_NONE: i32 = 0x3038;
const EGL_SURFACE_TYPE: i32 = 0x3033;
const EGL_PBUFFER_BIT: i32 = 1;
const EGL_RENDERABLE_TYPE: i32 = 0x3040;
const EGL_OPENGL_ES2_BIT: i32 = 4;
const EGL_CONTEXT_CLIENT_VERSION: i32 = 0x3098;
const EGL_LINUX_DMA_BUF_EXT: GlEnum = 0x3270;
const EGL_WIDTH: i32 = 0x3057;
const EGL_HEIGHT: i32 = 0x3056;
const EGL_LINUX_DRM_FOURCC_EXT: i32 = 0x3271;
const EGL_DMA_BUF_PLANE0_FD_EXT: i32 = 0x3272;
const EGL_DMA_BUF_PLANE0_OFFSET_EXT: i32 = 0x3273;
const EGL_DMA_BUF_PLANE0_PITCH_EXT: i32 = 0x3274;
const DRM_FORMAT_XRGB8888: i32 = 0x34325258;
const GL_TEXTURE_2D: GlEnum = 0x0DE1;
const GL_TEXTURE_MIN_FILTER: GlEnum = 0x2801;
const GL_TEXTURE_MAG_FILTER: GlEnum = 0x2800;
const GL_TEXTURE_WRAP_S: GlEnum = 0x2802;
const GL_TEXTURE_WRAP_T: GlEnum = 0x2803;
const GL_NEAREST: i32 = 0x2600;
const GL_CLAMP_TO_EDGE: i32 = 0x812F;
const GL_BGRA_EXT: GlEnum = 0x80E1;
const GL_ALPHA: GlEnum = 0x1906;
const GL_UNSIGNED_BYTE: GlEnum = 0x1401;
const GL_RENDERBUFFER: GlEnum = 0x8D41;
const GL_FRAMEBUFFER: GlEnum = 0x8D40;
const GL_COLOR_ATTACHMENT0: GlEnum = 0x8CE0;
const GL_FRAMEBUFFER_COMPLETE: GlEnum = 0x8CD5;
const GL_VERTEX_SHADER: GlEnum = 0x8B31;
const GL_FRAGMENT_SHADER: GlEnum = 0x8B30;
const GL_COMPILE_STATUS: GlEnum = 0x8B81;
const GL_LINK_STATUS: GlEnum = 0x8B82;
const GL_FLOAT: GlEnum = 0x1406;
const GL_TRIANGLES: GlEnum = 4;
const GL_SCISSOR_TEST: GlEnum = 0x0C11;
const GL_BLEND: GlEnum = 0x0BE2;
const GL_SRC_ALPHA: GlEnum = 0x0302;
const GL_ONE_MINUS_SRC_ALPHA: GlEnum = 0x0303;
const GL_COLOR_BUFFER_BIT: GlEnum = 0x4000;
const GL_UNPACK_ALIGNMENT: GlEnum = 0x0CF5;
const GL_RENDERER: GlEnum = 0x1F01;

unsafe extern "C" {
    fn eglGetProcAddress(name: *const c_char) -> *mut c_void;
    fn eglInitialize(display: EglDisplay, major: *mut i32, minor: *mut i32) -> c_uint;
    fn eglBindAPI(api: GlEnum) -> c_uint;
    fn eglChooseConfig(display: EglDisplay, attributes: *const i32, config: *mut *mut c_void, size: i32, count: *mut i32) -> c_uint;
    fn eglCreateContext(display: EglDisplay, config: *mut c_void, share: *mut c_void, attributes: *const i32) -> *mut c_void;
    fn eglMakeCurrent(display: EglDisplay, draw: *mut c_void, read: *mut c_void, context: *mut c_void) -> c_uint;
    fn eglGetError() -> i32;
    fn glGetString(name: GlEnum) -> *const c_char;
    fn glGetError() -> GlEnum;
    fn glGenTextures(n: i32, out: *mut c_uint);
    fn glDeleteTextures(n: i32, ids: *const c_uint);
    fn glBindTexture(target: GlEnum, id: c_uint);
    fn glTexParameteri(target: GlEnum, name: GlEnum, value: i32);
    fn glTexImage2D(target: GlEnum, level: i32, internal: i32, w: i32, h: i32, border: i32, format: GlEnum, kind: GlEnum, data: *const c_void);
    fn glTexSubImage2D(target: GlEnum, level: i32, x: i32, y: i32, w: i32, h: i32, format: GlEnum, kind: GlEnum, data: *const c_void);
    fn glPixelStorei(name: GlEnum, value: i32);
    fn glGenRenderbuffers(n: i32, out: *mut c_uint);
    fn glBindRenderbuffer(target: GlEnum, id: c_uint);
    fn glGenFramebuffers(n: i32, out: *mut c_uint);
    fn glBindFramebuffer(target: GlEnum, id: c_uint);
    fn glFramebufferRenderbuffer(target: GlEnum, attachment: GlEnum, kind: GlEnum, id: c_uint);
    fn glCheckFramebufferStatus(target: GlEnum) -> GlEnum;
    fn glCreateShader(kind: GlEnum) -> c_uint;
    fn glShaderSource(shader: c_uint, count: i32, text: *const *const c_char, lengths: *const i32);
    fn glCompileShader(shader: c_uint);
    fn glGetShaderiv(shader: c_uint, name: GlEnum, out: *mut i32);
    fn glGetShaderInfoLog(shader: c_uint, size: i32, length: *mut i32, log: *mut c_char);
    fn glCreateProgram() -> c_uint;
    fn glAttachShader(program: c_uint, shader: c_uint);
    fn glBindAttribLocation(program: c_uint, index: c_uint, name: *const c_char);
    fn glLinkProgram(program: c_uint);
    fn glGetProgramiv(program: c_uint, name: GlEnum, out: *mut i32);
    fn glUseProgram(program: c_uint);
    fn glGetUniformLocation(program: c_uint, name: *const c_char) -> i32;
    fn glUniform2f(location: i32, a: f32, b: f32);
    fn glUniform3f(location: i32, a: f32, b: f32, c: f32);
    fn glVertexAttribPointer(index: c_uint, size: i32, kind: GlEnum, normalized: u8, stride: i32, data: *const c_void);
    fn glEnableVertexAttribArray(index: c_uint);
    fn glDrawArrays(mode: GlEnum, first: i32, count: i32);
    fn glViewport(x: i32, y: i32, w: i32, h: i32);
    fn glScissor(x: i32, y: i32, w: i32, h: i32);
    fn glEnable(cap: GlEnum);
    fn glDisable(cap: GlEnum);
    fn glBlendFunc(source: GlEnum, destination: GlEnum);
    fn glClearColor(r: f32, g: f32, b: f32, a: f32);
    fn glClear(mask: GlEnum);
    fn glFlush();
    fn glFinish();
    fn glRenderbufferStorage(target: GlEnum, format: GlEnum, width: i32, height: i32);
    fn glReadPixels(x: i32, y: i32, width: i32, height: i32, format: GlEnum, kind: GlEnum, out: *mut c_void);
    fn dlsym(handle: *mut c_void, name: *const c_char) -> *mut c_void;
}

const VERTEX: &str = "attribute vec2 position; attribute vec2 coordinate; uniform vec2 size; varying vec2 uv;\n\
void main() { uv = coordinate; gl_Position = vec4(position / size * 2.0 - 1.0, 0.0, 1.0); }\n";
const TEXTURE: &str = "precision mediump float; uniform sampler2D image; varying vec2 uv;\n\
void main() { gl_FragColor = vec4(texture2D(image, uv).rgb, 1.0); }\n";
const GLYPHS: &str = "precision mediump float; uniform sampler2D image; uniform vec3 color; varying vec2 uv;\n\
void main() { gl_FragColor = vec4(color, texture2D(image, uv).a); }\n";
const STIPPLED: &str = "precision highp float; uniform vec3 color; uniform vec3 dots;\n\
void main() { vec2 at = floor(gl_FragCoord.xy);\n\
 float x = mod(at.x, 4.0), y = mod(at.y, 8.0);\n\
 bool dot = (y == 0.0 && x == 0.0) || (y == 4.0 && x == 2.0);\n\
 gl_FragColor = vec4(dot ? dots : color, 1.0); }\n";

fn rgb(color: u32) -> (f32, f32, f32) {
    (((color >> 16) & 255) as f32 / 255.0, ((color >> 8) & 255) as f32 / 255.0, (color & 255) as f32 / 255.0)
}
fn compile(kind: GlEnum, source: &str) -> Result<c_uint, String> {
    let text = CString::new(source).unwrap();
    // SAFETY: valid strings; a context is current.
    unsafe {
        let shader = glCreateShader(kind);
        glShaderSource(shader, 1, &text.as_ptr(), std::ptr::null());
        glCompileShader(shader);
        let mut ok = 0;
        glGetShaderiv(shader, GL_COMPILE_STATUS, &mut ok);
        if ok == 0 {
            let mut log = [0 as c_char; 1024];
            glGetShaderInfoLog(shader, 1024, std::ptr::null_mut(), log.as_mut_ptr());
            return Err(format!("shader: {}", CStr::from_ptr(log.as_ptr()).to_string_lossy()));
        }
        Ok(shader)
    }
}
struct Program {
    id: c_uint,
    size: i32,
    color: i32,
    dots: i32,
}
fn program(fragment: &str) -> Result<Program, String> {
    let (vertex, fragment) = (compile(GL_VERTEX_SHADER, VERTEX)?, compile(GL_FRAGMENT_SHADER, fragment)?);
    // SAFETY: valid objects and strings; a context is current.
    unsafe {
        let id = glCreateProgram();
        glAttachShader(id, vertex);
        glAttachShader(id, fragment);
        glBindAttribLocation(id, 0, c"position".as_ptr());
        glBindAttribLocation(id, 1, c"coordinate".as_ptr());
        glLinkProgram(id);
        let mut ok = 0;
        glGetProgramiv(id, GL_LINK_STATUS, &mut ok);
        if ok == 0 {
            return Err("program link".into());
        }
        Ok(Program {
            id,
            size: glGetUniformLocation(id, c"size".as_ptr()),
            color: glGetUniformLocation(id, c"color".as_ptr()),
            dots: glGetUniformLocation(id, c"dots".as_ptr()),
        })
    }
}
struct Texture {
    id: c_uint,
    generation: Option<u64>,
    used: bool,
}
const ATLAS_FIRST: u32 = 32;
const ATLAS_CHARS: u32 = 95;
/// The compositor's renderer. Row 0 of a scanout surface is y 0, as in every
/// `Painter`: GL's window coordinates count up from an FBO's first stored row.
pub struct Renderer {
    width: u32,
    height: u32,
    framebuffers: [c_uint; 2],
    back: usize,
    texture: Program,
    glyphs: Program,
    stippled: Program,
    atlas: c_uint,
    cell: (u32, u32),
    textures: HashMap<u64, Texture>,
}
pub struct Surface {
    pub fd: c_int,
    pub pitch_bytes: u32,
}
const GL_RGBA: GlEnum = 0x1908;
const GL_UNPACK_ROW_LENGTH: GlEnum = 0x0CF2;
const GL_RGBA8: GlEnum = 0x8058;
impl Renderer {
    pub fn new(width: u32, height: u32, surfaces: Option<[Surface; 2]>) -> Result<Self, String> {
        // SAFETY: EGL and GL entry points used as specified, all from this thread.
        unsafe {
            type GetDisplay = unsafe extern "C" fn(GlEnum, *mut c_void, *const i32) -> EglDisplay;
            type CreateImage = unsafe extern "C" fn(EglDisplay, *mut c_void, GlEnum, *mut c_void, *const i32) -> *mut c_void;
            type TargetRenderbuffer = unsafe extern "C" fn(GlEnum, *mut c_void);
            let load = |name: &CStr| {
                let at = eglGetProcAddress(name.as_ptr());
                if at.is_null() { Err(format!("no {}", name.to_string_lossy())) } else { Ok(at) }
            };
            let get_display: GetDisplay = std::mem::transmute(load(c"eglGetPlatformDisplayEXT")?);
            let create_image: CreateImage = std::mem::transmute(load(c"eglCreateImageKHR")?);
            let target: TargetRenderbuffer = std::mem::transmute(load(c"glEGLImageTargetRenderbufferStorageOES")?);
            let display = get_display(EGL_PLATFORM_SURFACELESS_MESA, std::ptr::null_mut(), std::ptr::null());
            let (mut major, mut minor) = (0, 0);
            if display.is_null() || eglInitialize(display, &mut major, &mut minor) == 0 || eglBindAPI(EGL_OPENGL_ES_API) == 0 {
                return Err(format!("EGL start: {:#x}", eglGetError()));
            }
            let attributes = [EGL_SURFACE_TYPE, EGL_PBUFFER_BIT, EGL_RENDERABLE_TYPE, EGL_OPENGL_ES2_BIT, EGL_NONE];
            let (mut config, mut count) = (std::ptr::null_mut(), 0);
            if eglChooseConfig(display, attributes.as_ptr(), &mut config, 1, &mut count) == 0 || count == 0 {
                return Err(format!("EGL config: {:#x}", eglGetError()));
            }
            let attributes = [EGL_CONTEXT_CLIENT_VERSION, 2, EGL_NONE];
            let context = eglCreateContext(display, config, std::ptr::null_mut(), attributes.as_ptr());
            if context.is_null() || eglMakeCurrent(display, std::ptr::null_mut(), std::ptr::null_mut(), context) == 0 {
                return Err(format!("EGL context: {:#x}", eglGetError()));
            }
            let renderer = CStr::from_ptr(glGetString(GL_RENDERER)).to_string_lossy();
            eprintln!("windowd graphics: {renderer}");
            if surfaces.is_some() && !renderer.contains("CEDAR") {
                return Err(format!("not the GPU: {renderer}"));
            }
            let mut framebuffers = [0; 2];
            for (index, framebuffer) in framebuffers.iter_mut().enumerate() {
                let mut renderbuffer = 0;
                glGenRenderbuffers(1, &mut renderbuffer);
                glBindRenderbuffer(GL_RENDERBUFFER, renderbuffer);
                if let Some(surfaces) = &surfaces {
                    let surface = &surfaces[index];
                    let attributes = [
                        EGL_WIDTH, width as i32, EGL_HEIGHT, height as i32, EGL_LINUX_DRM_FOURCC_EXT, DRM_FORMAT_XRGB8888,
                        EGL_DMA_BUF_PLANE0_FD_EXT, surface.fd, EGL_DMA_BUF_PLANE0_OFFSET_EXT, 0,
                        EGL_DMA_BUF_PLANE0_PITCH_EXT, surface.pitch_bytes as i32, EGL_NONE,
                    ];
                    let image = create_image(display, std::ptr::null_mut(), EGL_LINUX_DMA_BUF_EXT, std::ptr::null_mut(), attributes.as_ptr());
                    if image.is_null() {
                        return Err(format!("scanout import: {:#x}", eglGetError()));
                    }
                    target(GL_RENDERBUFFER, image);
                } else {
                    glRenderbufferStorage(GL_RENDERBUFFER, GL_RGBA8, width as i32, height as i32);
                }
                glGenFramebuffers(1, framebuffer);
                glBindFramebuffer(GL_FRAMEBUFFER, *framebuffer);
                glFramebufferRenderbuffer(GL_FRAMEBUFFER, GL_COLOR_ATTACHMENT0, GL_RENDERBUFFER, renderbuffer);
                if glCheckFramebufferStatus(GL_FRAMEBUFFER) != GL_FRAMEBUFFER_COMPLETE {
                    return Err(format!("scanout framebuffer: {:#x}", glGetError()));
                }
            }
            glViewport(0, 0, width as i32, height as i32);
            glBlendFunc(GL_SRC_ALPHA, GL_ONE_MINUS_SRC_ALPHA);
            glEnableVertexAttribArray(0);
            glEnableVertexAttribArray(1);
            let (texture, glyphs, stippled) = (program(TEXTURE)?, program(GLYPHS)?, program(STIPPLED)?);
            for p in [&texture, &glyphs, &stippled] {
                glUseProgram(p.id);
                glUniform2f(p.size, width as f32, height as f32);
            }
            let cell = (get_raster_width(FontWeight::Regular, RasterHeight::Size16) as u32, RasterHeight::Size16.val() as u32);
            let mut coverage = vec![0u8; (cell.0 * ATLAS_CHARS * cell.1) as usize];
            for index in 0..ATLAS_CHARS {
                let ch = char::from_u32(ATLAS_FIRST + index).unwrap();
                if let Some(raster) = get_raster(ch, FontWeight::Regular, RasterHeight::Size16) {
                    for (y, row) in raster.rows().enumerate() {
                        for (x, &alpha) in row.iter().enumerate() {
                            coverage[y * (cell.0 * ATLAS_CHARS) as usize + (index * cell.0) as usize + x] = alpha;
                        }
                    }
                }
            }
            let mut atlas = 0;
            glGenTextures(1, &mut atlas);
            glBindTexture(GL_TEXTURE_2D, atlas);
            parameters();
            glPixelStorei(GL_UNPACK_ALIGNMENT, 1);
            glTexImage2D(GL_TEXTURE_2D, 0, GL_ALPHA as i32, (cell.0 * ATLAS_CHARS) as i32, cell.1 as i32, 0, GL_ALPHA, GL_UNSIGNED_BYTE, coverage.as_ptr().cast());
            glPixelStorei(GL_UNPACK_ALIGNMENT, 4);
            Ok(Self { width, height, framebuffers, back: 1, texture, glyphs, stippled, atlas, cell, textures: HashMap::new() })
        }
    }
    /// A finished surface as 0xRRGGBB pixels, top row first.
    fn read(&self, surface: usize) -> Vec<u32> {
        let mut pixels = vec![0u32; self.width as usize * self.height as usize];
        // SAFETY: a framebuffer made above, and room for what is asked; a context is current.
        unsafe {
            glBindFramebuffer(GL_FRAMEBUFFER, self.framebuffers[surface]);
            glReadPixels(0, 0, self.width as i32, self.height as i32, GL_RGBA, GL_UNSIGNED_BYTE, pixels.as_mut_ptr().cast());
        }
        for pixel in &mut pixels {
            *pixel = (*pixel & 0xff) << 16 | (*pixel & 0xff00) | (*pixel >> 16 & 0xff);
        }
        pixels
    }
    /// Begin the scene on the surface not on screen.
    pub fn begin(&mut self) {
        // SAFETY: a framebuffer made above; a context is current.
        unsafe { glBindFramebuffer(GL_FRAMEBUFFER, self.framebuffers[self.back]) };
        for texture in self.textures.values_mut() {
            texture.used = false;
        }
    }
    /// Finish the scene and return the surface to show. A surface must be
    /// complete before its flip, so this waits for the GPU, within Mesa's bound.
    pub fn finish(&mut self) -> usize {
        // SAFETY: a context is current; these textures were created here.
        unsafe {
            glFlush();
            glFinish();
            self.textures.retain(|_, texture| {
                if !texture.used {
                    glDeleteTextures(1, &texture.id);
                }
                texture.used
            });
        }
        let shown = self.back;
        self.back = 1 - self.back;
        shown
    }
    fn quad(&self, rect: Rect, source: Option<(f32, f32, f32, f32)>) {
        let (x0, y0, x1, y1) = (rect.x as f32, rect.y as f32, rect.x as f32 + rect.w as f32, rect.y as f32 + rect.h as f32);
        let (u0, v0, u1, v1) = source.unwrap_or((0.0, 0.0, 1.0, 1.0));
        let vertices = [x0, y0, u0, v0, x1, y0, u1, v0, x0, y1, u0, v1, x1, y0, u1, v0, x1, y1, u1, v1, x0, y1, u0, v1];
        // SAFETY: the array outlives the draw, which copies it.
        unsafe {
            glVertexAttribPointer(0, 2, GL_FLOAT, 0, 16, vertices.as_ptr().cast());
            glVertexAttribPointer(1, 2, GL_FLOAT, 0, 16, vertices.as_ptr().add(2).cast());
            glDrawArrays(GL_TRIANGLES, 0, 6);
        }
    }
}
unsafe fn parameters() {
    // SAFETY: a texture is bound; a context is current.
    unsafe {
        glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_NEAREST);
        glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_NEAREST);
        glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, GL_CLAMP_TO_EDGE);
        glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, GL_CLAMP_TO_EDGE);
    }
}
impl Painter for Renderer {
    fn bounds(&self) -> Rect {
        Rect::new(0, 0, self.width, self.height)
    }
    fn fill(&mut self, rect: Rect, color: u32) {
        let rect = rect.intersect(self.bounds());
        if rect.w == 0 || rect.h == 0 {
            return;
        }
        let (r, g, b) = rgb(color);
        // SAFETY: a context is current.
        unsafe {
            glEnable(GL_SCISSOR_TEST);
            glScissor(rect.x, rect.y, rect.w as i32, rect.h as i32);
            glClearColor(r, g, b, 1.0);
            glClear(GL_COLOR_BUFFER_BIT);
            glDisable(GL_SCISSOR_TEST);
        }
    }
    fn desktop(&mut self, color: u32) {
        let (r, g, b) = rgb(color);
        let (dr, dg, db) = rgb(STIPPLE);
        // SAFETY: a context is current.
        unsafe {
            glUseProgram(self.stippled.id);
            glUniform3f(self.stippled.color, r, g, b);
            glUniform3f(self.stippled.dots, dr, dg, db);
        }
        self.quad(self.bounds(), None);
    }
    fn blit(&mut self, source: &Canvas, x: i32, y: i32) {
        let key = source.id();
        let generation = source.generation();
        // SAFETY: the pixels are the size just named; a context is current.
        unsafe {
            let entry = self.textures.entry(key).or_insert_with(|| {
                let mut id = 0;
                glGenTextures(1, &mut id);
                glBindTexture(GL_TEXTURE_2D, id);
                parameters();
                glTexImage2D(GL_TEXTURE_2D, 0, GL_BGRA_EXT as i32, source.width() as i32, source.height() as i32, 0, GL_BGRA_EXT, GL_UNSIGNED_BYTE, std::ptr::null());
                Texture { id, generation: None, used: true }
            });
            entry.used = true;
            glBindTexture(GL_TEXTURE_2D, entry.id);
            if entry.generation != Some(generation) {
                let upload = |rect: Rect| {
                    let at = rect.y as usize * source.width() as usize + rect.x as usize;
                    glTexSubImage2D(GL_TEXTURE_2D, 0, rect.x, rect.y, rect.w as i32, rect.h as i32, GL_BGRA_EXT, GL_UNSIGNED_BYTE, source.pixels()[at..].as_ptr().cast());
                };
                match entry.generation.and_then(|since| source.changes_since(since)) {
                    Some(rects) => {
                        glPixelStorei(GL_UNPACK_ROW_LENGTH, source.width() as i32);
                        rects.copied().for_each(upload);
                        glPixelStorei(GL_UNPACK_ROW_LENGTH, 0);
                    }
                    None => upload(source.bounds()),
                }
                entry.generation = Some(generation);
            }
            glUseProgram(self.texture.id);
        }
        self.quad(Rect::new(x, y, source.width(), source.height()), None);
    }
    fn mask(&mut self, x: i32, y: i32, width: u32, height: u32, coverage: &[u8], color: u32, clip: Rect) {
        let clip = clip.intersect(self.bounds());
        if clip.w == 0 || clip.h == 0 || width == 0 || height == 0 || coverage.len() < (width * height) as usize {
            return;
        }
        let (r, g, b) = rgb(color);
        // SAFETY: the coverage holds `width * height` bytes; a context is current.
        unsafe {
            let mut id = 0;
            glGenTextures(1, &mut id);
            glBindTexture(GL_TEXTURE_2D, id);
            parameters();
            glPixelStorei(GL_UNPACK_ALIGNMENT, 1);
            glTexImage2D(GL_TEXTURE_2D, 0, GL_ALPHA as i32, width as i32, height as i32, 0, GL_ALPHA, GL_UNSIGNED_BYTE, coverage.as_ptr().cast());
            glPixelStorei(GL_UNPACK_ALIGNMENT, 4);
            glEnable(GL_BLEND);
            glEnable(GL_SCISSOR_TEST);
            glScissor(clip.x, clip.y, clip.w as i32, clip.h as i32);
            glUseProgram(self.glyphs.id);
            glUniform3f(self.glyphs.color, r, g, b);
            self.quad(Rect::new(x, y, width, height), None);
            glDisable(GL_SCISSOR_TEST);
            glDisable(GL_BLEND);
            glDeleteTextures(1, &id);
        }
    }
    fn text(&mut self, x: i32, y: i32, text: &str, color: u32, clip: Rect) {
        let clip = clip.intersect(self.bounds());
        if clip.w == 0 || clip.h == 0 {
            return;
        }
        let (r, g, b) = rgb(color);
        // SAFETY: a context is current.
        unsafe {
            glEnable(GL_BLEND);
            glEnable(GL_SCISSOR_TEST);
            glScissor(clip.x, clip.y, clip.w as i32, clip.h as i32);
            glBindTexture(GL_TEXTURE_2D, self.atlas);
            glUseProgram(self.glyphs.id);
            glUniform3f(self.glyphs.color, r, g, b);
        }
        let mut cx = x;
        for ch in text.chars() {
            let index = (ch as u32).checked_sub(ATLAS_FIRST).filter(|&i| i < ATLAS_CHARS).unwrap_or('?' as u32 - ATLAS_FIRST);
            let width = 1.0 / ATLAS_CHARS as f32;
            let left = index as f32 * width;
            self.quad(Rect::new(cx, y, self.cell.0, self.cell.1), Some((left, 0.0, left + width, 1.0)));
            cx = cx.saturating_add(self.cell.0 as i32);
        }
        // SAFETY: a context is current.
        unsafe {
            glDisable(GL_SCISSOR_TEST);
            glDisable(GL_BLEND);
        }
    }
}
/// libgpud_drm.so's handover of a scanout surface as a dma-buf for Mesa.
fn scanout_fd(index: u32, token: u64) -> Result<c_int, String> {
    type Scanout = unsafe extern "C" fn(u32, u64) -> c_int;
    // SAFETY: the preload exports this signature; null is RTLD_DEFAULT.
    let at = unsafe { dlsym(std::ptr::null_mut(), c"gpud_scanout_fd".as_ptr()) };
    if at.is_null() {
        return Err("libgpud_drm.so has no gpud_scanout_fd".into());
    }
    let call: Scanout = unsafe { std::mem::transmute(at) };
    let fd = unsafe { call(index, token) };
    if fd < 0 { Err(format!("scanout surface {index}: {fd}")) } else { Ok(fd) }
}
/// A frame this long in the GPU is reported, once. Only the GPU saying it has stalled ends this.
const FRAME_LATE: std::time::Duration = std::time::Duration::from_millis(500);
/// One frame's `Painter` calls, for the render thread. A blit holds the window's
/// pixels, so a client presenting meanwhile gets a new buffer and waits for nothing.
enum Command {
    Desktop(u32),
    Fill(Rect, u32),
    Blit(Canvas, i32, i32),
    Mask { x: i32, y: i32, width: u32, height: u32, coverage: Vec<u8>, color: u32, clip: Rect },
    Text { x: i32, y: i32, text: String, color: u32, clip: Rect },
}
struct Recorder {
    bounds: Rect,
    commands: Vec<Command>,
}
impl Painter for Recorder {
    fn bounds(&self) -> Rect {
        self.bounds
    }
    fn fill(&mut self, rect: Rect, color: u32) {
        self.commands.push(Command::Fill(rect, color));
    }
    fn desktop(&mut self, color: u32) {
        self.commands.push(Command::Desktop(color));
    }
    fn blit(&mut self, source: &Canvas, x: i32, y: i32) {
        self.commands.push(Command::Blit(source.share(), x, y));
    }
    fn mask(&mut self, x: i32, y: i32, width: u32, height: u32, coverage: &[u8], color: u32, clip: Rect) {
        self.commands.push(Command::Mask { x, y, width, height, coverage: coverage.to_vec(), color, clip });
    }
    fn text(&mut self, x: i32, y: i32, text: &str, color: u32, clip: Rect) {
        self.commands.push(Command::Text { x, y, text: text.to_owned(), color, clip });
    }
}
struct Frame {
    commands: Vec<Command>,
    flipper: Flipper,
    /// The CPU renderer's answer for the same scene, to compare against.
    reference: Option<Canvas>,
}
/// Display memory to copy finished frames to, when nothing scans them out.
struct Memory {
    at: *mut u32,
    stride: usize,
}
// SAFETY: only the render thread uses the mapping, which lasts for the process.
unsafe impl Send for Memory {}
/// Blenders round in their own ways, so blended pixels may differ from the CPU's by 1 in a channel.
/// Anything else is reported as a mismatch.
fn compare(frame: u64, shown: &[u32], reference: &Canvas, blended: &[Rect]) {
    let width = reference.width() as usize;
    let (mut off_by_one, mut mismatched, mut largest) = (0u32, 0u32, 0u32);
    let mut listed = String::new();
    for (at, (&a, &b)) in shown.iter().zip(reference.pixels()).enumerate() {
        let b = b & 0xffffff;
        if a == b {
            continue;
        }
        let difference = [0, 8, 16].iter().map(|shift| ((a >> shift) & 255).abs_diff((b >> shift) & 255)).max().unwrap();
        largest = largest.max(difference);
        let (x, y) = ((at % width) as i32, (at / width) as i32);
        if difference == 1 && blended.iter().any(|rect| rect.contains(x, y)) {
            off_by_one += 1;
        } else {
            mismatched += 1;
        }
        if off_by_one + mismatched <= 8 {
            listed += &format!(" {x},{y}:{a:06x}/{b:06x}");
        }
    }
    if off_by_one + mismatched == 0 {
        eprintln!("windowd graphics: frame {frame}: all pixels match");
    } else if mismatched == 0 {
        eprintln!("windowd graphics: frame {frame}: {off_by_one} blended pixels differ by 1;{listed}");
    } else {
        eprintln!("windowd graphics: frame {frame}: MISMATCH {mismatched} pixels, {off_by_one} blended off by 1, largest {largest};{listed}");
    }
}
fn render_frames(mut renderer: Renderer, frames: Receiver<Frame>, done: Sender<()>, mut ready: Option<Handle>, memory: Option<Memory>) {
    for (count, Frame { commands, flipper, reference }) in frames.into_iter().enumerate() {
        renderer.begin();
        let blended: Vec<Rect> = commands.iter().filter_map(|command| match command {
            Command::Mask { x, y, width, height, clip, .. } => Some(Rect::new(*x, *y, *width, *height).intersect(*clip)),
            Command::Text { x, y, text, clip, .. } => Some(Rect::new(*x, *y, renderer.cell.0 * text.chars().count() as u32, renderer.cell.1).intersect(*clip)),
            _ => None,
        }).collect();
        for command in commands {
            match command {
                Command::Desktop(color) => renderer.desktop(color),
                Command::Fill(rect, color) => renderer.fill(rect, color),
                Command::Blit(source, x, y) => renderer.blit(&source, x, y),
                Command::Mask { x, y, width, height, coverage, color, clip } => renderer.mask(x, y, width, height, &coverage, color, clip),
                Command::Text { x, y, text, color, clip } => renderer.text(x, y, &text, color, clip),
            }
        }
        let shown = renderer.finish();
        if memory.is_some() || reference.is_some() {
            let pixels = renderer.read(shown);
            if let Some(reference) = &reference {
                compare(count as u64, &pixels, reference, &blended);
            }
            if let Some(memory) = &memory {
                for (y, row) in pixels.chunks(renderer.width as usize).enumerate() {
                    // SAFETY: the display memory holds `stride` pixels for each of these rows.
                    unsafe { std::ptr::copy_nonoverlapping(row.as_ptr(), memory.at.add(y * memory.stride), row.len()) };
                }
            }
        }
        flipper.flip(shown as u32);
        if let Some(channel) = ready.take() {
            let _ = sys::channel_write(channel, b"ready", &[]);
        }
        if done.send(()).is_err() {
            return;
        }
        flipper.wake();
    }
}
fn run() -> Result<i32, String> {
    let b = Bootstrap::read(Handle(1)).map_err(|e| format!("bootstrap: {e:?}"))?;
    let _ = sys::close(Handle(1));
    let value = |key: &str| b.value_u64(key).ok_or_else(|| format!("bootstrap value {key}"));
    let (width, height, stride) = (value("width")? as u32, value("height")? as u32, value("stride")? as u32);
    let token = b.value_u64("scanout-token");
    let mut checks_left = b.value_u64("pixel-check").unwrap_or(0);
    let memory = if token.is_none() {
        let display = b.handle("display").ok_or("bootstrap handle display")?;
        let len = sys::mem_size(display).map_err(|e| format!("display size: {e:?}"))?;
        let at = sys::vm_map(display, 0, len, 0, dross_abi::vm::READ | dross_abi::vm::WRITE).map_err(|e| format!("display map: {e:?}"))?;
        Some(Memory { at: at as *mut u32, stride: stride as usize })
    } else {
        None
    };
    let ready = b.handle("ready");
    let (send_frame, frames) = channel();
    let (send_done, done) = channel();
    let (send_started, started) = channel();
    // The context belongs to this thread, and so does everything that talks to gpud.
    let render_thread = std::thread::spawn(move || {
        let renderer = (|| {
            let surfaces = match token {
                Some(token) => Some([
                    Surface { fd: scanout_fd(0, token)?, pitch_bytes: stride * 4 },
                    Surface { fd: scanout_fd(1, token)?, pitch_bytes: stride * 4 },
                ]),
                None => None,
            };
            Renderer::new(width, height, surfaces)
        })();
        match renderer {
            Ok(renderer) => {
                let _ = send_started.send(Ok(()));
                render_frames(renderer, frames, send_done, ready, memory);
            }
            Err(error) => {
                let _ = send_started.send(Err(error));
            }
        }
    });
    started.recv().map_err(|_| "render thread failed to start".to_owned())??;
    let spawn: fn(Box<dyn FnOnce() + Send>) = |work| { std::thread::spawn(work); };
    oscar_desktop_native::windowd::SPAWN_THREAD.store(spawn as usize, std::sync::atomic::Ordering::Relaxed);
    let bounds = Rect::new(0, 0, width, height);
    let mut rendering = None;
    let mut late = false;
    let code = oscar_desktop_native::windowd::run_with_dimensions_step(b, oscar_desktop::server::TOTAL_PIXELS, (width, height), |server, display| {
        display.pace_frames();
        // One frame at a time. New damage waits here and joins the next one.
        if let Some(started) = rendering {
            let started: std::time::Instant = started;
            match done.try_recv() {
                Ok(()) => {
                    rendering = None;
                    if std::mem::take(&mut late) {
                        eprintln!("windowd graphics: frame done after {} ms", started.elapsed().as_millis());
                    }
                }
                Err(TryRecvError::Empty) => {
                    if !late && started.elapsed() >= FRAME_LATE {
                        late = true;
                        eprintln!("windowd graphics: frame late");
                    }
                    return Ok(());
                }
                Err(TryRecvError::Disconnected) => {
                    eprintln!("windowd graphics: GPU stalled: the render thread stopped");
                    return Err(Error::PeerClosed);
                }
            }
        }
        if !server.is_dirty() {
            return Ok(());
        }
        let mut recorder = Recorder { bounds, commands: Vec::new() };
        server.paint(&mut recorder).map_err(|_| Error::InvalidArgs)?;
        let reference = if checks_left > 0 {
            checks_left -= 1;
            let mut canvas = Canvas::new(width, height).map_err(|_| Error::NoResources)?;
            server.paint_reference(&mut canvas);
            Some(canvas)
        } else {
            None
        };
        send_frame.send(Frame { commands: recorder.commands, flipper: display.flipper(), reference }).map_err(|_| Error::PeerClosed)?;
        display.scene_taken();
        rendering = Some(std::time::Instant::now());
        Ok(())
    });
    // Ending the frames ends the thread, which finishes any frame it has.
    drop(send_frame);
    drop(done);
    let _ = render_thread.join();
    Ok(code)
}
/// # Safety
/// The process's one entry point, from C's `main`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oscar_windowd_gl_main() -> i32 {
    match run() {
        Ok(code) => code,
        Err(error) => {
            eprintln!("windowd graphics: {error}");
            1
        }
    }
}

#[cfg(all(test, target_os = "linux"))]
mod pixel_tests {
    use super::*;

    #[link(name = "EGL")]
    #[link(name = "GLESv2")]
    unsafe extern "C" {}

    #[test]
    #[ignore = "requires explicitly forced CPU Mesa softpipe"]
    fn software_renderer_matches_independent_pixels_for_recent_and_stale_consumers() {
        // Explicit CPU Mesa only: this test must never open the shared GPU.
        assert_eq!(std::env::var("LIBGL_ALWAYS_SOFTWARE").as_deref(), Ok("1"));
        assert_eq!(std::env::var("GALLIUM_DRIVER").as_deref(), Ok("softpipe"));
        const W: usize = 64;
        const H: usize = 48;
        let mut renderer = Renderer::new(W as u32, H as u32, None).unwrap();
        let show = |renderer: &mut Renderer, source: &Canvas, expected: &[u32]| {
            renderer.begin();
            renderer.blit(source, 0, 0);
            let surface = renderer.finish();
            assert_eq!(renderer.read(surface), expected);
        };
        for cadence in [1, 2, 8, 16, 17, 31] {
            let mut source = Canvas::new(W as u32, H as u32).unwrap();
            let mut expected: Vec<u32> = (0..W*H).map(|i| 0x102030 + i as u32).collect();
            source.pixels_mut().copy_from_slice(&expected);
            show(&mut renderer, &source, &expected);
            let held = source.share();
            let held_pixels = expected.clone();
            for step in 1..=96usize {
                if step == 53 {
                    source.pixels_mut().fill(0x315274);
                    expected.fill(0x315274);
                } else {
                    let x = step * 7 % (W-8);
                    let y = step * 11 % (H-16);
                    let pixels = source.pixels_mut_in(&[Rect::new(x as i32, y as i32, 8, 16)]);
                    let color = 0xc08040 + step as u32;
                    for row in y..y+16 {
                        pixels[row*W+x..row*W+x+8].fill(color);
                        expected[row*W+x..row*W+x+8].fill(color);
                    }
                }
                if step % cadence == 0 || step == 96 { show(&mut renderer, &source, &expected); }
                assert_eq!(held.pixels(), held_pixels);
            }
            // An old immutable snapshot can use the same texture id safely too.
            show(&mut renderer, &held, &held_pixels);
            show(&mut renderer, &source, &expected);
        }
    }
}
