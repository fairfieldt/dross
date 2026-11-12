//! Native dross offscreen surfaces over the shared GL context API.
//!
//! Adapters are selected explicitly. Detached surfaces own RGBA8
//! snapshots; attaching or sampling one uploads those pixels into the receiving
//! context. This supplies real cross-thread surface ownership without sharing GL
//! object names or requiring a Linux display server. Widget surfaces and shared
//! GL object namespaces need native implementations before they can be used.

use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::{CString, c_void};
use std::marker::PhantomData;
use std::num::NonZeroU32;
use std::rc::{Rc, Weak};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

use dross_native_gl::{Api, Context as NativeContext};
use euclid::default::Size2D;
use glow::HasContext;

use crate::{
    ContextAttributeFlags, ContextAttributes, ContextID, Error, GLApi, SurfaceAccess, SurfaceID,
    SurfaceInfo, SurfaceType, WindowingApiError,
};

static NEXT_DEVICE: AtomicU64 = AtomicU64::new(1);
static NEXT_CONTEXT: AtomicU64 = AtomicU64::new(1);
static NEXT_SURFACE: AtomicUsize = AtomicUsize::new(1);

thread_local! {
    // Weak ownership lets make_no_context_current release the current context
    // without extending its lifetime or keeping a dangling native pointer.
    static CURRENT: RefCell<Option<Weak<NativeContext>>> = const { RefCell::new(None) };
}

/// A native GL connection. It has no ambient display or device authority.
#[derive(Clone, Debug)]
pub struct Connection {
    api: GLApi,
    selected: Option<AdapterKind>,
}

#[derive(Clone, Copy, Debug)]
enum AdapterKind {
    Software,
    #[cfg(target_arch = "aarch64")]
    ZinkHoneykrisp,
}

impl Connection {
    /// Select GLES for native contexts; adapter selection remains explicit.
    pub fn new() -> Result<Self, Error> {
        Self::with_gl_api(GLApi::GLES)
    }

    /// Select the GL API without opening an adapter or creating a context.
    pub fn with_gl_api(api: GLApi) -> Result<Self, Error> {
        Ok(Self {
            api,
            selected: None,
        })
    }

    /// Return the API this connection will request.
    pub fn gl_api(&self) -> GLApi {
        self.api
    }

    /// A fresh connection requires hardware. A software device's connection
    /// preserves that explicit adapter choice for consumers such as WebGL.
    pub fn create_adapter(&self) -> Result<Adapter, Error> {
        match self.selected {
            Some(AdapterKind::Software) => self.create_software_adapter(),
            #[cfg(target_arch = "aarch64")]
            Some(AdapterKind::ZinkHoneykrisp) => self.create_hardware_adapter(),
            None => self.create_hardware_adapter(),
        }
    }

    /// Select Zink/Honeykrisp only when compiled and the delegated GPU transport has
    /// already initialized successfully. Software is never an implicit fallback.
    pub fn create_hardware_adapter(&self) -> Result<Adapter, Error> {
        #[cfg(target_arch = "aarch64")]
        {
            dross_native_honeykrisp::device().ok_or(Error::NoAdapterFound)?;
            Ok(Adapter {
                api: self.api,
                kind: AdapterKind::ZinkHoneykrisp,
            })
        }
        #[cfg(not(target_arch = "aarch64"))]
        {
            Err(Error::NoAdapterFound)
        }
    }

    /// The delegated GPU has no implemented low-power adapter selection.
    pub fn create_low_power_adapter(&self) -> Result<Adapter, Error> {
        Err(Error::NoAdapterFound)
    }

    /// Explicitly request the shared softpipe backend, for example in a VM.
    pub fn create_software_adapter(&self) -> Result<Adapter, Error> {
        Ok(Adapter {
            api: self.api,
            kind: AdapterKind::Software,
        })
    }

