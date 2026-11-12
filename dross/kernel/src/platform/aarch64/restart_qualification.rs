// SPDX-License-Identifier: GPL-2.0-or-later
//! Compile-time reset inhibition is already active before this admission check.
//! A missing/incorrect loader identity parks; it never restores normal fallback.
pub const IMAGE_MARKER: &str = "DROSS_APPLE_RESTART_QUALIFICATION_V1_KERNEL_RESET_INHIBITED";
pub fn admit(fdt: &fdt::Fdt<'_>) {
    crate::println!("{IMAGE_MARKER}");
    let root = fdt.find_node("/").expect("qualification root");
    let compatible = |name| root.compatible().is_some_and(|c| c.all().any(|v| v == name));
    // QEMU is exclusively CPU qualification: no Apple MMIO or physical claim.
    if compatible("linux,dummy-virt") { return; }
    let chosen = fdt.find_node("/chosen").expect("qualification chosen");
    let number = |key| chosen.property(key).and_then(|p| <[u8; 8]>::try_from(p.value).ok()).map(u64::from_be_bytes);
    assert!(compatible("apple,j413") && compatible("apple,t8112")
        && chosen.property("dross,restart-qualification").and_then(|p| p.as_str()) == Some(IMAGE_MARKER)
        && number("dross,watchdog-seconds") == Some(0)
        && number("dross,recovery-watchdog-seconds") == Some(60), "restart qualification loader/platform identity");
}
