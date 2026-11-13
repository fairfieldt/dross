// SPDX-License-Identifier: GPL-2.0-only
//! HFI configuration adapter over the common kernel-owned SDM845 power plan.
use crate::gmu::{Config, Mapping};
pub use qcom_platform::adreno::{Error, Plan, Registers, Settings, State, gpll0_even_rate};
pub fn config(settings: &Settings, chip_id: u32) -> Result<Config<'_>, Error> {
    if ![0x06030001, 0x06030002].contains(&chip_id) {
        return Err(Error::Clock);
    }
    Ok(Config {
        hfi: Mapping { iova: 0x60010000, bytes: 16384 },
        debug: Mapping { iova: 0x60014000, bytes: 16384 },
        log: Mapping { iova: 0x60018000, bytes: 16384 },
        gpu_levels: settings.gpu_levels(),
        gmu_levels: settings.gmu_levels(),
        initial_gpu_level: 1,
        bandwidth_kbps: 1648000,
        chip_id,
    })
}