    /// Open a thread-local device for the explicitly selected adapter.
    pub fn create_device(&self, adapter: &Adapter) -> Result<Device, Error> {
        if adapter.api != self.api {
            return Err(Error::IncompatibleAdapter);
        }
        Ok(Device {
            id: NEXT_DEVICE
                .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1))
                .map_err(|_| Error::Failed)?,
            adapter: adapter.clone(),
            _thread: PhantomData,
        })
    }

    /// Oscar capabilities are not representable by a foreign raw display handle.
    pub fn from_display_handle(_: raw_window_handle::DisplayHandle<'_>) -> Result<Self, Error> {
        Err(Error::IncompatibleRawDisplayHandle)
    }

    /// Retain a foreign widget description without dereferencing it. Creating a
    /// widget surface reports UnsupportedOnThisPlatform; no pointer is imported.
    ///
    /// # Safety
    /// The caller must obey raw-window-handle's lifetime requirements.
    pub unsafe fn create_native_widget_from_ptr(
        &self,
        _: *mut c_void,
        _: Size2D<i32>,
    ) -> NativeWidget {
        NativeWidget { _private: () }
    }

    /// Oscar uses delegated window channels, rather than foreign widget handles.
    pub fn create_native_widget_from_window_handle(
        &self,
        _: raw_window_handle::WindowHandle<'_>,
        _: Size2D<i32>,
    ) -> Result<NativeWidget, Error> {
        Err(Error::IncompatibleNativeWidget)
    }
}

/// An explicitly selected native adapter.
#[derive(Clone, Debug)]
pub struct Adapter {
    api: GLApi,
    kind: AdapterKind,
}

/// A thread-local device. Its contexts may not move between threads.
#[derive(Debug)]
pub struct Device {
    id: u64,
    adapter: Adapter,
    _thread: PhantomData<Rc<()>>,
}

/// A descriptor belongs to the device which created it.
#[derive(Clone, Copy, Debug)]
pub struct ContextDescriptor {
    device: u64,
    attributes: ContextAttributes,
}

/// A native GL context with an optional offscreen surface attachment.
pub struct Context {
    device: u64,
    id: ContextID,
    descriptor: ContextDescriptor,
    inner: Option<ContextInner>,
}

struct ContextInner {
    native: Rc<NativeContext>,
    gl: Rc<glow::Context>,
    unattached: glow::Framebuffer,
    bound: Option<BoundSurface>,
    // Depth/stencil and GL names stay on the creating thread while only the
    // detached surface's exclusive color snapshot crosses thread boundaries.
    detached: HashMap<usize, SurfaceGpu>,
}

impl Drop for Context {
    fn drop(&mut self) {
        assert!(
            self.inner.is_none() || std::thread::panicking(),
            "native Surfman contexts must be explicitly destroyed"
        );
    }
}

/// A widget cannot be opened without an Oscar capability adapter.
#[derive(Clone)]
pub struct NativeWidget {
    _private: (),
}

/// An independently owned, transferable bottom-up RGBA8 surface snapshot.
/// A bound surface is held exclusively by its rendering context.
#[derive(Debug)]
pub struct Surface {
    id: SurfaceID,
    context: ContextID,
    size: Size2D<i32>,
    attributes: ContextAttributes,
    access: SurfaceAccess,
    pixels: Vec<u8>,
    framebuffer: Option<glow::Framebuffer>,
    alive: bool,
}

impl Drop for Surface {
    fn drop(&mut self) {
        assert!(
            !self.alive || std::thread::panicking(),
            "native Surfman surfaces must be explicitly destroyed"
        );
    }
}

/// A read-only GL texture uploaded from an owned detached surface.
#[derive(Debug)]
pub struct SurfaceTexture {
    context: ContextID,
    texture: glow::Texture,
    surface: Surface,
    _thread: PhantomData<Rc<()>>,
}

struct BoundSurface {
    surface: Surface,
    gpu: SurfaceGpu,
}

struct SurfaceGpu {
    framebuffer: glow::Framebuffer,
    color: glow::Texture,
    depth_stencil: Option<glow::Renderbuffer>,
}

/// Direct CPU access to an unbound surface, with a byte stride and RGBA8 order.
pub struct SurfaceDataGuard<'a> {
    /// Bottom-up RGBA8 pixels, owned exclusively for the guard's lifetime.
    pub data: &'a mut [u8],
    /// Bytes between the starts of adjacent rows.
    pub stride: usize,
}

impl Device {
    /// Return the connection this device belongs to.
    pub fn connection(&self) -> Connection {
        Connection {
            api: self.adapter.api,
            selected: Some(self.adapter.kind),
        }
    }

    /// Return this device's selected adapter.
    pub fn adapter(&self) -> Adapter {
        self.adapter.clone()
    }

    /// Return the selected GL API.
    pub fn gl_api(&self) -> GLApi {
        self.adapter.api
    }

