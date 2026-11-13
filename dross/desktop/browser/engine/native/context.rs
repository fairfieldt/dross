//! Servo's embedding boundary. Native context/surface management stays in
//! Surfman's Dross backend and the shared native GL implementation below it.
use std::cell::{Cell, RefCell};
use std::num::NonZeroU32;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use dpi::PhysicalSize;
use euclid::default::Size2D;
use gleam::gl::{self, Gl};
use glow::HasContext;
use servo::{DeviceIntRect, RenderingContext, RgbaImage};
use surfman::{
    Connection, Context, ContextAttributeFlags, ContextAttributes, Device, Error, GLVersion,
    Surface, SurfaceAccess, SurfaceTexture, SurfaceType,
};

/// Monotonic elapsed nanoseconds. Parent stages include their named substages.
#[derive(Clone, Copy, Default)]
pub(crate) struct Timing {
    count: u64,
    total_ns: u128,
    max_ns: u128,
}

impl Timing {
    pub fn record(&mut self, elapsed: Duration) {
        let ns = elapsed.as_nanos();
        self.count += 1;
        self.total_ns += ns;
        self.max_ns = self.max_ns.max(ns);
    }

    fn merge(&mut self, other: Self) {
        self.count += other.count;
        self.total_ns += other.total_ns;
        self.max_ns = self.max_ns.max(other.max_ns);
    }

    pub fn report(&self, stage: &str) {
        println!(
            "browser: timing stage={stage} count={} total_ns={} max_ns={}",
            self.count, self.total_ns, self.max_ns
        );
    }
}

#[derive(Default)]
pub(crate) struct ReadbackTimings {
    allocation: Timing,
    gpu_finish: Timing,
    gl_read_pixels: Timing,
    row_flip: Timing,
}

impl ReadbackTimings {
    pub fn merge(&mut self, other: Self) {
        self.allocation.merge(other.allocation);
        self.gpu_finish.merge(other.gpu_finish);
        self.gl_read_pixels.merge(other.gl_read_pixels);
        self.row_flip.merge(other.row_flip);
    }

    pub fn report(&self) {
        self.allocation.report("readback_allocation");
        self.gpu_finish.report("readback_gpu_finish");
        self.gl_read_pixels.report("gl_read_pixels");
        self.row_flip.report("readback_row_flip");
    }
}

/// A single-buffered page target. Oscar owns presentation acknowledgements;
/// this context owns only the rendered page's offscreen GL surface.
pub struct NativeRenderingContext {
    gleam: Rc<dyn Gl>,
    glow: Arc<glow::Context>,
    device: Device,
    context: RefCell<Context>,
    size: Cell<PhysicalSize<u32>>,
    failure: RefCell<Option<String>>,
    readback_timings: RefCell<ReadbackTimings>,
}

#[derive(Clone, Copy)]
pub enum Graphics {
    Software,
    Hardware,
}

impl NativeRenderingContext {
    /// Software selection is explicit for deterministic VM correctness tests.
    pub fn software(size: PhysicalSize<u32>) -> Result<Self, Error> {
        Self::create(size, false)
    }

    /// Use the explicitly initialized GPU through the shared Surfman adapter.
    /// An unavailable adapter fails without selecting software.
    pub fn hardware(size: PhysicalSize<u32>) -> Result<Self, Error> {
        Self::create(size, true)
    }

    fn create(size: PhysicalSize<u32>, hardware: bool) -> Result<Self, Error> {
        let width = i32::try_from(size.width).map_err(|_| Error::Failed)?;
        let height = i32::try_from(size.height).map_err(|_| Error::Failed)?;
        if width <= 0 || height <= 0 {
            return Err(Error::Failed);
        }
        let connection = Connection::new()?;
        let adapter = if hardware {
            connection.create_hardware_adapter()?
        } else {
            connection.create_software_adapter()?
        };
        let device = connection.create_device(&adapter)?;
        let descriptor = device.create_context_descriptor(&ContextAttributes {
            version: GLVersion::new(3, 0),
            flags: ContextAttributeFlags::ALPHA
                | ContextAttributeFlags::DEPTH
                | ContextAttributeFlags::STENCIL,
        })?;
        let mut context = device.create_context(&descriptor, None)?;
        let surface = match device.create_surface(
            &context,
            SurfaceAccess::GPUOnly,
            SurfaceType::Generic {
                size: Size2D::new(width, height),
            },
        ) {
            Ok(surface) => surface,
            Err(error) => {
                let _ = device.destroy_context(&mut context);
                return Err(error);
            }
        };
        if let Err((error, mut surface)) = device.bind_surface_to_context(&mut context, surface) {
            let _ = device.destroy_surface(&mut context, &mut surface);
            let _ = device.destroy_context(&mut context);
            return Err(error);
        }
        // SAFETY: the native Surfman backend created and made this GLES context
        // current, and returns correctly typed static GL dispatch entrypoints.
        let gleam =
            unsafe { gl::GlesFns::load_with(|name| device.get_proc_address(&context, name)) };
        let glow = unsafe {
            glow::Context::from_loader_function(|name| device.get_proc_address(&context, name))
        };
        Ok(Self {
            gleam,
            glow: Arc::new(glow),
            device,
            context: RefCell::new(context),
            size: Cell::new(size),
            failure: RefCell::new(None),
            readback_timings: RefCell::new(ReadbackTimings::default()),
        })
    }

