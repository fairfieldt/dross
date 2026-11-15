// SPDX-License-Identifier: GPL-2.0-or-later
//! Test builds only (feature `inject-fault`, never in an image): one of Quake's render jobs fetches its vertex
//! control stream from an address its VM doesn't map, so the GPU faults in that client's context alone. The GPU
//! recovery test ships such an agxd to a running hallow, opens Quake beside other apps, and checks that only
//! Quake's realm goes, the firmware runs on and the others keep drawing (RECOVERY.md).
use apple_agx::render;
use core::sync::atomic::{AtomicU32, Ordering};

/// Quake's window as the launcher opens it on hallow (-width 960 -height 600); no other app draws at this size.
const SIZE: (u16, u16) = (960, 600);
/// About five seconds into Quake.
const AFTER: u32 = 300;
/// In every client VM's lower half, and mapped by none.
const UNMAPPED: u64 = 0x7f_0000_0000;
static SEEN: AtomicU32 = AtomicU32::new(0);

pub(super) fn render(parameters: &render::Parameters, vertex: &mut [u8]) {
    if (parameters.width_px, parameters.height_px) != SIZE
        || SEEN.fetch_add(1, Ordering::Relaxed) + 1 != AFTER
    {
        return;
    }
    let base = parameters.vdm_ctrl_stream_base.to_le_bytes();
    let mut replaced = 0;
    for at in 0..vertex.len().saturating_sub(7) {
        if vertex[at..at + 8] == base {
            vertex[at..at + 8].copy_from_slice(&UNMAPPED.to_le_bytes());
            replaced += 1;
        }
    }
    dross_rt::println!(
        "agx inject: render job {}x{} vertex control stream {:#x} -> {UNMAPPED:#x} ({replaced} fields)",
        SIZE.0,
        SIZE.1,
        parameters.vdm_ctrl_stream_base
    );
}
