// SPDX-License-Identifier: GPL-2.0-only
//! CPU-only qualification carrier. It has no audio/output capability.
#[cfg(target_os = "dross")]
extern crate dross_host;

fn main() {
    #[cfg(target_os = "dross")]
    dross_c_runtime::link();
    dross_speaker_model::qualify_model();
    dross_speaker_model::qualify_boundary();
    #[cfg(target_os = "dross")]
    dross_speaker_model::qualify_ipc();
}
