//! Saves the read-only C1MSX CMS capture handed over by atad to one new file.
#![no_std]
#![no_main]
extern crate alloc;

use alloc::{format, string::String, vec};
use atad::cms;
use dross_rt::{
    FOREVER, Handle,
    abi::vm,
    bootstrap::Bootstrap,
    deadline::{Deadline, Duration},
    println,
    protocol::filesystem::{Directory, File, open_flags::{CREATE, EXCLUSIVE, READ, WRITE}},
    sys,
};
dross_rt::main!(main);

const PIECE: usize = 1 << 20;

fn deadline() -> Deadline {
    Deadline::from_now(Duration::from_secs(120))
}

fn write_and_check(files: &mut Directory, mut file: File, name: &str, source: &[u8]) -> Result<(), String> {
    for (at, piece) in source.chunks(PIECE).enumerate() {
        let offset = (at * PIECE) as u64;
        file.write_all(offset, piece, deadline()).map_err(|error| format!("writing {name} at {offset}: {error:?}"))?;
    }
    file.sync(deadline()).map_err(|error| format!("syncing {name}: {error:?}"))?;
    drop(file);

    let mut file = files.open(name, READ, deadline()).map_err(|error| format!("opening {name} to check: {error:?}"))?;
    let mut back = vec![0u8; PIECE];
    for (at, wanted) in source.chunks(PIECE).enumerate() {
        let offset = (at * PIECE) as u64;
        file.read_exact_at(offset, &mut back[..wanted.len()], deadline()).map_err(|error| format!("checking {name} at {offset}: {error:?}"))?;
        if let Some(byte) = back[..wanted.len()].iter().zip(wanted).position(|(back, wanted)| back != wanted) {
            return Err(format!("{name} byte {} read back different", offset + byte as u64));
        }
    }
    drop(file);
    files.sync(deadline()).map_err(|error| format!("syncing the file system: {error:?}"))
}

fn create_and_check(files: &mut Directory, name: &str, source: &[u8]) -> Result<(), String> {
    let file = files
        .open(name, WRITE | CREATE | EXCLUSIVE, deadline())
        .map_err(|error| format!("creating {name} without replacing anything: {error:?}"))?;
    let saved = write_and_check(files, file, name, source);
    if saved.is_err() {
        let _ = files.remove(name, deadline());
        let _ = files.sync(deadline());
    }
    saved
}

fn run(boot: &Bootstrap) -> Result<(), String> {
    let channel = boot.handle("cms").ok_or("no `cms` channel")?;
    let mut bytes = [0u8; cms::MESSAGE_BYTES];
    let mut handles = [Handle(0)];
    let count = sys::channel_read(channel, &mut bytes, &mut handles, FOREVER).map_err(|error| format!("receiving the CMS dump: {error:?}"))?;
    if count.0 != cms::MESSAGE_BYTES || count.1 > 1 {
        if count.1 == 1 {
            let _ = sys::close(handles[0]);
        }
        return Err(format!("CMS dump reply has {} bytes and {} handles", count.0, count.1));
    }
    let Some(message) = cms::Message::decode(&bytes) else {
        if count.1 == 1 {
            let _ = sys::close(handles[0]);
        }
        return Err(String::from("malformed CMS dump reply"));
    };
    if message.status != 0 {
        if count.1 == 1 {
            let _ = sys::close(handles[0]);
        }
        return Err(format!("atad refused the CMS dump (status {})", message.status));
    }
    if count.1 != 1 || message.source != cms::SOURCE || message.bytes as usize != cms::BYTES {
        if count.1 == 1 {
            let _ = sys::close(handles[0]);
        }
        return Err(String::from("CMS dump reply names the wrong memory range"));
    }
    if message.zero > message.bytes
        || message.ff > message.bytes
        || message.zero + message.ff > message.bytes
        || message.chunks == 0
    {
        let _ = sys::close(handles[0]);
        return Err(String::from("CMS dump reply has invalid statistics"));
    }
    let memory = handles[0];
    if sys::mem_size(memory) != Ok(cms::BYTES as u64) {
        let _ = sys::close(memory);
        return Err(String::from("CMS dump memory has the wrong size"));
    }
    let mapped = match sys::vm_map(memory, 0, cms::BYTES as u64, 0, vm::READ) {
        Ok(mapped) => mapped,
        Err(error) => {
            let _ = sys::close(memory);
            return Err(format!("mapping the CMS dump: {error:?}"));
        }
    };
    // SAFETY: the received memory was size-checked, is mapped read-only for exactly this range, and remains mapped
    // through the save and check below.
    let source = unsafe { core::slice::from_raw_parts(mapped as *const u8, cms::BYTES) };
    let Some(mut files) = Directory::from_bootstrap(boot, "files") else {
        let _ = sys::vm_unmap(mapped, cms::BYTES as u64);
        let _ = sys::close(memory);
        return Err(String::from("no `files` directory"));
    };
    let name = boot.value("name").unwrap_or("cms-4.3.0-9-197.bin");
    let saved: Result<(), String> = (|| {
        create_and_check(&mut files, name, source)?;
        if let Some(report_name) = boot.value("report") {
            let pci = if message.evidence.valid {
                format!(
                    "host_revision={:#04x}\nhost_command={:#06x}\nhost_status={:#06x}\ntop_of_memory_register={:#06x}\nsm_ram_control={:#04x}\nextended_sm_ram_control={:#04x}\nide_status_before={:#06x}\nide_status_after={:#06x}\nbus_master_before={:#04x}\nbus_master_after={:#04x}\n",
                    message.evidence.host_revision,
                    message.evidence.host_command,
                    message.evidence.host_status,
                    message.evidence.top_of_memory,
                    message.evidence.sm_ram_control,
                    message.evidence.extended_sm_ram_control,
                    message.evidence.ide_status_before,
                    message.evidence.ide_status_after,
                    message.evidence.bus_master_before,
                    message.evidence.bus_master_after
                )
            } else {
                String::from("pci_evidence=unavailable\n")
            };
            let report = format!(
                "source={:#010x}\nbytes={}\nzero={}\nff={}\nfnv1a={:08x}\nchunks={}\nscratch_lba={:#x}\n{pci}",
                message.source, message.bytes, message.zero, message.ff, message.fnv1a, message.chunks, message.scratch_lba
            );
            create_and_check(&mut files, report_name, report.as_bytes())?;
        }
        Ok(())
    })();
    let _ = sys::vm_unmap(mapped, cms::BYTES as u64);
    let _ = sys::close(memory);
    saved?;
    if message.ff == message.bytes {
        println!("saved {name}: all bytes are ff; CMS was not exposed");
    } else {
        println!("saved {name}: {} bytes from physical {:#010x}", cms::BYTES, cms::SOURCE);
    }
    Ok(())
}

fn main(handle: Handle) -> i32 {
    let boot = Bootstrap::read(handle).expect("cms-save bootstrap");
    let _ = sys::close(handle);
    match run(&boot) {
        Ok(()) => 0,
        Err(error) => {
            println!("failed: {error}");
            1
        }
    }
}
