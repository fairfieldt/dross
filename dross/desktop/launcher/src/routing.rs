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

/// A GPU job's children can still own DMA after its leader failed. Neither a
/// close deadline nor a later session stop may turn that into forced teardown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JobRetirement {
    Running,
    Retain,
    Terminate,
    Reap,
}

pub fn job_retirement(graphics: bool, leader_status: Option<i64>, remaining: Option<u64>, stop_all: bool) -> JobRetirement {
    if leader_status.is_none() && !stop_all {
        return JobRetirement::Running;
    }
    if graphics && leader_status != Some(0) {
        return JobRetirement::Retain;
    }
    match remaining {
        Some(0) => JobRetirement::Reap,
        Some(_) if !graphics => JobRetirement::Terminate,
        _ => JobRetirement::Retain,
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

/// Selected by init's desktop graph. A shipped launcher may still see the
/// older bootstrap format on a running image.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Provider {
    Software,
    NativeVulkan,
    GpudVulkan,
    GpudGles,
    Legacy,
}

impl Provider {
    pub fn select(profile: Option<&str>, driver: Option<&str>) -> Option<Self> {
        Some(match profile {
            Some("software") => Self::Software,
            Some("native-vulkan") => Self::NativeVulkan,
            Some("gpud-vulkan") => Self::GpudVulkan,
            Some("gpud-gles") => Self::GpudGles,
            // Previous M2 desktop graphs already identify their module.
            None if driver == Some("vulkan-honeykrisp") => Self::NativeVulkan,
            None => Self::Legacy,
            Some(_) => return None,
        })
    }

    pub fn for_app(self, native: bool, gpu: bool) -> Graphics {
        if native && !gpu {
            return Graphics::SOFTWARE;
        }
        match self {
            Self::Software => Graphics::SOFTWARE,
            Self::NativeVulkan if !native => Graphics::SOFTWARE,
            Self::NativeVulkan => Graphics {
                connections: Connections::Single,
                driver: Driver::Required,
                checked_close: true,
                backend: Some("vulkan"),
                native_module_only: true,
                linux_loader: false,
            },
            Self::GpudVulkan => Graphics {
                connections: Connections::OneOrMore,
                driver: if native {
                    Driver::Required
                } else {
                    Driver::None
                },
                checked_close: native || gpu,
                backend: Some("vulkan"),
                linux_loader: !native && gpu,
                ..Graphics::SOFTWARE
            },
            Self::GpudGles => Graphics {
                connections: Connections::Single,
                checked_close: native || gpu,
                backend: Some("gles"),
                linux_loader: !native && gpu,
                ..Graphics::SOFTWARE
            },
            Self::Legacy => Graphics {
                connections: Connections::Legacy,
                driver: Driver::Optional,
                checked_close: native,
                ..Graphics::SOFTWARE
            },
        }
    }

    /// The browser uses a single Vulkan renderer or its own software renderer.
    /// Its supervisor owns the checked stop and starts a new client after loss.
    pub fn for_browser(self, software: bool) -> Graphics {
        if matches!(self, Self::Software | Self::GpudGles) || (self == Self::Legacy && software) {
            return Graphics::SOFTWARE;
        }
        Graphics {
            connections: Connections::Single,
            ..self.for_app(true, true)
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Connections {
    None,
    Single,
    OneOrMore,
    /// Older configurations had no connection count contract for ordinary apps.
    Legacy,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Driver {
    None,
    Optional,
    Required,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GrantCount {
    pub name: &'static str,
    pub expected: &'static str,
    pub found: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Graphics {
    pub connections: Connections,
    pub driver: Driver,
    pub checked_close: bool,
    pub backend: Option<&'static str>,
    pub linux_loader: bool,
    native_module_only: bool,
}

impl Graphics {
    const SOFTWARE: Self = Self {
        connections: Connections::None,
        driver: Driver::None,
        checked_close: false,
        backend: None,
        linux_loader: false,
        native_module_only: false,
    };

    pub fn validate(self, gpu: usize, drivers: usize) -> Result<(), GrantCount> {
        let expected = match self.connections {
            Connections::Single if gpu != 1 => Some("exactly one"),
            Connections::OneOrMore if gpu == 0 => Some("at least one"),
            _ => None,
        };
        if let Some(expected) = expected {
            return Err(GrantCount {
                name: "gpu",
                expected,
                found: gpu,
            });
        }
        let expected = match self.driver {
            Driver::Required if drivers != 1 => Some("exactly one"),
            Driver::Optional if drivers > 1 => Some("at most one"),
            _ => None,
        };
        if let Some(expected) = expected {
            return Err(GrantCount {
                name: "vulkan-driver",
                expected,
                found: drivers,
            });
        }
        Ok(())
    }

    pub fn inherits(self, key: &str) -> bool {
        if key == "gpu-backend" && self.backend.is_some() {
            return false;
        }
        !self.native_module_only
            || !matches!(
                key,
                "gpu-bus"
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