    fn inner<'a>(&self, context: &'a Context) -> Result<&'a ContextInner, Error> {
        if context.device != self.id {
            return Err(Error::IncompatibleContext);
        }
        context.inner.as_ref().ok_or(Error::IncompatibleContext)
    }

    /// Validate attributes without changing their requested API or profile.
    pub fn create_context_descriptor(
        &self,
        attributes: &ContextAttributes,
    ) -> Result<ContextDescriptor, Error> {
        if attributes
            .flags
            .contains(ContextAttributeFlags::COMPATIBILITY_PROFILE)
        {
            return Err(Error::UnsupportedGLProfile);
        }
        if attributes.version.major == 0 {
            return Err(Error::UnsupportedGLVersion);
        }
        Ok(ContextDescriptor {
            device: self.id,
            attributes: *attributes,
        })
    }

    /// Create a real GL context. Shared GL object namespaces are not implemented;
    /// use detached surface transfers to exchange rendered pixels instead.
    pub fn create_context(
        &self,
        descriptor: &ContextDescriptor,
        share_with: Option<&Context>,
    ) -> Result<Context, Error> {
        if descriptor.device != self.id {
            return Err(Error::IncompatibleContextDescriptor);
        }
        if share_with.is_some() {
            return Err(Error::Unimplemented);
        }
        let id = ContextID(
            NEXT_CONTEXT
                .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1))
                .map_err(|_| Error::Failed)?,
        );
        let previous = CURRENT.with(|current| current.borrow().clone());
        let version = descriptor.attributes.version;
        let api = match self.gl_api() {
            GLApi::GL => Api::OpenGl {
                major: version.major.into(),
                minor: version.minor.into(),
            },
            GLApi::GLES => Api::Gles {
                major: version.major.into(),
                minor: version.minor.into(),
            },
        };
        // The native drawable is only a dispatch bootstrap. Actual surfaces are
        // independent FBOs, so unbinding one preserves its own dimensions/pixels.
        let native = match self.adapter.kind {
            AdapterKind::Software => NativeContext::software(api, 1, 1),
            #[cfg(target_arch = "aarch64")]
            AdapterKind::ZinkHoneykrisp => {
                let device = dross_native_honeykrisp::device().ok_or(Error::NoAdapterFound)?;
                NativeContext::hardware(device, dross_native_gl::Driver::ZinkHoneykrisp, api, 1, 1)
            }
        }
        .map_err(Error::NativeGl)?;
        let native = Rc::new(native);
        // SAFETY: native made this context current and owns static GL entrypoints.
        let gl = Rc::new(unsafe {
            glow::Context::from_loader_function_cstr(|name| native.proc_address(name))
        });
        // An unattached context has an incomplete FBO, so rendering cannot
        // accidentally write to its bootstrap default drawable.
        let unattached = match unsafe { gl.create_framebuffer() } {
            Ok(framebuffer) => framebuffer,
            Err(_) => {
                if let Some(previous) = previous.as_ref().and_then(Weak::upgrade) {
                    previous.make_current().map_err(Error::NativeGl)?;
                } else {
                    native.release_current().map_err(Error::NativeGl)?;
                }
                CURRENT.with(|current| *current.borrow_mut() = previous);
                return Err(Error::ContextCreationFailed(WindowingApiError::BadAlloc));
            }
        };
        unsafe { gl.bind_framebuffer(glow::FRAMEBUFFER, Some(unattached)) };
        CURRENT.with(|current| *current.borrow_mut() = Some(Rc::downgrade(&native)));
        Ok(Context {
            device: self.id,
            id,
            descriptor: *descriptor,
            inner: Some(ContextInner {
                native,
                gl,
                unattached,
                bound: None,
                detached: HashMap::new(),
            }),
        })
    }

    /// Prove native queue completion before publishing pixels read by an embedder.
    /// Failure leaves the context and all its resources owned by the caller.
    pub fn finish_context(&self, context: &Context) -> Result<(), Error> {
        self.make_context_current(context)?;
        self.inner(context)?
            .native
            .drain()
            .map_err(Error::NativeGlDrain)
    }

    /// Destroy the context and its attached surface on the creating thread.
    pub fn destroy_context(&self, context: &mut Context) -> Result<(), Error> {
        self.make_context_current(context)?;
        // Keep every GL resource and the native context owned until completion
        // is proved. Native destruction repeats the check for late failures.
        self.inner(context)?
            .native
            .drain()
            .map_err(Error::NativeGlDrain)?;
        let mut inner = context.inner.take().ok_or(Error::IncompatibleContext)?;
        if let Some(bound) = inner.bound.take() {
            bound.gpu.destroy(&inner.gl);
            let mut surface = bound.surface;
            surface.alive = false;
        }
        for (_, gpu) in inner.detached.drain() {
            gpu.destroy(&inner.gl);
        }
        unsafe { inner.gl.delete_framebuffer(inner.unattached) };
        inner.native.release_current().map_err(Error::NativeGl)?;
        CURRENT.with(|current| *current.borrow_mut() = None);
        Ok(())
    }

    /// Return the descriptor this context was created from.
    pub fn context_descriptor(&self, context: &Context) -> ContextDescriptor {
        context.descriptor
    }

    /// Make a context current without changing its GL state.
    pub fn make_context_current(&self, context: &Context) -> Result<(), Error> {
        let inner = self.inner(context)?;
        inner.native.make_current().map_err(Error::NativeGl)?;
        CURRENT.with(|current| *current.borrow_mut() = Some(Rc::downgrade(&inner.native)));
        Ok(())
    }

    /// Release the actual current native context, if there is one.
    pub fn make_no_context_current(&self) -> Result<(), Error> {
        CURRENT.with(|current| {
            let mut current = current.borrow_mut();
            if let Some(native) = current.as_ref().and_then(Weak::upgrade) {
                native.release_current().map_err(Error::NativeGl)?;
            }
            *current = None;
            Ok(())
        })
    }

    /// Return the descriptor's unmodified requested attributes.
    pub fn context_descriptor_attributes(
        &self,
        descriptor: &ContextDescriptor,
    ) -> ContextAttributes {
        descriptor.attributes
    }

    /// Look up an entrypoint from the shared native GL dispatch table.
    pub fn get_proc_address(&self, context: &Context, name: &str) -> *const c_void {
        let Ok(inner) = self.inner(context) else {
            return std::ptr::null();
        };
        let Ok(name) = CString::new(name) else {
            return std::ptr::null();
        };
        inner.native.proc_address(&name)
    }

    /// Attach the surface's pixels to a real FBO in their owning context.
    pub fn bind_surface_to_context(
        &self,
        context: &mut Context,
        mut surface: Surface,
    ) -> Result<(), (Error, Surface)> {
        let check = (|| {
            let inner = self.inner(context)?;
            if !surface.alive || surface.context != context.id {
                return Err(Error::IncompatibleSurface);
            }
            if inner.bound.is_some() {
                return Err(Error::SurfaceAlreadyBound);
            }
            self.make_context_current(context)
        })();
        if let Err(error) = check {
            return Err((error, surface));
        }
        let inner = context.inner.as_mut().unwrap();
        if let Some(gpu) = inner.detached.remove(&surface.id.0) {
            let saved = unsafe { GlState::save(&inner.gl) };
            let uploaded = unsafe { upload_texture(&inner.gl, &surface, Some(gpu.color)) };
            unsafe { saved.restore(&inner.gl) };
            if let Err(error) = uploaded {
                inner.detached.insert(surface.id.0, gpu);
                return Err((error, surface));
            }
            surface.framebuffer = Some(gpu.framebuffer);
            unsafe {
                inner
                    .gl
                    .bind_framebuffer(glow::FRAMEBUFFER, Some(gpu.framebuffer));
            }
            inner.bound = Some(BoundSurface { surface, gpu });
            return Ok(());
        }
        match BoundSurface::new(&inner.gl, surface) {
            Ok(bound) => {
                unsafe {
                    inner
                        .gl
                        .bind_framebuffer(glow::FRAMEBUFFER, Some(bound.gpu.framebuffer))
                };
                inner.bound = Some(bound);
                Ok(())
            }
            Err(error) => Err(error),
        }
    }

    /// Finish rendering and return a transferable snapshot. On failure, the
    /// attachment remains owned by the context, so it can be retried/destroyed.
    pub fn unbind_surface_from_context(
        &self,
        context: &mut Context,
    ) -> Result<Option<Surface>, Error> {
        self.make_context_current(context)?;
        let inner = context.inner.as_mut().unwrap();
        if inner.bound.is_none() {
            return Ok(None);
        }
        inner
            .detached
            .try_reserve(1)
            .map_err(|_| Error::SurfaceImportFailed(WindowingApiError::BadAlloc))?;
        let Some(bound) = inner.bound.as_mut() else {
            return Ok(None);
        };
        let saved = unsafe { GlState::save(&inner.gl) };
        let surface_read_buffer;
        unsafe {
            inner
                .gl
                .bind_framebuffer(glow::READ_FRAMEBUFFER, Some(bound.gpu.framebuffer));
            surface_read_buffer = inner.gl.get_parameter_i32(glow::READ_BUFFER) as u32;
            inner.gl.read_buffer(glow::COLOR_ATTACHMENT0);
            inner.gl.bind_buffer(glow::PIXEL_PACK_BUFFER, None);
            inner.gl.pixel_store_i32(glow::PACK_ALIGNMENT, 1);
            inner.gl.pixel_store_i32(glow::PACK_ROW_LENGTH, 0);
            inner.gl.pixel_store_i32(glow::PACK_SKIP_PIXELS, 0);
            inner.gl.pixel_store_i32(glow::PACK_SKIP_ROWS, 0);
            inner.gl.read_pixels(
                0,
                0,
                bound.surface.size.width,
                bound.surface.size.height,
                glow::RGBA,
                glow::UNSIGNED_BYTE,
                glow::PixelPackData::Slice(Some(&mut bound.surface.pixels)),
            );
            inner.gl.finish();
        }
        let error = unsafe { inner.gl.get_error() };
        unsafe {
            inner.gl.read_buffer(surface_read_buffer);
            saved.restore(&inner.gl);
        }
        if error != glow::NO_ERROR {
            return Err(Error::SurfaceImportFailed(WindowingApiError::BadOperation));
        }
        // glFinish or a signaled lost-device fence alone does not prove GPU
        // completion. Keep the attachment and snapshot private until the real
        // native queue path confirms drain; failure retains every owner.
        inner.native.drain().map_err(Error::NativeGlDrain)?;
        let bound = inner.bound.take().unwrap();
        let mut surface = bound.surface;
        surface.framebuffer = None;
        inner.detached.insert(surface.id.0, bound.gpu);
        unsafe {
            inner
                .gl
                .bind_framebuffer(glow::FRAMEBUFFER, Some(inner.unattached))
        };
        Ok(Some(surface))
    }

    /// Return the unique ID of a context.
    pub fn context_id(&self, context: &Context) -> ContextID {
        context.id
    }

    /// Describe the FBO currently attached to a context.
    pub fn context_surface_info(&self, context: &Context) -> Result<Option<SurfaceInfo>, Error> {
        Ok(self
            .inner(context)?
            .bound
            .as_ref()
            .map(|bound| self.surface_info(&bound.surface)))
    }

    /// Allocate a genuine generic surface. Widget presentation needs an Oscar
    /// capability and is handled by the browser's window adapter for now.
    pub fn create_surface(
        &self,
        context: &Context,
        access: SurfaceAccess,
        surface_type: SurfaceType<NativeWidget>,
    ) -> Result<Surface, Error> {
        self.inner(context)?;
        let SurfaceType::Generic { size } = surface_type else {
            return Err(Error::UnsupportedOnThisPlatform);
        };
        let len = (size.width > 0 && size.height > 0)
            .then(|| {
                (size.width as usize)
                    .checked_mul(size.height as usize)?
                    .checked_mul(4)
            })
            .flatten()
            .ok_or(Error::SurfaceCreationFailed(WindowingApiError::BadValue))?;
        let mut pixels = Vec::new();
        pixels
            .try_reserve_exact(len)
            .map_err(|_| Error::SurfaceCreationFailed(WindowingApiError::BadAlloc))?;
        pixels.resize(len, 0);
        let id = SurfaceID(
            NEXT_SURFACE
                .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1))
                .map_err(|_| Error::Failed)?,
        );
        Ok(Surface {
            id,
            context: context.id,
            size,
            attributes: context.descriptor.attributes,
            access,
            pixels,
            framebuffer: None,
            alive: true,
        })
    }

    /// Upload a detached surface into the receiving context. Contexts may be on
    /// different threads; the exclusive Surface value carries the pixel snapshot.
    pub fn create_surface_texture(
        &self,
        context: &mut Context,
        surface: Surface,
    ) -> Result<SurfaceTexture, (Error, Surface)> {
        if !surface.alive {
            return Err((Error::IncompatibleSurface, surface));
        }
        if let Err(error) = self.make_context_current(context) {
            return Err((error, surface));
        }
        let gl = &context.inner.as_ref().unwrap().gl;
        let saved = unsafe { GlState::save(gl) };
        let uploaded = unsafe { upload_texture(gl, &surface, None) };
        unsafe { saved.restore(gl) };
        match uploaded {
            Ok(texture) => Ok(SurfaceTexture {
                context: context.id,
                texture,
                surface,
                _thread: PhantomData,
            }),
            Err(error) => Err((error, surface)),
        }
    }

    /// Destroy an unbound surface using its original context.
    pub fn destroy_surface(
        &self,
        context: &mut Context,
        surface: &mut Surface,
    ) -> Result<(), Error> {
        self.inner(context)?;
        if surface.context != context.id || !surface.alive {
            return Err(Error::IncompatibleSurface);
        }
        self.make_context_current(context)?;
        let inner = context.inner.as_mut().unwrap();
        if let Some(gpu) = inner.detached.remove(&surface.id.0) {
            gpu.destroy(&inner.gl);
        }
        surface.alive = false;
        surface.pixels.clear();
        Ok(())
    }

    /// Delete the receiver's texture and return the original transferable surface.
    pub fn destroy_surface_texture(
        &self,
        context: &mut Context,
        texture: SurfaceTexture,
    ) -> Result<Surface, (Error, SurfaceTexture)> {
        if texture.context != context.id {
            return Err((Error::IncompatibleSurfaceTexture, texture));
        }
        if let Err(error) = self.make_context_current(context) {
            return Err((error, texture));
        }
        unsafe {
            context
                .inner
                .as_ref()
                .unwrap()
                .gl
                .delete_texture(texture.texture)
        };
        Ok(texture.surface)
    }

    /// Native generic surfaces are sampled as ordinary 2D textures.
    pub fn surface_gl_texture_target(&self) -> u32 {
        glow::TEXTURE_2D
    }

    /// Generic surfaces are not attached to a display widget.
    pub fn present_bound_surface(&self, context: &mut Context) -> Result<(), Error> {
        self.inner(context)?;
        Err(Error::NoWidgetAttached)
    }

    /// Generic surfaces are not attached to a display widget.
    pub fn present_surface(&self, context: &Context, surface: &mut Surface) -> Result<(), Error> {
        self.inner(context)?;
        if surface.context != context.id {
            return Err(Error::IncompatibleSurface);
        }
        Err(Error::NoWidgetAttached)
    }

    /// Resize generic swap chains by creating/rebinding a new surface, as the
    /// cross-platform SwapChain implementation does. Widget resize is unavailable.
    pub fn resize_bound_surface(&self, context: &mut Context, _: Size2D<i32>) -> Result<(), Error> {
        self.inner(context)?;
        Err(Error::NoWidgetAttached)
    }

    /// Generic surfaces have fixed dimensions throughout their lifetime.
    pub fn resize_surface(
        &self,
        context: &Context,
        surface: &mut Surface,
        _: Size2D<i32>,
    ) -> Result<(), Error> {
        self.present_surface(context, surface)
    }

    /// Describe a surface and its FBO, if it is currently attached.
    pub fn surface_info(&self, surface: &Surface) -> SurfaceInfo {
        SurfaceInfo {
            size: surface.size,
            id: surface.id,
            context_id: surface.context,
            framebuffer_object: surface.framebuffer,
        }
    }

    /// Return the receiver-local texture name for read-only sampling.
    pub fn surface_texture_object(&self, texture: &SurfaceTexture) -> Option<glow::Texture> {
        Some(texture.texture)
    }

    /// Lock an unbound surface for direct CPU access when its access mode allows it.
    pub fn lock_surface_data<'a>(
        &self,
        context: &Context,
        surface: &'a mut Surface,
    ) -> Result<SurfaceDataGuard<'a>, Error> {
        self.inner(context)?;
        if surface.context != context.id || !surface.alive {
            return Err(Error::IncompatibleSurface);
        }
        if surface.access == SurfaceAccess::GPUOnly {
            return Err(Error::SurfaceDataInaccessible);
        }
        Ok(SurfaceDataGuard {
            stride: surface.size.width as usize * 4,
            data: &mut surface.pixels,
        })
    }
}

