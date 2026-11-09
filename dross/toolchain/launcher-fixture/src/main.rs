//! Actual desktop launcher, native renderer and local server lifecycle.
#![no_std]
#![no_main]
extern crate alloc;
use dross_abi::rights;
use dross_rt::{
    Handle,
    bootstrap::{self, Bootstrap, Builder},
    deadline::{Deadline, Duration},
    owned::OwnedHandle,
    protocol::{
        directory,
        filesystem::{Directory, FileError, open_flags},
        schema,
    },
    sys,
};
dross_rt::main!(main);
fn main(handle: Handle) -> i32 {
    let b = Bootstrap::read(handle).unwrap();
    sys::close(handle).unwrap();
    let required = |name| b.handle(name).expect(name);
    let deadline = || Deadline::from_now(Duration::from_secs(10));
    let mut broker = directory::Client::new(unsafe { OwnedHandle::from_raw(required("probe")) });
    let connection = broker
        .connect(
            "assets",
            schema::PROTOCOL_FILES,
            directory::ENDPOINT_RIGHTS,
            deadline(),
        )
        .unwrap();
    let mut assets = Directory::new(connection.endpoint).unwrap();
    let mut pak = assets
        .open("id1/pak0.pak", open_flags::READ, deadline())
        .unwrap();
    assert_eq!(pak.read(0, 4, deadline()).unwrap(), b"PACK");
    assert!(matches!(
        assets.open(
            "id1/denied",
            open_flags::WRITE | open_flags::CREATE,
            deadline()
        ),
        Err(FileError::Denied)
    ));
    assert!(
        assets
            .open("../home/private", open_flags::READ, deadline())
            .is_err()
    );
    dross_rt::println!("ok: launcher assets are readable, confined and read-only");
    let hardware = b.handle("gpu").is_some();
    let mut packet = [0; 64];
    let private_network = if hardware {
        None
    } else {
        Some({
            let (driver, ethernet) = sys::channel_create().unwrap();
            sys::channel_write(
                driver,
                &[
                    b'O', b'E', b'T', b'H', 1, 0, 1, 0, 2, 0, 0, 0, 0, 2, 220, 5, 1, 0, 0, 0, 232,
                    3, 0, 0,
                ],
                &[],
            )
            .unwrap();
            let (ready, report) = sys::channel_create().unwrap();
            let netd = bootstrap::spawn(
                required("netd-image"),
                "launcher-loopback-netd",
                Builder::default()
                    .handle("ethernet", ethernet)
                    .handle("service", required("net-service"))
                    .handle("services", required("net-admin"))
                    .handle("ready", report)
                    .value("ip", "10.0.0.1")
                    .value("prefix", "24"),
                u64::MAX,
            )
            .unwrap();
            let (n, h) =
                sys::channel_read(ready, &mut packet, &mut [], sys::after_ms(10_000)).unwrap();
            assert!(n > 0 && h == 0);
            sys::close(ready).unwrap();
            (driver, netd)
        })
    };
    for round in 0..2 {
        let (control, launcher_control) = sys::channel_create().unwrap();
        let (observe, game_observer) = sys::channel_create().unwrap();
        let services = required(if round == 0 { "services1" } else { "services2" });
        let mut boot = Builder::default()
            .handle("services", services)
            .handle(
                "windowd",
                sys::dup(required("windowd"), rights::ALL).unwrap(),
            )
            .handle("control", launcher_control)
            .handle("grant/oscar-quake-session/observer", game_observer)
            .value("start", "quake-wgpu")
            .value("gpu-backend", "vulkan")
            .value("quake", b.value("quake").unwrap_or("/quake"))
            .value("boot-epoch", b.value("boot-epoch").unwrap());
        boot = if hardware {
            let mut boot = dross_rt::protocol::gpu::connections(&b, boot)
                .unwrap()
                .value("gpu-hardware", "1");
            if let Some(bus) = b.value("gpu-bus") {
                boot = boot.value("gpu-bus", bus);
            }
            boot
        } else {
            boot.value("gpu-software", "1")
        };

        for (name, h) in &b.handles {
            if name.starts_with("module/") || name.starts_with("file/") || name == "apps" {
                boot = boot.handle(
                    name,
                    sys::dup(
                        *h,
                        rights::READ | rights::MAP | rights::DUPLICATE | rights::TRANSFER,
                    )
                    .unwrap(),
                );
            }
        }
        let launcher =
            bootstrap::spawn(required("launcher-image"), "oscar-launcher", boot, u64::MAX).unwrap();
        let until = sys::after_ms(90_000);
        let mut worlds = 0;
        loop {
            assert_eq!(
                sys::channel_read(observe, &mut packet, &mut [], until).unwrap(),
                (32, 0)
            );
            let word = |i: usize| u32::from_le_bytes(packet[i * 4..i * 4 + 4].try_into().unwrap());
            if word(3) == 1 && word(4) == 1 {
                worlds += 1;
            }
            if worlds >= 30 {
                dross_rt::println!(
                    "ok: launcher round {round}: native world at frame {}",
                    word(0)
                );
                break;
            }
        }
        if hardware && round == 0 {
            sys::channel_write(observe, b"snap", &[]).unwrap();
            let mut attachment = [Handle(0)];
            let capture_deadline = sys::after_ms(10_000);
            loop {
                let (n, handles) =
                    sys::channel_read(observe, &mut packet, &mut attachment, capture_deadline)
                        .unwrap();
                assert_eq!(n, 32);
                if handles == 0 {
                    continue;
                }
                assert_eq!(handles, 1);
                let width = u32::from_le_bytes(packet[4..8].try_into().unwrap());
                let height = u32::from_le_bytes(packet[8..12].try_into().unwrap());
                assert!((1..=4096).contains(&width) && (1..=4096).contains(&height));
                assert_eq!(&packet[12..20], &[1, 0, 0, 0, 1, 0, 0, 0]);
                let memory = unsafe { OwnedHandle::from_raw(attachment[0]) }
                    .try_into_memory()
                    .unwrap();
                let bytes = u64::from(width) * u64::from(height) * 4;
                assert_eq!(memory.size().unwrap(), bytes.next_multiple_of(4096));
                assert!(
                    memory
                        .map(0, bytes.next_multiple_of(4096), dross_abi::vm::WRITE)
                        .is_err()
                );
                let mapping = memory
                    .map(0, bytes.next_multiple_of(4096), dross_abi::vm::READ)
                    .unwrap();
                let pixels =
                    unsafe { core::slice::from_raw_parts(mapping.as_ptr(), bytes as usize) };
                let mut ppm = alloc::format!("P6\n{width} {height}\n255\n").into_bytes();
                for pixel in pixels.chunks_exact(4) {
                    ppm.extend_from_slice(&[pixel[2], pixel[1], pixel[0]]);
                }
                let connection = broker
                    .connect(
                        "files",
                        schema::PROTOCOL_FILES,
                        directory::ENDPOINT_RIGHTS,
                        deadline(),
                    )
                    .unwrap();
                let mut files = Directory::new(connection.endpoint).unwrap();
                let path = alloc::format!("native-game-{}.ppm", b.value("boot-epoch").unwrap());
                let mut output = files
                    .open(
                        &path,
                        open_flags::WRITE | open_flags::CREATE | open_flags::EXCLUSIVE,
                        deadline(),
                    )
                    .unwrap();
                output.write_all(0, &ppm, deadline()).unwrap();
                output.sync(deadline()).unwrap();
                dross_rt::println!(
                    "ok: native game GPU readback saved: /data/home/{path} ({width}x{height})"
                );
                break;
            }
        }
        // Leave a bounded opportunity to observe the displayed world.
        let pause = sys::notify_create().unwrap();
        let _ = sys::notify_wait(pause, sys::after_ms(500));
        sys::close(pause).unwrap();
        sys::channel_write(control, b"stop", &[]).unwrap();
        assert_eq!(
            sys::channel_read(control, &mut packet, &mut [], sys::after_ms(40_000)).unwrap(),
            (8, 0)
        );
        assert_eq!(i64::from_le_bytes(packet[..8].try_into().unwrap()), 0);
        assert_eq!(sys::process_wait(launcher, sys::after_ms(2000)), Ok(0));
        for h in [launcher, control, observe] {
            sys::close(h).unwrap();
        }
        dross_rt::println!("ok: launcher round {round}: native game and server reaped");
    }
    if let Some((driver, netd)) = private_network {
        sys::close(driver).unwrap();
        if sys::process_wait(netd, sys::after_ms(3000)).is_err() {
            sys::process_terminate(netd, 0).unwrap();
            sys::process_wait(netd, sys::after_ms(2000)).unwrap();
        }
        sys::close(netd).unwrap();
    }
    dross_rt::println!("ok: native Quake launcher close/reopen acceptance");
    0
}
