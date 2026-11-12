// SPDX-License-Identifier: GPL-2.0-only
use sio_empty_check::policy::{Layout, T8103, T8110};
fn emit(name: &str, l: Layout) {
    println!(
        "\"{name}\":{{\"tcr\":{},\"translate\":{},\"bypass\":{},\"ttbr\":{},\"ttbr_count\":{},\"ttbr_valid\":{},\"address_shift\":{},\"field_shift\":{},\"flush\":{},\"flush_sid2\":{},\"busy\":{},\"select\":{:?}}}",
        l.tcr,
        l.translate,
        l.bypass,
        l.ttbr,
        l.ttbr_count,
        l.ttbr_valid,
        l.address_shift,
        l.field_shift,
        l.flush,
        l.flush_sid2,
        l.busy,
        l.select.map(|(a, b)| [a, b]).as_slice()
    );
}
fn main() {
    println!("{{");
    emit("t8103", T8103);
    println!(",");
    emit("t8110", T8110);
    println!("}}");
}