impl BoundSurface {
    fn new(gl: &glow::Context, mut surface: Surface) -> Result<Self, (Error, Surface)> {
        let saved = unsafe { GlState::save(gl) };
        let mut framebuffer = None;
        let mut color = None;
        let mut depth_stencil = None;
        let created = (|| {
            let target = unsafe { gl.create_framebuffer() }
                .map_err(|_| Error::SurfaceCreationFailed(WindowingApiError::BadAlloc))?;
            framebuffer = Some(target);
            unsafe { gl.bind_framebuffer(glow::FRAMEBUFFER, Some(target)) };
            let texture = unsafe { upload_texture(gl, &surface, None) }?;
            color = Some(texture);
            unsafe {
                gl.framebuffer_texture_2d(
                    glow::FRAMEBUFFER,
                    glow::COLOR_ATTACHMENT0,
                    glow::TEXTURE_2D,
                    Some(texture),
                    0,
                )
            };
            let flags = surface.attributes.flags;
            let depth = flags.contains(ContextAttributeFlags::DEPTH);
            let stencil = flags.contains(ContextAttributeFlags::STENCIL);
            if depth || stencil {
                let buffer = unsafe { gl.create_renderbuffer() }
                    .map_err(|_| Error::SurfaceCreationFailed(WindowingApiError::BadAlloc))?;
                depth_stencil = Some(buffer);
                let (format, attachment) = match (depth, stencil) {
                    (true, true) => (glow::DEPTH24_STENCIL8, glow::DEPTH_STENCIL_ATTACHMENT),
                    (true, false) => (glow::DEPTH_COMPONENT24, glow::DEPTH_ATTACHMENT),
                    _ => (glow::STENCIL_INDEX8, glow::STENCIL_ATTACHMENT),
                };
                unsafe {
                    gl.bind_renderbuffer(glow::RENDERBUFFER, Some(buffer));
                    gl.renderbuffer_storage(
                        glow::RENDERBUFFER,
                        format,
                        surface.size.width,
                        surface.size.height,
                    );
                    gl.framebuffer_renderbuffer(
                        glow::FRAMEBUFFER,
                        attachment,
                        glow::RENDERBUFFER,
                        Some(buffer),
                    );
                }
            }
            if unsafe { gl.check_framebuffer_status(glow::FRAMEBUFFER) }
                != glow::FRAMEBUFFER_COMPLETE
                || unsafe { gl.get_error() } != glow::NO_ERROR
            {
                return Err(Error::SurfaceCreationFailed(WindowingApiError::BadConfig));
            }
            Ok(())
        })();
        unsafe { saved.restore(gl) };
        if let Err(error) = created {
            unsafe {
                if let Some(buffer) = depth_stencil {
                    gl.delete_renderbuffer(buffer);
                }
                if let Some(texture) = color {
                    gl.delete_texture(texture);
                }
                if let Some(framebuffer) = framebuffer {
                    gl.delete_framebuffer(framebuffer);
                }
            }
            return Err((error, surface));
        }
        let framebuffer = framebuffer.unwrap();
        surface.framebuffer = Some(framebuffer);
        Ok(Self {
            surface,
            gpu: SurfaceGpu {
                framebuffer,
                color: color.unwrap(),
                depth_stencil,
            },
        })
    }
}

