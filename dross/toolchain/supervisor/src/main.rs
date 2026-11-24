//! Adapts the ARM/RV execution-test bootstrap to a normal application launch.
#![no_std]
#![no_main]
extern crate alloc;
use dross_rt::{
    FOREVER, Handle,
    bootstrap::{self, Builder},
    sys,
};
static APP: &[u8] = include_bytes!(env!("DROSS_STD_APP"));
include!(concat!(env!("OUT_DIR"), "/grants.rs"));
dross_rt::main!(main);
fn copy_image(bytes: &[u8]) -> Handle {
    let length = (bytes.len() as u64).next_multiple_of(4096);
    let image = sys::mem_create(length, 0).expect("image memory");
    let at = sys::vm_map(
        image,
        0,
        length,
        0,
        dross_rt::abi::vm::READ | dross_rt::abi::vm::WRITE,
    )
    .unwrap();
    unsafe {
        core::ptr::copy_nonoverlapping(bytes.as_ptr(), at as *mut u8, bytes.len());
    }
    sys::vm_unmap(at, length).unwrap();
    image
}

fn main(bootstrap: Handle) -> i32 {
    let mut bytes = [0; 256];
    let mut handles = [Handle(0); 16];
    let (_, count) = sys::channel_read(bootstrap, &mut bytes, &mut handles, FOREVER)
        .expect("execution-test bootstrap");
    assert!(count >= 2);
    let system = handles[1];
    let image = copy_image(APP);
    let epoch = env!("DROSS_STD_BOOT_EPOCH");
    let (console, child_console) = sys::channel_create().unwrap();
    let mut builder = Builder::default()
        .handle("console", child_console)
        .value("boot-epoch", epoch)
        .value("program", "std-smoke")
        .value("arg", "native");
    for &(name, contents) in GRANTS {
        let grant = copy_image(contents);
        builder = builder.handle(name, grant);
    }
    let mut services = alloc::vec::Vec::new();
    let mut filesystem_shutdown = None;
    if let Some((files, disk)) = FILESYSTEM {
        let (block, disk_channel) = sys::channel_create().unwrap();
        let disk_image = copy_image(disk);
        services.push(
            bootstrap::spawn(
                disk_image,
                "test-ramdiskd",
                Builder::default()
                    .handle("disk", disk_channel)
                    .value("megabytes", "64"),
                u64::MAX,
            )
            .unwrap(),
        );
        sys::close(disk_image).unwrap();
        let (client, server) = sys::channel_create().unwrap();
        let (shutdown, shutdown_server) = sys::channel_create().unwrap();
        filesystem_shutdown = Some(shutdown);
        let fs_image = copy_image(files);
        services.push(
            bootstrap::spawn(
                fs_image,
                "test-fsd",
                Builder::default()
                    .handle("block", block)
                    .handle("files", server)
                    .handle("shutdown", shutdown_server)
                    .value("files-root", "/profile")
                    .value("writable", "1")
                    .value("format", "1")
                    .value("uuid", "56c2f918b0cd4c0a9cebfafdebb43d42")
                    .value("epoch", epoch),
                u64::MAX,
            )
            .unwrap(),
        );
        sys::close(fs_image).unwrap();
        builder = builder.handle("files", client);
    }
    let child = bootstrap::spawn(image, "std-smoke", builder, u64::MAX).expect("native launch");
    sys::close(image).unwrap();
    let timeout = option_env!("DROSS_STD_TIMEOUT_MS")
        .unwrap_or("30000")
        .parse::<u64>()
        .unwrap();
    let code = sys::process_wait(child, sys::after_ms(timeout)).expect("native completion");
    sys::close(child).unwrap();
    if let Some(shutdown) = filesystem_shutdown {
        use dross_rt::abi::storage_shutdown as wire;
        let until = sys::after_ms(3000);
        let (reply, reply_server) = sys::channel_create().unwrap();
        sys::channel_write(shutdown, &wire::request(until), &[reply_server])
            .expect("filesystem shutdown request");
        let mut bytes = [0; wire::REPLY_BYTES];
        let (size, handles) = sys::channel_read(reply, &mut bytes, &mut [], until)
            .expect("filesystem shutdown reply");
        let report = wire::Report::decode(&bytes[..size], handles).expect("filesystem shutdown report");
        assert_eq!(report.status(), 0, "filesystem shutdown: {report:?}");
        sys::close(reply).unwrap();
        sys::close(shutdown).unwrap();
        dross_rt::println!("std-supervisor: profile filesystem drained");
    }
    for service in services.into_iter().rev() {
        let _ = sys::process_terminate(service, 0);
        sys::process_wait(service, sys::after_ms(3000)).expect("test service termination");
        sys::close(service).unwrap();
    }
    let mut output = alloc::vec::Vec::new();
    let mut bytes = alloc::vec![0; 60 << 10];
    loop {
        match sys::channel_read(console, &mut bytes, &mut [], sys::clock()) {
            Ok((n, 0)) => output.extend_from_slice(&bytes[..n]),
            Err(dross_rt::Error::PeerClosed) => break,
            other => panic!("console result {other:?}"),
        }
    }
    if option_env!("DROSS_STD_CUSTOM_PROGRAM") == Some("1") {
        log_diagnostics(core::str::from_utf8(&output).expect("custom program diagnostic output"));
    } else {
        assert!(output.starts_with(b"BIN\xff\0END"));
        log_diagnostics(core::str::from_utf8(&output[8..]).expect("diagnostic output"));
        dross_rt::println!("std-supervisor: binary console passed");
    }
    dross_rt::println!("std-supervisor: exit={code}");
    sys::system_exit(system, if code == 0 { 0 } else { 1 })
}

// The kernel log syscall bounds each message. Preserve long test output and UTF-8 boundaries.
fn log_diagnostics(mut text: &str) {
    while !text.is_empty() {
        let mut end = text.len().min(1024);
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        sys::log(&text[..end]);
        text = &text[end..];
    }
}
