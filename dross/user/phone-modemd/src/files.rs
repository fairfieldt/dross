//! The modem's files for modemd (user/modemd/src/files.rs has the protocol): on each request on the `modem-files`
//! channel, the MBA, modem bundle and wlanmdsp are read from the active slot's modem partition through ufsd's
//! `block/modem` (read-only) and sealed by the kernel to their pinned files (ufsd::modem_load); the four NV images come from ufsd (its NV_IMAGES request), and all seven go back as handles.
use dross_rt::{Handle, bootstrap::Bootstrap, println, sys};
use modemd::files::{READY, REQUEST, refused};
use ufsd::{client::BlockClient, modem_load};

/// ufsd's read-only view of the active slot's modem partition.
pub const MODEM_PARTITION: &str = "block/modem";

/// What reading needs from the bootstrap: the modem-start authority the kernel's seal takes, and `storage`, the broker
/// view that reaches ufsd's `block/modem`.
pub struct Grants {
    authority: Handle,
    storage: Handle,
}
impl Grants {
    pub fn from(boot: &Bootstrap) -> Option<Self> {
        Some(Self {
            authority: boot.handle("resource/qcom-mss-start")?,
            storage: boot.handle("modem-storage")?,
        })
    }
}

fn read(grants: &Grants) -> Result<[Handle; 7], &'static str> {
    let mut partition = BlockClient::connect(grants.storage, MODEM_PARTITION).map_err(|e| {
        println!("phone-modemd: {MODEM_PARTITION}: {e:?}");
        "no block/modem"
    })?;
    let nv = partition.nv_images().map_err(|status| {
        println!("phone-modemd: no NV images from ufsd ({status})");
        "NV images"
    })?;
    let size = partition.len();
    let firmware = modem_load::load(grants.authority, partition, size).inspect_err(|_| {
        for h in nv {
            let _ = sys::close(h);
        }
    })?;
    Ok([firmware.mba, firmware.bundle, firmware.wlan, nv[0], nv[1], nv[2], nv[3]])
}

/// Answer modemd's requests on `channel` until it closes.
pub fn serve(channel: Handle, grants: Option<Grants>) {
    let mut request = [0u8; 64];
    loop {
        let Ok((n, nh)) = sys::channel_read(channel, &mut request, &mut [], dross_rt::FOREVER) else { return };
        if nh != 0 || &request[..n] != REQUEST {
            continue;
        }
        let answer = match &grants {
            None => Err("modem grants missing"),
            Some(grants) => read(grants),
        };
        match answer {
            Ok(handles) => {
                if sys::channel_write(channel, READY, &handles).is_err() {
                    for h in handles {
                        let _ = sys::close(h);
                    }
                }
                println!("phone-modemd: modem files sent");
            }
            Err(why) => {
                println!("phone-modemd: modem files refused: {why}");
                let _ = sys::channel_write(channel, &refused(why), &[]);
            }
        }
    }
}