impl SurfaceGpu {
    fn destroy(self, gl: &glow::Context) {
        unsafe {
            if let Some(buffer) = self.depth_stencil {
                gl.delete_renderbuffer(buffer);
            }
            gl.delete_texture(self.color);
            gl.delete_framebuffer(self.framebuffer);
        }
    }
}

// Preserve pixel-transfer and object bindings: consumers such as WebRender cache
// these values, so an interop upload/readback must leave their state intact.
struct GlState {
    read: Option<glow::Framebuffer>,
    draw: Option<glow::Framebuffer>,
    texture: Option<glow::Texture>,
    renderbuffer: Option<glow::Renderbuffer>,
    pack_buffer: Option<glow::Buffer>,
    unpack_buffer: Option<glow::Buffer>,
    pixel_store: [(u32, i32); 8],
}

impl GlState {
    unsafe fn save(gl: &glow::Context) -> Self {
        unsafe {
            Self {
                read: NonZeroU32::new(gl.get_parameter_i32(glow::READ_FRAMEBUFFER_BINDING) as u32)
                    .map(glow::NativeFramebuffer),
                draw: NonZeroU32::new(gl.get_parameter_i32(glow::DRAW_FRAMEBUFFER_BINDING) as u32)
                    .map(glow::NativeFramebuffer),
                texture: NonZeroU32::new(gl.get_parameter_i32(glow::TEXTURE_BINDING_2D) as u32)
                    .map(glow::NativeTexture),
                renderbuffer: NonZeroU32::new(
                    gl.get_parameter_i32(glow::RENDERBUFFER_BINDING) as u32
                )
                .map(glow::NativeRenderbuffer),
                pack_buffer: NonZeroU32::new(
                    gl.get_parameter_i32(glow::PIXEL_PACK_BUFFER_BINDING) as u32
                )
                .map(glow::NativeBuffer),
                unpack_buffer: NonZeroU32::new(
                    gl.get_parameter_i32(glow::PIXEL_UNPACK_BUFFER_BINDING) as u32,
                )
                .map(glow::NativeBuffer),
                pixel_store: [
                    glow::PACK_ALIGNMENT,
                    glow::PACK_ROW_LENGTH,
                    glow::PACK_SKIP_PIXELS,
                    glow::PACK_SKIP_ROWS,
                    glow::UNPACK_ALIGNMENT,
                    glow::UNPACK_ROW_LENGTH,
                    glow::UNPACK_SKIP_PIXELS,
                    glow::UNPACK_SKIP_ROWS,
                ]
                .map(|key| (key, gl.get_parameter_i32(key))),
            }
        }
    }

