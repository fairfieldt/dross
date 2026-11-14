//! Native offscreen GL contexts with explicitly selected implementations.
//! Software rendering needs no GPU capability. Hardware rendering uses the
//! GPU the program's Vulkan driver module admitted (dross-native-vulkan), through Zink, and never falls back
//! to software.
use std::ffi::{CStr, c_char, c_int, c_void};
use std::marker::PhantomData;
use std::ptr::NonNull;
use std::rc::Rc;

unsafe extern "C" {
    fn dross_gl_create_software(
        api: c_int,
        major: u32,
        minor: u32,
        width: u32,
        height: u32,
        error: *mut RawCreationError,
    ) -> *mut c_void;
    #[cfg(all(target_os = "dross", target_arch = "aarch64"))]
    fn dross_gl_create_hardware(
        driver: c_int,
        api: c_int,
        major: u32,
        minor: u32,
        width: u32,
        height: u32,
        error: *mut RawCreationError,
    ) -> *mut c_void;
    fn dross_gl_make_current(context: *mut c_void) -> c_int;
    fn dross_gl_release_current(context: *mut c_void) -> c_int;
    fn dross_gl_resize(context: *mut c_void, width: u32, height: u32) -> c_int;
    fn dross_gl_drain(context: *mut c_void, error: *mut RawDrainError) -> c_int;
    fn dross_gl_destroy_checked(context: *mut c_void, error: *mut RawDrainError) -> c_int;
    fn dross_gl_get_proc_address(name: *const c_char) -> Option<unsafe extern "C" fn()>;
    #[cfg(all(target_os = "dross", target_arch = "aarch64"))]
    fn dross_gl_set_blob_cache(
        put: unsafe extern "C" fn(*const c_void, std::ffi::c_long, *const c_void, std::ffi::c_long),
        get: unsafe extern "C" fn(*const c_void, std::ffi::c_long, *mut c_void, std::ffi::c_long) -> std::ffi::c_long,
    );
}

pub mod shader_cache;

