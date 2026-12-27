use std::fmt::Write;

fn main() {
    let dir = std::env::var("CARGO_MANIFEST_DIR").unwrap();
    if std::env::var("CARGO_CFG_TARGET_ARCH").unwrap() == "m68k" {
        println!("cargo:rustc-link-arg-bins=-T{dir}/m68k.ld");
        println!("cargo:rerun-if-changed=m68k.ld");
        println!("cargo:rerun-if-env-changed=DROSS_SOURCE_SHA");
        return;
    }
    if std::env::var("CARGO_CFG_TARGET_ARCH").unwrap() == "riscv64" {
        println!("cargo:rustc-link-arg-bins=-T{dir}/rv64.ld");
        println!("cargo:rerun-if-changed=rv64.ld");
        println!("cargo:rerun-if-env-changed=DROSS_RV_INIT");
        return;
    }
    if std::env::var("CARGO_CFG_TARGET_ARCH").unwrap() == "aarch64" {
        println!("cargo:rustc-link-arg-bins=-T{dir}/aarch64.ld");
        println!("cargo:rerun-if-changed=aarch64.ld");
        println!("cargo:rerun-if-env-changed=DROSS_A64_INIT");
        return;
    }
    if std::env::var("CARGO_CFG_TARGET_ARCH").unwrap() == "x86" {
        println!("cargo:rustc-link-arg-bins=-T{dir}/i586.ld");
        println!("cargo:rerun-if-changed=i586.ld");
        // One entry stub per vector: vectors without a CPU error code push a zero, then the vector number
        // (arch/i586/interrupts.rs). The stack's alignment says nothing in 32-bit mode, so a device interrupt
        // delivered on an error-code vector can't be told apart here; the 8259s are kept off those vectors.
        let mut s = String::new();
        let with_error = [8, 10, 11, 12, 13, 14, 17, 21, 29, 30];
        for v in 0..256 {
            writeln!(s, ".global isr_{v}\nisr_{v}:").unwrap();
            if !with_error.contains(&v) {
                writeln!(s, "    push 0").unwrap();
            }
            writeln!(s, "    push {v}\n    jmp isr_common").unwrap();
        }
        writeln!(s, ".section .rodata\n.balign 4\n.global ISR_TABLE\nISR_TABLE:").unwrap();
        for v in 0..256 {
            writeln!(s, "    .long isr_{v}").unwrap();
        }
        writeln!(s, ".text").unwrap();
        std::fs::write(format!("{}/isr.s", std::env::var("OUT_DIR").unwrap()), s).unwrap();
        return;
    }
    println!("cargo:rustc-link-arg-bins=-T{dir}/link.ld");
    println!("cargo:rerun-if-changed=link.ld");

    // One entry stub per vector: vectors without a CPU error code push a zero, then the vector number.
    // A device or IPI can also deliver vectors 16-31, and then the CPU pushes no error code. In 64-bit
    // mode the CPU aligns RSP to 16 bytes before pushing its 5-word frame (6 with an error code), so bit 3
    // of RSP says which happened. A delivery without the expected error code gets a zero one and the
    // vector with EXTERNAL (bit 8) set, so the frame keeps its layout (interrupts.rs).
    let mut s = String::new();
    let with_error = [8, 10, 11, 12, 13, 14, 17, 21, 29, 30];
    for v in 0..256 {
        writeln!(s, ".global isr_{v}\nisr_{v}:").unwrap();
        if with_error.contains(&v) {
            writeln!(s, "    test rsp, 8\n    jnz isr_{v}_external").unwrap();
        } else {
            writeln!(s, "    push 0").unwrap();
        }
        writeln!(s, "    push {v}\n    jmp isr_common").unwrap();
        if with_error.contains(&v) {
            writeln!(s, "isr_{v}_external:\n    push 0\n    push {}\n    jmp isr_common", v | 0x100).unwrap();
        }
    }
    writeln!(s, ".section .rodata\n.balign 8\n.global ISR_TABLE\nISR_TABLE:").unwrap();
    for v in 0..256 {
        writeln!(s, "    .quad isr_{v}").unwrap();
    }
    writeln!(s, ".text").unwrap();
    std::fs::write(format!("{}/isr.s", std::env::var("OUT_DIR").unwrap()), s).unwrap();
}