    unsafe fn restore(self, gl: &glow::Context) {
        unsafe {
            gl.bind_framebuffer(glow::READ_FRAMEBUFFER, self.read);
            gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, self.draw);
            gl.bind_texture(glow::TEXTURE_2D, self.texture);
            gl.bind_renderbuffer(glow::RENDERBUFFER, self.renderbuffer);
            gl.bind_buffer(glow::PIXEL_PACK_BUFFER, self.pack_buffer);
            gl.bind_buffer(glow::PIXEL_UNPACK_BUFFER, self.unpack_buffer);
            for (key, value) in self.pixel_store {
                gl.pixel_store_i32(key, value);
            }
        }
    }
}

unsafe fn upload_texture(
    gl: &glow::Context,
    surface: &Surface,
    existing: Option<glow::Texture>,
) -> Result<glow::Texture, Error> {
    unsafe {
        let texture = match existing {
            Some(texture) => texture,
            None => gl
                .create_texture()
                .map_err(|_| Error::SurfaceTextureCreationFailed(WindowingApiError::BadAlloc))?,
        };
        gl.bind_buffer(glow::PIXEL_UNPACK_BUFFER, None);
        gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 1);
        gl.pixel_store_i32(glow::UNPACK_ROW_LENGTH, 0);
        gl.pixel_store_i32(glow::UNPACK_SKIP_PIXELS, 0);
        gl.pixel_store_i32(glow::UNPACK_SKIP_ROWS, 0);
        gl.bind_texture(glow::TEXTURE_2D, Some(texture));
        gl.tex_parameter_i32(
            glow::TEXTURE_2D,
            glow::TEXTURE_MIN_FILTER,
            glow::LINEAR as i32,
        );
        gl.tex_parameter_i32(
            glow::TEXTURE_2D,
            glow::TEXTURE_MAG_FILTER,
            glow::LINEAR as i32,
        );
        gl.tex_parameter_i32(
            glow::TEXTURE_2D,
            glow::TEXTURE_WRAP_S,
            glow::CLAMP_TO_EDGE as i32,
        );
        gl.tex_parameter_i32(
            glow::TEXTURE_2D,
            glow::TEXTURE_WRAP_T,
            glow::CLAMP_TO_EDGE as i32,
        );
        let format = if surface
            .attributes
            .flags
            .contains(ContextAttributeFlags::ALPHA)
        {
            glow::RGBA8
        } else {
            glow::RGB8
        };
        gl.tex_image_2d(
            glow::TEXTURE_2D,
            0,
            format as i32,
            surface.size.width,
            surface.size.height,
            0,
            glow::RGBA,
            glow::UNSIGNED_BYTE,
            glow::PixelUnpackData::Slice(Some(&surface.pixels)),
        );
        if gl.get_error() != glow::NO_ERROR {
            if existing.is_none() {
                gl.delete_texture(texture);
            }
            return Err(Error::SurfaceTextureCreationFailed(
                WindowingApiError::BadAlloc,
            ));
        }
        Ok(texture)
    }
}

/// Connection types required by Surfman's public backend interface.
pub mod connection {
    pub use super::Connection;
}
/// Context types required by Surfman's public backend interface.
pub mod context {
    pub use super::{Context, ContextDescriptor};
}
/// Device types required by Surfman's public backend interface.
pub mod device {
    pub use super::{Adapter, Device};
}
/// Surface types required by Surfman's public backend interface.
pub mod surface {
    pub use super::{NativeWidget, Surface, SurfaceTexture};
}

crate::implement_interfaces!();
