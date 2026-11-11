// SPDX-License-Identifier: GPL-2.0-or-later
#[path = "../tests/common/mod.rs"]
mod common;
use apple_agx::{
    bootstrap::*,
    handoff::FlushSlot,
    uat::{ContextId, GpuVa, PageRange},
};

fn emit(kind: &str, base: u64, bytes: &[u8]) {
    let encoded: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    println!("{kind}\t{base:x}\t{encoded}");
}
fn main() {
    for index in 0..18 {
        let layout = ChannelId::new(index).unwrap().layout();
        println!(
            "layout\t{index:x}\t{:x}\t{:x}\t{:x}\t{:x}\t{:x}",
            layout.item_bytes(),
            layout.entries(),
            layout.subchannels(),
            layout.state_stride(),
            layout.write_pointer()
        );
    }
    for base in [0x1000000000, 0xffff_ff80_0000_0000] {
        emit("initdata", base, &common::init_data(base).encode().unwrap());
        let mut runtime = vec![0; RUNTIME_POINTERS_BYTES];
        common::runtime(base).encode_into(&mut runtime).unwrap();
        emit("runtime", base, &runtime);
        emit(
            "status",
            base,
            &firmware_status(common::channel(17, base)).unwrap(),
        );
        let mut bytes = common::hw_b();
        common::patch(base).apply(&mut bytes).unwrap();
        emit("hwdata-b", base, &bytes);
    }
    let mut stats = vec![0; FRAGMENT_STATS_BYTES];
    initialize_fragment_stats(&mut stats).unwrap();
    emit("fragment-stats", 0, &stats);
    emit("device-init", 0, &device_control_initialize());
    emit("device-idle-ts", 0, &device_control_update_idle_timestamp());
    for (slot, base, pages) in [
        (0, 0x4000, 1),
        (63, 0xffff_ff80_0000_4000, 0xffff),
        (64, 0xffff_ffff_ffff_c000, 1),
    ] {
        let id = if slot == 64 {
            FlushSlot::global()
        } else {
            FlushSlot::context(ContextId::new(slot).unwrap())
        };
        let range = PageRange::new(GpuVa::new(base).unwrap(), pages * 0x4000).unwrap();
        let bytes = firmware_cache_flush(id, range).unwrap();
        let encoded: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
        println!("fwctl\t{base:x}\t{slot:x}\t{pages:x}\t{encoded}");
    }
}