    /// Trait operations without Result latch an error so the shell can stop
    /// using the failed context and report the exact native failure in serial.
    pub fn take_failure(&self) -> Option<String> {
        self.failure.borrow_mut().take()
    }

    pub fn take_readback_timings(&self) -> ReadbackTimings {
        self.readback_timings.take()
    }

    fn remember(&self, operation: &str, error: &Error) {
        self.failure
            .borrow_mut()
            .get_or_insert_with(|| format!("{operation}: {error:?}"));
    }

    fn try_resize(&self, size: PhysicalSize<u32>) -> Result<(), Error> {
        if size == self.size.get() {
            return Ok(());
        }
        let width = i32::try_from(size.width).map_err(|_| Error::Failed)?;
        let height = i32::try_from(size.height).map_err(|_| Error::Failed)?;
        if width <= 0 || height <= 0 {
            return Err(Error::Failed);
        }
        // Different tabs own different contexts. Surface replacement must use
        // this tab's current context, including when resizing a hidden tab.
        self.make_current()?;
        let mut context = self.context.borrow_mut();
        let mut replacement = self.device.create_surface(
            &context,
            SurfaceAccess::GPUOnly,
            SurfaceType::Generic {
                size: Size2D::new(width, height),
            },
        )?;
        let previous = match self.device.unbind_surface_from_context(&mut context) {
            Ok(Some(surface)) => surface,
            Ok(None) => {
                self.device
                    .destroy_surface(&mut context, &mut replacement)?;
                return Err(Error::ExternalRenderTarget);
            }
            Err(error) => {
                let _ = self.device.destroy_surface(&mut context, &mut replacement);
                return Err(error);
            }
        };
        if let Err((error, mut replacement)) = self
            .device
            .bind_surface_to_context(&mut context, replacement)
        {
            let _ = self.device.destroy_surface(&mut context, &mut replacement);
            if let Err((rollback, mut previous)) =
                self.device.bind_surface_to_context(&mut context, previous)
            {
                let _ = self.device.destroy_surface(&mut context, &mut previous);
                self.remember("resize rollback", &rollback);
            }
            return Err(error);
        }
        let mut previous = previous;
        self.size.set(size);
        self.device.destroy_surface(&mut context, &mut previous)?;
        Ok(())
    }
}

impl RenderingContext for NativeRenderingContext {
    fn prepare_for_rendering(&self) {
        if let Err(error) = self.make_current() {
            self.remember("make current", &error);
            return;
        }
        match self.device.context_surface_info(&self.context.borrow()) {
            Ok(Some(surface)) => self.gleam.bind_framebuffer(
                gl::FRAMEBUFFER,
                surface
                    .framebuffer_object
                    .map_or(0, |framebuffer| framebuffer.0.get()),
            ),
            Ok(None) => self.remember("prepare", &Error::ExternalRenderTarget),
            Err(error) => self.remember("prepare", &error),
        }
    }

