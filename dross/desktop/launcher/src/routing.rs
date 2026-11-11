//! Capability and bootstrap routing; no device lookup or graphics initialization.
use alloc::vec::Vec;

/// Exit proofs survive disposal of the process capability that supplied them.
#[derive(Default)]
pub struct CheckedExits {
    failed: bool,
}
impl CheckedExits {
    pub fn record(&mut self, checked: bool, status: i64) {
        self.failed |= checked && status != 0;
    }
    pub fn clean(&self) -> bool {
        !self.failed
    }
}

/// Reap from one wait snapshot per child. Record checked failures before
/// removing ownership metadata, and close disposed process/control slots once.
pub fn reap_children<T: Copy + Eq>(
    running: &mut Vec<T>,
    graphics: &mut Vec<T>,
    managed: &mut Vec<(T, T)>,
    exits: &mut CheckedExits,
    mut wait: impl FnMut(T) -> Option<i64>,
    mut close: impl FnMut(T),
) {
    running.retain(|process| {
        let Some(status) = wait(*process) else {
            return true;
        };
        let supervisor = managed.iter().position(|(child, _)| child == process);
        exits.record(graphics.contains(process) || supervisor.is_some(), status);
        graphics.retain(|child| child != process);
        if let Some(index) = supervisor {
            let (_, control) = managed.remove(index);
            close(control);
        }
        close(*process);
        false
    });
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Architecture {
    X86_64,
    Aarch64,
    Riscv64,
    Other,
}
pub const ARCHITECTURE: Architecture = if cfg!(target_arch = "x86_64") {
    Architecture::X86_64
} else if cfg!(target_arch = "aarch64") {
    Architecture::Aarch64
} else if cfg!(target_arch = "riscv64") {
    Architecture::Riscv64
} else {
    Architecture::Other
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Graphics {
    pub fresh_connection: bool,
    pub native_agx: bool,
    pub checked_close: bool,
}
impl Graphics {
    /// legacy_supervisor retains the existing x86/RV catalog's Quake route.
    /// AArch64 native applications request their renderer explicitly with gpu.
    pub fn for_app(
        architecture: Architecture,
        native: bool,
        gpu: bool,
        legacy_supervisor: bool,
    ) -> Self {
        Self {
            fresh_connection: !native
                || gpu
                || (architecture != Architecture::Aarch64 && legacy_supervisor),
            native_agx: architecture == Architecture::Aarch64 && native && gpu,
            checked_close: native && gpu,
        }
    }
    /// The static native AGX path has no Linux loader, PCI selector or GLES
    /// environment. Other existing routes keep their supplied values.
    pub fn inherits(self, key: &str) -> bool {
        !self.native_agx
            || !matches!(
                key,
                "gpu-backend"
                    | "gpu-bus"
                    | "gpu-software"
                    | "LD_LIBRARY_PATH"
                    | "LD_PRELOAD"
                    | "VK_DRIVER_FILES"
                    | "EGL_PLATFORM"
                    | "DRI_PRIME"
                    | "LIBGL_ALWAYS_SOFTWARE"
                    | "GALLIUM_DRIVER"
            )
    }
}
