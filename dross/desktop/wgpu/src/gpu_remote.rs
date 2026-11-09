//! Native game-side device. Mesa and its loaders live in the delegated service.
use anyhow::{Result, anyhow};
use dross_rt::{Handle, owned::OwnedHandle};
use std::time::Duration;
static ENDPOINT: dross_rt::Lock<Option<Handle>> = dross_rt::Lock::new(None);
pub(crate) fn initialize(endpoint: Handle) -> Result<()> {
    ENDPOINT.with(|slot| {
        anyhow::ensure!(slot.is_none(), "graphics connection already initialized");
        *slot = Some(endpoint);
        Ok(())
    })
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Backend {
    Vulkan,
    Gles,
}
impl Backend {
    pub fn parse(name: &str) -> Result<Self> {
        match name {
            "vulkan" => Ok(Self::Vulkan),
            "gles" => Ok(Self::Gles),
            _ => anyhow::bail!("unknown graphics backend"),
        }
    }
}
pub struct Gpu {
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    pub info: wgpu::AdapterInfo,
}
impl Gpu {
    pub fn new(backend: Backend, bus: Option<u32>) -> Result<Self> {
        Self::request(
            backend,
            bus,
            &wgpu::DeviceDescriptor {
                required_limits: wgpu::Limits::downlevel_defaults(),
                ..Default::default()
            },
        )
    }
    pub fn request(_: Backend, _: Option<u32>, desc: &wgpu::DeviceDescriptor<'_>) -> Result<Self> {
        // The supervisor selects the hosted backend and GPU while launching the
        // service. Applications receive one connection, not ambient GPU access.
        let endpoint = ENDPOINT
            .with(Option::take)
            .ok_or_else(|| anyhow!("no native graphics connection"))?;
        let (device, queue, info) =
            oscar_wgpu_client::connect(unsafe { OwnedHandle::from_raw(endpoint) }, desc)?;
        Ok(Self {
            device,
            queue,
            info,
        })
    }
    pub fn supports_native_import(&self) -> bool {
        oscar_wgpu_client::supports_native_import(&self.device)
    }
    pub fn wait(&self, submission: wgpu::SubmissionIndex) {
        wait(&self.device, submission);
    }
}
pub(crate) fn wait(device: &wgpu::Device, submission: wgpu::SubmissionIndex) {
    if let Err(error) = device.poll(wgpu::PollType::Wait {
        submission_index: Some(submission),
        timeout: Some(Duration::from_millis(500)),
    }) {
        eprintln!("graphics completion failed: {error}");
        std::process::abort();
    }
}
