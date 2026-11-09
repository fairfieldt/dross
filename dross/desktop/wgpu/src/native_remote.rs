//! Native graphics service capability and window Memory import.
use anyhow::{Result, anyhow};
pub use oscar_wgpu_client::import;
pub fn initialize(boot: &dross_rt::bootstrap::Bootstrap) -> Result<()> {
    super::gpu::initialize(
        boot.handle("graphics")
            .ok_or_else(|| anyhow!("missing graphics service connection"))?,
    )
}
