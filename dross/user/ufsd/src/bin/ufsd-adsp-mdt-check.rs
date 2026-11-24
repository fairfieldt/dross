//! Read the signed ADSP metadata on the active slot through ufsd's read-only modem partition.
#![no_std]
#![no_main]

extern crate alloc;

use dross_rt::{Handle, bootstrap::Bootstrap, println};
use sha2::{Digest, Sha256};
use ufsd::{client::BlockClient, modem_fat::Fat};

dross_rt::main!(run);

fn digest(view: Handle) -> Result<sha2::digest::Output<Sha256>, &'static str> {
    let partition = BlockClient::connect(view, "block/modem").map_err(|_| "modem partition unavailable")?;
    let length = partition.len();
    let mut fat = Fat::open(partition, length).map_err(|_| "invalid FAT volume")?;
    let file = fat.find(&["image", "adsp.mdt"]).map_err(|_| "missing signed ADSP metadata")?;
    if file.size != 7452 {
        return Err("unexpected signed metadata length");
    }
    let mut hash = Sha256::new();
    fat.read(&file, &mut |_, bytes| {
        hash.update(bytes);
        Ok(())
    }).map_err(|_| "ADSP metadata read failed")?;
    Ok(hash.finalize())
}

fn run(handle: Handle) -> i32 {
    let Ok(boot) = Bootstrap::read(handle) else { return 1 };
    let Some(view) = boot.handle("modem-storage") else { return 1 };
    let Some(slot @ ("a" | "b")) = boot.value("boot-slot") else { return 1 };
    match digest(view) {
        Ok(hash) => {
            println!("adsp-mdt-check: active slot {slot} image/adsp.mdt 7452 bytes sha256 {hash:x}");
            0
        }
        Err(reason) => {
            println!("adsp-mdt-check: {reason}");
            1
        }
    }
}
