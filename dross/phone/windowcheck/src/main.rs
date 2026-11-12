//! Finite CPU-only controller and two real shared-window OSCR connections.
//! The separate windowd process receives the sole GPU/display authority.
extern crate alloc;
#[cfg(all(target_os = "dross", target_arch = "aarch64"))]
fn main() {
    dross_c_runtime::link();
    dross_rt::println!("phone-windowcheck: native CPU controller startup reached");
    let boot = dross_host::take_bootstrap().expect("explicit phone bootstrap");
    if let Err(error) = admission(&boot) {
        dross_rt::println!("phone-windowcheck: bootstrap admission refused {error:#}");
        dross_rt::sys::exit(1);
    }
    std::panic::set_hook(Box::new(|info| {
        dross_rt::println!("phone-windowcheck: panic {info}; custody held until finite recovery");
        dross_rt::sys::log_written();
        loop {
            dross_rt::sys::yield_now();
        }
    }));
    if let Err(error) = run(boot) {
        dross_rt::println!(
            "phone-windowcheck: IPC failed {error:#}; child/authority graph held until finite recovery"
        );
        dross_rt::sys::log_written();
        loop {
            dross_rt::sys::yield_now();
        }
    }
}
#[cfg(not(all(target_os = "dross", target_arch = "aarch64")))]
fn main() {
    panic!("requires native AArch64 Dross");
}