#[repr(C)]
struct RawCreationError {
    stage: i32,
    error_number: i32,
    mesa_error: i32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct RawDrainError {
    stage: i32,
    error_number: i32,
    driver_status: i32,
}

const _: () = assert!(size_of::<RawCreationError>() == 12 && size_of::<RawDrainError>() == 12);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DrainStage {
    Arguments,
    Unproven,
    DeviceLost,
    GraphicsQueue,
    SparseQueue,
    ContextGraphics,
    ContextSparse,
    ScreenGraphics,
    ScreenSparse,
    Unknown(i32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DrainError {
    pub stage: DrainStage,
    pub native_errno: i32,
    /// A returned backend code for queue errors; None for observed device-lost
    /// or unproven state, whose original failure code is no longer available.
    pub driver_status: Option<i32>,
}

impl From<RawDrainError> for DrainError {
    fn from(error: RawDrainError) -> Self {
        Self {
            stage: match error.stage {
                1 => DrainStage::Arguments,
                2 => DrainStage::Unproven,
                3 => DrainStage::DeviceLost,
                4 => DrainStage::GraphicsQueue,
                5 => DrainStage::SparseQueue,
                6 => DrainStage::ContextGraphics,
                7 => DrainStage::ContextSparse,
                8 => DrainStage::ScreenGraphics,
                9 => DrainStage::ScreenSparse,
                other => DrainStage::Unknown(other),
            },
            native_errno: error.error_number,
            driver_status: (4..=9)
                .contains(&error.stage)
                .then_some(error.driver_status),
        }
    }
}

/// A driver destructor cannot report failure through Mesa's void ABI. Stop
/// before it can delete uncertain resources or falsely acknowledge shutdown.
#[cfg(all(target_os = "dross", target_arch = "aarch64"))]
#[unsafe(no_mangle)]
unsafe extern "C" fn dross_gl_retain_gpu_custody(error: *const RawDrainError) -> ! {
    use std::io::Write;
    unsafe extern "C" {
        fn dross_host_exit(code: i32) -> !;
    }
    // SAFETY: the private C bridge supplies a live stack record; copy it first.
    let error = DrainError::from(unsafe { *error });
    let _ = writeln!(
        std::io::stderr(),
        "native-gl: GPU_CUSTODY_RETAINED {error:?}; the GPU service keeps it, exiting"
    );
    // The GPU service, not this process, keeps custody of everything the GPU can still reach: agxd pins each
    // imported Memory in the kernel and owns what it created, and releases a realm's only after proving the GPU
    // is done with it. So the process may end instead of parking forever with its windows. It ends at once:
    // no unwinding or exit handlers run on the failed driver's state. 70 is EX_SOFTWARE.
    unsafe { dross_host_exit(70) }
}

#[derive(Clone, Copy, Debug)]
pub enum Api {
    OpenGl { major: u32, minor: u32 },
    Gles { major: u32, minor: u32 },
}

#[cfg(all(target_os = "dross", target_arch = "aarch64"))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Driver {
    ZinkHoneykrisp,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Create(CreationError),
    MakeCurrent,
    ReleaseCurrent,
    Resize,
    ContextLost,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CreationStage {
    Arguments,
    ContextAllocation,
    Winsys,
    Screen,
    ColorAttachment,
    DepthAttachment,
    StateTracker,
    MakeCurrent,
    Backend,
    Unknown(i32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MesaError {
    NoMemory,
    BadVersion,
    Unknown(i32),
}

/// Details of one failed request. No global or thread-local last-error slot is
/// used, and normal capability/version probes do not write to stderr.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CreationError {
    pub stage: CreationStage,
    pub native_errno: i32,
    pub mesa_error: Option<MesaError>,
}

impl From<RawCreationError> for CreationError {
    fn from(error: RawCreationError) -> Self {
        Self {
            stage: match error.stage {
                1 => CreationStage::Arguments,
                2 => CreationStage::ContextAllocation,
                3 => CreationStage::Winsys,
                4 => CreationStage::Screen,
                5 => CreationStage::ColorAttachment,
                6 => CreationStage::DepthAttachment,
                7 => CreationStage::StateTracker,
                8 => CreationStage::MakeCurrent,
                9 => CreationStage::Backend,
                other => CreationStage::Unknown(other),
            },
            native_errno: error.error_number,
            mesa_error: match error.mesa_error {
                -1 => None,
                1 => Some(MesaError::NoMemory),
                2 => Some(MesaError::BadVersion),
                other => Some(MesaError::Unknown(other)),
            },
        }
    }
}

/// A context and its offscreen color/depth drawable. Keep this on the creating
/// thread; GL dispatch is thread-local and no context-transfer API is provided.
pub struct Context {
    raw: NonNull<c_void>,
    width: u32,
    height: u32,
    _thread: PhantomData<Rc<()>>,
}

/// Proof that the program's Vulkan driver module admitted its GPU (`dross_native_vulkan::initialize`), not of
/// current GPU health or completion. Zink renders through that module.
#[cfg(all(target_os = "dross", target_arch = "aarch64"))]
pub struct Device {
    _private: (),
}

/// The GPU's token once the program's driver module has admitted it.
#[cfg(all(target_os = "dross", target_arch = "aarch64"))]
pub fn device() -> Option<&'static Device> {
    static DEVICE: Device = Device { _private: () };
    dross_native_vulkan::require_initialized().ok().map(|()| &DEVICE)
}

impl Context {
    /// Create and make current a software context. Version requests are minimums;
    /// unsupported versions fail rather than changing the requested API/profile.
    pub fn software(api: Api, width: u32, height: u32) -> Result<Self, Error> {
        Self::create(api, width, height, None)
    }

    /// Create an offscreen context on the explicitly delegated GPU. The token
    /// proves initialization of the shared process-owned transport; it does not
    /// transfer ownership or promise that a disconnected device remains usable.
    #[cfg(all(target_os = "dross", target_arch = "aarch64"))]
    pub fn hardware(
        _device: &'static Device,
        driver: Driver,
        api: Api,
        width: u32,
        height: u32,
    ) -> Result<Self, Error> {
        dross_native_vulkan::require_initialized().map_err(|_| {
            Error::Create(CreationError {
                stage: CreationStage::Backend,
                native_errno: 19, // ENODEV: no admitted owner, before enumeration.
                mesa_error: None,
            })
        })?;
        let driver = match driver {
            Driver::ZinkHoneykrisp => 2,
        };
        Self::create(api, width, height, Some(driver))
    }

    fn create(api: Api, width: u32, height: u32, driver: Option<c_int>) -> Result<Self, Error> {
        dross_c_runtime::link();
        let (kind, major, minor) = match api {
            Api::OpenGl { major, minor } => (0, major, minor),
            Api::Gles { major, minor } => (1, major, minor),
        };
        let mut error = RawCreationError {
            stage: 0,
            error_number: 0,
            mesa_error: -1,
        };
        // SAFETY: scalar arguments and a writable error record. The C frontend
        // returns exclusive context ownership and retains no reference to error.
        let raw = NonNull::new(unsafe {
            match driver {
                #[cfg(all(target_os = "dross", target_arch = "aarch64"))]
                Some(driver) => {
                    dross_gl_create_hardware(driver, kind, major, minor, width, height, &mut error)
                }
                None => dross_gl_create_software(kind, major, minor, width, height, &mut error),
                #[cfg(not(all(target_os = "dross", target_arch = "aarch64")))]
                Some(_) => unreachable!("hardware constructor requires its compiled backend"),
            }
        })
        .ok_or_else(|| Error::Create(error.into()))?;
        Ok(Self {
            raw,
            width,
            height,
            _thread: PhantomData,
        })
    }

    pub fn make_current(&self) -> Result<(), Error> {
        // SAFETY: this context remains on the creating thread and owns its pointer.
        match unsafe { dross_gl_make_current(self.raw.as_ptr()) } {
            1 => Ok(()),
            -1 => Err(Error::ContextLost),
            _ => Err(Error::MakeCurrent),
        }
    }

    pub fn release_current(&self) -> Result<(), Error> {
        // SAFETY: same thread and live context; C rejects a different current context.
        if unsafe { dross_gl_release_current(self.raw.as_ptr()) } != 0 {
            Ok(())
        } else {
            Err(Error::ReleaseCurrent)
        }
    }

    pub fn dimensions(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    pub fn resize(&mut self, width: u32, height: u32) -> Result<(), Error> {
        // SAFETY: the context exclusively owns its offscreen drawable.
        match unsafe { dross_gl_resize(self.raw.as_ptr(), width, height) } {
            1 => {}
            -1 => return Err(Error::ContextLost),
            _ => return Err(Error::Resize),
        }
        self.width = width;
        self.height = height;
        Ok(())
    }

    /// Finish the context's actual submission path and verify hardware queue
    /// completion. On failure, keep all owners alive and retain process GPU
    /// custody; a driver error is not proof that DMA work has stopped.
    pub fn drain(&self) -> Result<(), DrainError> {
        let mut error = RawDrainError::default();
        // SAFETY: thread-owned live context and a writable, unretained record.
        if unsafe { dross_gl_drain(self.raw.as_ptr(), &mut error) } == 1 {
            Ok(())
        } else {
            Err(error.into())
        }
    }

    /// Return a GL entrypoint, or null when its name is absent. Calling the
    /// result requires the matching C signature and a current compatible context.
    pub fn proc_address(&self, name: &CStr) -> *const c_void {
        // SAFETY: CStr supplies a terminated string, and Mesa returns static stubs.
        unsafe { dross_gl_get_proc_address(name.as_ptr()) }
            .map_or(std::ptr::null(), |function| function as *const c_void)
    }
}

impl Drop for Context {
    fn drop(&mut self) {
        // SAFETY: !Send/!Sync guarantees destruction on the creating thread.
        let mut error = RawDrainError::default();
        let status = unsafe { dross_gl_destroy_checked(self.raw.as_ptr(), &mut error) };
        #[cfg(all(target_os = "dross", target_arch = "aarch64"))]
        if status < 0 {
            // SAFETY: a failed drain leaves this context and its resources live.
            // The private handler copies the error and never returns/unwinds.
            unsafe { dross_gl_retain_gpu_custody(&error) };
        }
        assert_eq!(status, 1);
    }
}
