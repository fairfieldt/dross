// SPDX-License-Identifier: GPL-2.0-or-later
//! Verify the actual bounded final-FDT bytes; caller/broker still owns freshness.
use super::{guard, layout};
use sha2::{Digest, Sha256};
pub fn inspect(raw: &[u8], binding: guard::Binding) -> Result<layout::Qualified, layout::Error> {
    if raw.len() < 40 || raw.len() > 2 * 1024 * 1024 || binding.validate().is_err() {
        return Err(layout::Error::Link);
    }
    let digest = Sha256::digest(raw);
    if !digest
        .chunks_exact(8)
        .zip(binding.fdt)
        .all(|(b, v)| b == v.to_be_bytes())
    {
        return Err(layout::Error::Link);
    }
    let tree = fdt::Fdt::new(raw).map_err(|_| layout::Error::Property)?;
    if tree.total_size() != raw.len() {
        return Err(layout::Error::Property);
    }
    layout::inspect_bound(&tree, binding.boot, binding.adt)
}