const FORWARD_HANDLES: &[&str] = &[
    "resource/qcom-gpu-power",
    "resource/qcom-adreno-gmu-dma",
    "resource/qcom-adreno-gmu-regs",
    "resource/qcom-adreno-gpu-regs",
    "resource/qcom-adreno-pdc",
    "resource/qcom-adreno-pdc-seq",
    "hardware/qcom-cmd-db",
    "resource/qcom-adreno-gpu-dma",
    "resource/qcom-adreno-zap-auth",
    "gmu",
    "sqe",
    "zap",
    "display",
];
const FORWARD_VALUES: &[&str] = &[
    "gmu-bytes",
    "sqe-bytes",
    "qcom-adreno-gmu-dma-group",
    "qcom-adreno-gmu-dma-granule",
    "qcom-adreno-gpu-dma-group",
    "qcom-adreno-gpu-dma-granule",
    "qcom-adreno-chip-id",
    "qcom-cmd-db-bytes",
    "width",
    "height",
    "stride",
    "offset",
    "format",
];
fn admission(boot: &dross_rt::bootstrap::Bootstrap) -> anyhow::Result<()> {
    use anyhow::{anyhow, ensure};
    let mut handles = std::collections::BTreeSet::new();
    for name in FORWARD_HANDLES {
        let handle = boot.handle(name).ok_or_else(|| anyhow!("missing {name}"))?;
        ensure!(handles.insert(handle.0), "aliased bootstrap handles");
    }
    ensure!(boot.handle("windowd").is_some(), "missing windowd image");
    for key in FORWARD_VALUES {
        ensure!(boot.value(key).is_some(), "missing {key}");
    }
    ensure!(
        boot.value_u64("width") == Some(1080)
            && boot.value_u64("height") == Some(2280)
            && boot.value("format") == Some("bgr"),
        "exact kernel panel metadata required"
    );
    Ok(())
}
#[cfg(all(target_os = "dross", target_arch = "aarch64"))]
fn run(boot: dross_rt::bootstrap::Bootstrap) -> anyhow::Result<()> {
    use anyhow::{anyhow, ensure};
    use dross_rt::{
        bootstrap::{self, Builder},
        sys,
    };
    use oscar_desktop::protocol::{Input, Message, Packet};
    use oscar_desktop_native::window::{Event, Window};
    let native = |error| anyhow!("native IPC {error:?}");
    let (input, seat) = sys::channel_create().map_err(native)?;
    let (control, lifetime) = sys::channel_create().map_err(native)?;
    let (first, client1) = sys::channel_create().map_err(native)?;
    let (second, client2) = sys::channel_create().map_err(native)?;
    let (report, report_sender) = sys::channel_create().map_err(native)?;
    let mut child = Builder::default()
        .handle("input", seat)
        .handle("control", lifetime)
        .handle("client/first", first)
        .handle("client/second", second)
        .handle("compositor-report", report_sender);
    for name in FORWARD_HANDLES {
        child = child.handle(name, boot.handle(name).unwrap());
    }
    for key in FORWARD_VALUES {
        child = child.value(key, boot.value(key).unwrap());
    }
    // CHANNEL_WRITE moves every handle from this controller, atomically. These
    // are original authorities, not dup() aliases; the controller never calls
    // a GPU driver or maps the display and has no GPU dependency in its graph.
    let process = bootstrap::spawn(
        boot.handle("windowd").unwrap(),
        "oscar-windowd-gpu",
        child,
        u64::MAX,
    )
    .map_err(native)?;
    let mut a =
        core::mem::ManuallyDrop::new(Window::open(client1, 320, 240, "Notes").map_err(native)?);
    let mut b =
        core::mem::ManuallyDrop::new(Window::open(client2, 160, 96, "Terminal").map_err(native)?);
    let mut pending = [false; 2];
    let mut completed = [0u32; 2];
    let mut sent = [0u32; 2];
    let mut pointer_seen = false;
    let until = std::time::Instant::now() + std::time::Duration::from_secs(3);
    let mut frame = 0;
    while std::time::Instant::now() < until {
        for (index, window, width, height, color) in [
            (0, &mut *a, 320usize, 240usize, 0x2468ac),
            (1, &mut *b, 160, 96, 0xb86b32),
        ] {
            loop {
                match window.poll(0) {
                    Ok(Some(Event::Input(Input::Pointer { .. }))) => pointer_seen = true,
                    Ok(Some(Event::Resized { .. })) => return Err(anyhow!("unexpected resize")),
                    Ok(_) => {}
                    Err(dross_rt::Error::ShouldWait | dross_rt::Error::TimedOut) => break,
                    Err(error) => return Err(native(error)),
                }
            }
            if window.can_present() {
                completed[index] += u32::from(pending[index]);
                let (at, bytes) = window.shared_memory();
                ensure!(
                    bytes >= (width * height * 4) as u64,
                    "short actual shared-window memory"
                );
                for y in 0..height {
                    for x in 0..width {
                        let pixel = if (x / 16 + y / 16 + frame / 4) & 1 == 0 {
                            color
                        } else {
                            0xe0d090
                        };
                        unsafe {
                            at.cast::<u32>().add(y * width + x).write_volatile(pixel);
                        }
                    }
                }
                dross_abi::io::device_fence();
                window.present_ready().map_err(native)?;
                sent[index] += 1;
                pending[index] = true;
            }
        }
        let packet = Packet::new(
            0,
            0,
            Message::Input(Input::Pointer {
                x: 120 + frame as i32 % 80,
                y: 160,
                down: false,
            }),
        );
        sys::channel_write(
            input,
            &packet.encode().map_err(|e| anyhow!("seat encode {e:?}"))?,
            &[],
        )
        .map_err(native)?;
        frame += 1;
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    ensure!(
        completed.iter().all(|&n| n >= 2),
        "insufficient real FrameDone credits {completed:?}"
    );
    ensure!(
        pointer_seen,
        "trusted seat did not reach either OSCR client"
    );
    // Window surfaces are CPU memory. The server snapshots their content into
    // its private GPU buffers; completed protocol closure never reclaims DMA.
    unsafe {
        core::mem::ManuallyDrop::drop(&mut a);
        core::mem::ManuallyDrop::drop(&mut b);
    }
    sys::close(control).map_err(native)?;
    let status = sys::process_wait(process, sys::after_ms(4000)).map_err(native)?;
    ensure!(status == 0, "actual windowd exited {status}");
    let mut receipt = [0u8; 16];
    let mut handles = [dross_rt::Handle(0); 1];
    let (bytes, count) = sys::channel_read(report, &mut receipt, &mut handles, sys::after_ms(500))
        .map_err(native)?;
    ensure!(
        bytes == 16 && count == 0 && &receipt[..4] == b"CPGM",
        "invalid actual compositor receipt"
    );
    let presents = u64::from_le_bytes(receipt[4..12].try_into().unwrap());
    let code = i32::from_le_bytes(receipt[12..].try_into().unwrap());
    ensure!(
        code == 0 && presents >= 2,
        "insufficient real GPU presents/clean stop {presents}/{code}"
    );
    let _ = sys::close(report);
    let _ = sys::close(process);
    let _ = sys::close(input);
    dross_rt::println!(
        "phone-windowcheck: real separate windowd, shared OSCR windows, seat input and FrameDone credits {completed:?}/{sent:?}; {presents} actual GPU presents, child clean CP/GMU stop and exit0"
    );
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn missing_or_aliased_authority_is_refused_before_child_spawn() {
        let mut boot = dross_rt::bootstrap::Bootstrap {
            handles: vec![],
            values: vec![],
        };
        assert!(admission(&boot).is_err());
        boot.handles = FORWARD_HANDLES
            .iter()
            .map(|name| ((*name).into(), dross_rt::Handle(7)))
            .collect();
        assert!(admission(&boot).is_err());
    }
}
