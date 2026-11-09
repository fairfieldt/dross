//! Finite native gpud acceptance. Errors retain the supervisor and child epoch.
extern crate dross_host;
#[path = "../../../../driver/gpud/src/proto.rs"]
#[allow(dead_code)]
mod proto;
use dross_abi::{rights, vm};
use dross_rt::{
    Handle,
    bootstrap::{Bootstrap, Builder},
    sys,
};
use sha2::{Digest, Sha256};
use std::{
    sync::atomic::{AtomicU32, Ordering},
    time::{Duration, Instant},
};
type Result<T> = std::result::Result<T, String>;
fn os<T>(r: dross_rt::sys::Result<T>) -> Result<T> {
    r.map_err(|e| format!("native operation: {e:?}"))
}
fn require(ok: bool, message: &str) -> Result<()> {
    if ok { Ok(()) } else { Err(message.into()) }
}
fn call(ch: Handle, op: u32, payload: &[u8]) -> Result<(Vec<u8>, Option<Handle>)> {
    let mut req = proto::bytes(&proto::Req {
        op,
        len: payload.len() as u32,
    })
    .to_vec();
    req.extend_from_slice(payload);
    os(sys::channel_write(ch, &req, &[]))?;
    let mut bytes = vec![0u8; proto::MAX_MSG];
    let mut handles = [Handle(0); 4];
    let (n, nh) = os(sys::channel_read(
        ch,
        &mut bytes,
        &mut handles,
        sys::after_ms(1500),
    ))?;
    let rep: proto::Rep = proto::read(&bytes[..n], 0).ok_or("short gpud reply")?;
    require(n == 8 + rep.len as usize && nh <= 1, "invalid reply shape")?;
    require(
        rep.status == 0,
        &format!("gpud op {op} returned {}", rep.status),
    )?;
    Ok((bytes[8..n].to_vec(), (nh == 1).then_some(handles[0])))
}
struct Buffer {
    bo: proto::BoRep,
    memory: Handle,
    address: u64,
    va: u64,
}
fn buffer(ch: Handle, va: u64) -> Result<Buffer> {
    let (bytes, memory) = call(
        ch,
        proto::BO_CREATE,
        proto::bytes(&proto::BoCreateReq {
            size: 4096,
            alignment: 4096,
            domains: 2,
            flags: 0,
        }),
    )?;
    let bo: proto::BoRep = proto::read(&bytes, 0).ok_or("short BO reply")?;
    require(
        bo.size == 4096 && bo.domain == 2,
        "unexpected buffer placement",
    )?;
    let memory = memory.ok_or("no native buffer Memory")?;
    let address = os(sys::vm_map(memory, 0, 4096, 0, vm::READ | vm::WRITE))?;
    call(
        ch,
        proto::VA,
        proto::bytes(&proto::VaReq {
            handle: bo.handle,
            operation: 1,
            flags: 14,
            pad: 0,
            va,
            offset: 0,
            size: 4096,
        }),
    )?;
    Ok(Buffer {
        bo,
        memory,
        address,
        va,
    })
}
fn free(ch: Handle, b: Buffer) -> Result<()> {
    call(
        ch,
        proto::VA,
        proto::bytes(&proto::VaReq {
            handle: b.bo.handle,
            operation: 2,
            flags: 0,
            pad: 0,
            va: b.va,
            offset: 0,
            size: 4096,
        }),
    )?;
    call(
        ch,
        proto::BO_FREE,
        proto::bytes(&proto::BoHandle {
            handle: b.bo.handle,
            pad: 0,
        }),
    )?;
    os(sys::vm_unmap(b.address, 4096))?;
    os(sys::close(b.memory))
}
fn exercise(root: Handle) -> Result<()> {
    let (_, ch) = call(root, proto::CONNECT, &[])?;
    let ch = ch.ok_or("CONNECT lacked channel")?;
    let (hello, pass) = call(ch, proto::HELLO, &[])?;
    require(pass.is_none(), "HELLO returned a Linux buffer fd")?;
    let hello: proto::HelloRep = proto::read(&hello, 0).ok_or("short hello")?;
    require(
        hello.version == proto::VERSION && hello.vendor_id == 0x1002 && hello.device_id == 0x6798,
        "requires the audited Tahiti hardware",
    )?;
    println!(
        "native-gpu: HELLO PCI {:04x}:{:02x}:{:02x}.{} VMID {}",
        hello.pci_domain, hello.pci_bus, hello.pci_dev, hello.pci_func, hello.vmid
    );
    let ib = buffer(ch, 0x1000000)?;
    let target = buffer(ch, 0x1001000)?;
    let started = Instant::now();
    let words = ib.address as *mut u32;
    let output = target.address as *mut u32;
    for i in 0..32u32 {
        let expected = 0xd0550000 | i;
        unsafe {
            std::ptr::write_volatile(output, 0);
            let packet = [
                0x20000001,
                target.va as u32,
                (target.va >> 32) as u32,
                expected,
                0xf0000000,
                0xf0000000,
                0xf0000000,
                0xf0000000,
            ];
            for (j, &v) in packet.iter().enumerate() {
                std::ptr::write_volatile(words.add(j), v);
            }
        }
        std::sync::atomic::fence(Ordering::SeqCst);
        let mut payload = proto::bytes(&proto::SubmitReq {
            ip_type: 2,
            ring: 0,
            num_ibs: 1,
            num_deps: 0,
        })
        .to_vec();
        payload.extend_from_slice(proto::bytes(&proto::IbDesc {
            va: ib.va,
            size_dw: 8,
            flags: 0,
        }));
        let (reply, _) = call(ch, proto::SUBMIT, &payload)?;
        let fence: proto::FenceRep = proto::read(&reply, 0).ok_or("short fence")?;
        call(
            ch,
            proto::WAIT,
            proto::bytes(&proto::WaitReq {
                fence: fence.fence,
                timeout_ns: 1_000_000_000,
            }),
        )?;
        std::sync::atomic::fence(Ordering::SeqCst);
        require(
            unsafe { std::ptr::read_volatile(output) } == expected,
            "GPU write readback mismatch",
        )?;
    }
    println!(
        "native-gpu: 32 SDMA submissions/fences/readbacks passed in {} us",
        started.elapsed().as_micros()
    );
    free(ch, target)?;
    free(ch, ib)?;
    os(sys::close(ch))?;
    os(sys::close(root))?;
    Ok(())
}
fn mesa_frame(boot: &Bootstrap, root: Handle) -> Result<bool> {
    let image = boot.handle("mesa-frame").ok_or("missing renderer ELF")?;
    let image_size = boot
        .value_u64("mesa-frame-size")
        .ok_or("missing renderer length")?;
    require(
        image_size > 0 && image_size <= os(sys::mem_size(image))?,
        "invalid renderer size",
    )?;
    let size = (image_size + 4095) & !4095;
    let address = os(sys::vm_map(image, 0, size, 0, vm::READ))?;
    let hash = Sha256::digest(unsafe {
        std::slice::from_raw_parts(address as *const u8, image_size as usize)
    });
    os(sys::vm_unmap(address, size))?;
    println!("native-gpu: loaded native Mesa ELF sha256={hash:x}");
    let (_, gpu) = call(root, proto::CONNECT, &[])?;
    let (result, child_result) = os(sys::channel_create())?;
    let child = os(dross_rt::bootstrap::spawn(
        image,
        "native-mesa-renderer",
        Builder::default()
            .value("program", "dross-mesa-frame")
            .value("boot-epoch", boot.value("boot-epoch").unwrap_or("0"))
            .handle("gpu", gpu.ok_or("missing Mesa GPU channel")?)
            .handle("result", child_result),
        u64::MAX,
    ))?;
    let mut header = [0u8; 32];
    let mut handles = [Handle(0); 1];
    let (n, nh) = match sys::channel_read(result, &mut header, &mut handles, sys::after_ms(45000)) {
        Ok(value) => value,
        Err(dross_rt::Error::PeerClosed) => {
            let status = os(sys::process_wait(child, sys::after_ms(5000)))?;
            require(status != 0, "renderer exited without a frame")?;
            os(sys::close(child))?;
            os(sys::close(result))?;
            os(sys::close(root))?;
            println!(
                "native-gpu: renderer exited status={status}; checking driver drain without killing its owner"
            );
            return Ok(false);
        }
        Err(error) => return Err(format!("renderer reply: {error:?}")),
    };
    if n == 8 && nh == 0 && header[..4] == *b"ABRT" {
        let status = i32::from_le_bytes(header[4..8].try_into().unwrap());
        require(
            status != 0 && os(sys::process_wait(child, sys::after_ms(5000)))? == 1,
            "invalid renderer abort",
        )?;
        os(sys::close(child))?;
        os(sys::close(result))?;
        os(sys::close(root))?;
        println!(
            "native-gpu: renderer initialization aborted before VkDevice, status={status}; checking driver drain"
        );
        return Ok(false);
    }
    require(n == 32 && nh == 1, "invalid native frame transfer")?;
    let offset = u64::from_le_bytes(header[0..8].try_into().unwrap());
    let length = u64::from_le_bytes(header[8..16].try_into().unwrap());
    require(
        header[16..]
            == [64u32, 64, 256, 1]
                .into_iter()
                .flat_map(u32::to_le_bytes)
                .collect::<Vec<_>>(),
        "invalid frame dimensions/format",
    )?;
    require(
        length == 16384 && offset % 4096 == 0,
        "invalid frame extent",
    )?;
    require(
        offset
            .checked_add(length)
            .is_some_and(|end| end <= sys::mem_size(handles[0]).unwrap_or(0)),
        "frame exceeds Memory",
    )?;
    // The transferred grant is read-only; enforce that at the independent consumer.
    require(
        sys::vm_map(handles[0], offset, length, 0, vm::READ | vm::WRITE).is_err(),
        "frame grant allowed writes",
    )?;
    let address = os(sys::vm_map(handles[0], offset, length, 0, vm::READ))?;
    let pixels = unsafe { std::slice::from_raw_parts(address as *const u8, length as usize) };
    let mut inside = 0;
    let mut outside = 0;
    for y in 0..64 {
        for x in 0..64 {
            let p = &pixels[(y * 64 + x) * 4..(y * 64 + x + 1) * 4];
            let xf = x as f64 + 0.5;
            let yf = y as f64 + 0.5;
            let left = 8.0 + (yf - 8.0) * 0.5;
            let right = 56.0 - (yf - 8.0) * 0.5;
            // Omit a pixel-wide edge so rasterization fill rules cannot decide the test.
            if yf > 9.0 && yf < 55.0 && xf > left + 1.0 && xf < right - 1.0 {
                require(
                    p[0] == 255 && (63..=64).contains(&p[1]) && p[2] == 0 && p[3] == 255,
                    "triangle interior mismatch",
                )?;
                inside += 1;
            } else if yf < 7.0 || yf > 57.0 || xf < left - 1.0 || xf > right + 1.0 {
                require(p == [0, 0, 0, 255], "clear region mismatch")?;
                outside += 1;
            }
        }
    }
    require(
        inside > 900 && outside > 2500,
        "insufficient independent pixel checks",
    )?;
    let hash = Sha256::digest(pixels);
    println!(
        "native-gpu: native Mesa frame imported read-only Memory, interior={inside} clear={outside} sha256={hash:x}"
    );
    os(sys::vm_unmap(address, length))?;
    os(sys::close(handles[0]))?;
    os(sys::channel_write(result, &[0; 4], &[]))?;
    require(
        os(sys::process_wait(child, sys::after_ms(10000)))? == 0,
        "renderer did not exit cleanly",
    )?;
    os(sys::close(child))?;
    os(sys::close(result))?;
    os(sys::close(root))?;
    println!(
        "native-gpu: native Mesa render/fence/cross-process Memory import and renderer exit passed"
    );
    Ok(true)
}
fn run(boot: Bootstrap) -> Result<bool> {
    println!(
        "native-gpu: supervisor source {}",
        option_env!("DROSS_BUILD_SHA").unwrap_or("unrecorded")
    );
    let image = boot.handle("gpud").ok_or("missing native gpud image")?;
    let image_size = boot
        .value_u64("gpud-size")
        .ok_or("missing exact gpud size")?;
    require(
        image_size > 0 && image_size <= os(sys::mem_size(image))?,
        "invalid image length",
    )?;
    let mapped_size = (image_size + 4095) & !4095;
    let address = os(sys::vm_map(image, 0, mapped_size, 0, vm::READ))?;
    let hash = Sha256::digest(unsafe {
        std::slice::from_raw_parts(address as *const u8, image_size as usize)
    });
    os(sys::vm_unmap(address, mapped_size))?;
    println!("native-gpu: loaded gpud ELF sha256={hash:x}");
    if boot.value("cpu-control") == Some("1") {
        let mut builder = Builder::default()
            .value("program", "gpud")
            .value("arg", "runtime-check");
        for (name, h) in &boot.handles {
            if name.starts_with("firmware/") {
                builder = builder.handle(
                    name,
                    os(sys::dup(*h, rights::READ | rights::MAP | rights::TRANSFER))?,
                );
            }
        }
        for (name, value) in &boot.values {
            if name.starts_with("firmware-size/") {
                builder = builder.value(name, value);
            }
        }
        let process = os(dross_rt::bootstrap::spawn(
            image,
            "gpud-native-control",
            builder,
            u64::MAX,
        ))?;
        require(
            os(sys::process_wait(process, sys::after_ms(10000)))? == 0,
            "native CPU control failed",
        )?;
        os(sys::close(process))?;
        println!("native-gpu: CPU control passed; no PCI/GPU opened");
        return Ok(true);
    }
    let (control, child_control) = os(sys::channel_create())?;
    let (gpu, child_gpu) = os(sys::channel_create())?;
    let mut builder = Builder::default()
        .value("program", "gpud")
        .value("arg", "serve")
        .value("arg", "0000:02:00.0")
        .value("boot-epoch", boot.value("boot-epoch").unwrap_or("0"))
        .handle(
            "pci",
            os(sys::dup(
                boot.handle("pci").ok_or("missing PCI")?,
                rights::ALL,
            ))?,
        )
        .handle("supervisor", child_control)
        .handle("client", child_gpu);
    for (name, &h) in boot
        .handles
        .iter()
        .map(|(n, h)| (n, h))
        .filter(|(n, _)| n.starts_with("firmware/") || n.as_str() == "vfct")
    {
        builder = builder.handle(
            name,
            os(sys::dup(h, rights::READ | rights::MAP | rights::TRANSFER))?,
        );
    }
    for (name, value) in &boot.values {
        if name.starts_with("firmware-size/") {
            builder = builder.value(name, value);
        }
    }
    let process = os(dross_rt::bootstrap::spawn(
        image,
        "gpud-native",
        builder,
        u64::MAX,
    ))?;
    let mut ready = [0u8; 8];
    let (n, nh) = os(sys::channel_read(
        control,
        &mut ready,
        &mut [],
        sys::after_ms(45000),
    ))?;
    require(
        n == 8 && nh == 0 && i64::from_le_bytes(ready) == 0,
        "native gpud not ready",
    )?;
    let is_mesa = boot.handle("mesa-frame").is_some();
    let success = if is_mesa {
        mesa_frame(&boot, gpu)?
    } else {
        exercise(gpu)?;
        true
    };
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        os(sys::channel_write(control, &1u32.to_le_bytes(), &[]))?;
        let (n, nh) = os(sys::channel_read(
            control,
            &mut ready,
            &mut [],
            sys::after_ms(1500),
        ))?;
        require(n == 8 && nh == 0, "invalid shutdown reply")?;
        let status = i64::from_le_bytes(ready);
        if status == 0 {
            break;
        }
        require(
            status == -16 && Instant::now() < deadline,
            "GPU not drained; custody retained",
        )?;
        std::thread::sleep(Duration::from_millis(10));
    }
    require(
        os(sys::process_wait(process, sys::after_ms(3000)))? == 0,
        "native driver exit was not clean",
    )?;
    os(sys::close(process))?;
    os(sys::close(control))?;
    if is_mesa {
        println!("native-gpu: checked native driver shutdown after Mesa success={success}");
    } else {
        println!(
            "native-gpu: native process, Memory buffers, real SDMA/fences and checked shutdown passed"
        );
    }
    Ok(success)
}
fn main() {
    let boot = dross_host::take_bootstrap().expect("native fixture bootstrap");
    let system = boot
        .handle("resource/system")
        .expect("finite return capability");
    let success = match run(boot) {
        Ok(success) => success,
        Err(error) => {
            println!("native-gpu: GPU_CUSTODY_RETAINED: {error}");
            let word = AtomicU32::new(0);
            loop {
                let _ = sys::park(&word, 0, u64::MAX);
            }
        }
    };
    println!("native-gpu: checked finite return in 80 seconds");
    std::thread::sleep(Duration::from_secs(80));
    sys::system_exit(system, if success { 0 } else { 1 });
}
