// SPDX-License-Identifier: GPL-2.0-or-later
use super::guard::{Binding, Error};
/// Strict version-2 bootstrap schema. This is shape validation, not custody proof.
pub fn decode(b: &dross_rt::bootstrap::Bootstrap) -> Result<Binding, Error> {
    let names = ["control", "boot", "asc", "sart", "guard"];
    let keys = [
        "profile", "version", "boot", "custody", "fdt0", "fdt1", "fdt2", "fdt3", "adt0", "adt1",
        "adt2", "adt3",
    ];
    if b.handles.len() != names.len()
        || b.values.len() != keys.len()
        || names
            .iter()
            .any(|name| b.handles.iter().filter(|v| v.0 == *name).count() != 1)
        || keys
            .iter()
            .any(|key| b.values.iter().filter(|v| v.0 == *key).count() != 1)
        || b.value_u64("profile") != Some(0x8112067c)
        || b.value_u64("version") != Some(2)
    {
        return Err(Error::Binding);
    }
    let word = |key: &str| b.value_u64(key).ok_or(Error::Binding);
    let mut fdt = [0; 4];
    let mut adt = [0; 4];
    for (i, key) in ["fdt0", "fdt1", "fdt2", "fdt3"].into_iter().enumerate() {
        fdt[i] = word(key)?;
    }
    for (i, key) in ["adt0", "adt1", "adt2", "adt3"].into_iter().enumerate() {
        adt[i] = word(key)?;
    }
    Binding {
        boot: word("boot")?,
        custody: word("custody")?,
        fdt,
        adt,
    }
    .validate()
}