    fn read_to_image(&self, rectangle: DeviceIntRect) -> Option<RgbaImage> {
        let size = self.size.get();
        if rectangle.min.x < 0
            || rectangle.min.y < 0
            || rectangle.width() <= 0
            || rectangle.height() <= 0
            || rectangle.max.x as u32 > size.width
            || rectangle.max.y as u32 > size.height
        {
            return None;
        }
        if let Err(error) = self.make_current() {
            self.remember("readback current", &error);
            return None;
        }
        let info = self
            .device
            .context_surface_info(&self.context.borrow())
            .ok()??;
        let (width, height) = (rectangle.width() as usize, rectangle.height() as usize);
        let allocation_started = Instant::now();
        let mut pixels = Vec::new();
        pixels
            .try_reserve_exact(width.checked_mul(height)?.checked_mul(4)?)
            .ok()?;
        pixels.resize(width * height * 4, 0);
        self.readback_timings
            .borrow_mut()
            .allocation
            .record(allocation_started.elapsed());
        // Preserve framebuffer, PBO and packing state around a real GL readback.
        // RgbaImage is top-down; GL's rows are flipped only after readback.
        unsafe {
            let gl = &self.glow;
            let framebuffer =
                NonZeroU32::new(gl.get_parameter_i32(glow::READ_FRAMEBUFFER_BINDING) as u32)
                    .map(glow::NativeFramebuffer);
            let buffer =
                NonZeroU32::new(gl.get_parameter_i32(glow::PIXEL_PACK_BUFFER_BINDING) as u32)
                    .map(glow::NativeBuffer);
            let packing = [
                glow::PACK_ALIGNMENT,
                glow::PACK_ROW_LENGTH,
                glow::PACK_SKIP_ROWS,
                glow::PACK_SKIP_PIXELS,
            ]
            .map(|key| (key, gl.get_parameter_i32(key)));
            gl.bind_framebuffer(glow::READ_FRAMEBUFFER, info.framebuffer_object);
            let surface_read_buffer = gl.get_parameter_i32(glow::READ_BUFFER) as u32;
            gl.read_buffer(glow::COLOR_ATTACHMENT0);
            gl.bind_buffer(glow::PIXEL_PACK_BUFFER, None);
            for (key, _) in packing {
                gl.pixel_store_i32(key, if key == glow::PACK_ALIGNMENT { 1 } else { 0 });
            }
            // Separate the frame's GPU work from the copy: glReadPixels otherwise waits for both.
            let finish_started = Instant::now();
            gl.finish();
            self.readback_timings
                .borrow_mut()
                .gpu_finish
                .record(finish_started.elapsed());
            let read_started = Instant::now();
            gl.read_pixels(
                rectangle.min.x,
                rectangle.min.y,
                rectangle.width(),
                rectangle.height(),
                glow::RGBA,
                glow::UNSIGNED_BYTE,
                glow::PixelPackData::Slice(Some(&mut pixels)),
            );
            self.readback_timings
                .borrow_mut()
                .gl_read_pixels
                .record(read_started.elapsed());
            let error = gl.get_error();
            gl.read_buffer(surface_read_buffer);
            gl.bind_framebuffer(glow::READ_FRAMEBUFFER, framebuffer);
            gl.bind_buffer(glow::PIXEL_PACK_BUFFER, buffer);
            for (key, value) in packing {
                gl.pixel_store_i32(key, value);
            }
            if error != glow::NO_ERROR {
                self.remember("readback", &Error::Failed);
                return None;
            }
        }
        // A GL readback alone cannot certify the delegated owner's health.
        // Keep the pixels private until the shared native queue proves completion.
        #[cfg(target_os = "dross")]
        if let Err(error) = self.device.finish_context(&self.context.borrow()) {
            self.remember("readback completion", &error);
            return None;
        }
        let flip_started = Instant::now();
        let stride = width * 4;
        for y in 0..height / 2 {
            let (upper, lower) = pixels.split_at_mut((height - y - 1) * stride);
            upper[y * stride..(y + 1) * stride].swap_with_slice(&mut lower[..stride]);
        }
        self.readback_timings
            .borrow_mut()
            .row_flip
            .record(flip_started.elapsed());
        RgbaImage::from_raw(width as u32, height as u32, pixels)
    }

    fn size(&self) -> PhysicalSize<u32> {
        self.size.get()
    }

    fn resize(&self, size: PhysicalSize<u32>) {
        if let Err(error) = self.try_resize(size) {
            self.remember("resize", &error);
        }
    }

    fn present(&self) {
        // Oscar presentation occurs separately, after readback, and respects
        // FrameDone before the shell reuses the shared window memory.
        if let Err(error) = self.make_current() {
            self.remember("present current", &error);
            return;
        }
        self.gleam.flush();
    }

    fn make_current(&self) -> Result<(), Error> {
        self.device.make_context_current(&self.context.borrow())
    }

    fn gleam_gl_api(&self) -> Rc<dyn Gl> {
        self.gleam.clone()
    }
    fn glow_gl_api(&self) -> Arc<glow::Context> {
        self.glow.clone()
    }

    fn create_texture(&self, surface: Surface) -> Option<(SurfaceTexture, u32, Size2D<i32>)> {
        let size = self.device.surface_info(&surface).size;
        let texture = self
            .device
            .create_surface_texture(&mut self.context.borrow_mut(), surface)
            .expect("native Surfman surface import");
        let object = self.device.surface_texture_object(&texture)?.0.get();
        Some((texture, object, size))
    }

    fn destroy_texture(&self, texture: SurfaceTexture) -> Option<Surface> {
        Some(
            self.device
                .destroy_surface_texture(&mut self.context.borrow_mut(), texture)
                .expect("native Surfman surface texture ownership"),
        )
    }

    fn connection(&self) -> Option<Connection> {
        Some(self.device.connection())
    }
}

impl Drop for NativeRenderingContext {
    fn drop(&mut self) {
        if let Err(error) = self.device.destroy_context(self.context.get_mut()) {
            eprintln!("browser: destroy rendering context: {error:?}");
        }
    }
}
