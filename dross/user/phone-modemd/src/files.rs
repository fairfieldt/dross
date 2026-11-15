//! The modem's files for modemd (src/../../modemd/src/files.rs has the protocol): on each request on the
//! `modem-files` channel, the UFS controller is lent (the disk flushed and stopped, as for any probe), the modem
//! partition's MBA, modem bundle and wlanmdsp are read and sealed by the kernel to their pinned files
//! (ufsd::modem_load), the four NV partitions are captured (ufsd's NV snapshot), and all seven go back as handles.
//! This is what ufsd will do once Phase 4.2 splits this process; modemd doesn't care which process answers.
use crate::storage::Owner;
use dross_rt::{Handle, bootstrap::Bootstrap, println, sys};
use modemd::files::{READY, REQUEST, refused};
use ufsd::{
    hci::Hci,
    modem_load,
    native::{Buffer, Registers},
    probe::{CONTROL_BYTES, NvInventory, NvSnapshot, NvStaging, PAYLOAD_BLOCKS},
};

/// What reading needs from the bootstrap: the modem-start authority the kernel's seal takes, and the UFS power
/// and register grants (the reads map the registers under their own lease, as every probe here does).
#[derive(Clone, Copy)]
pub struct Grants {
    authority: Handle,
    power: Handle,
    registers: Handle,
}
impl Grants {
    pub fn from(boot: &Bootstrap) -> Option<Self> {
        Some(Self {
            authority: boot.handle("resource/qcom-mss-start")?,
            power: boot.handle("resource/qcom-ufs-power")?,
            registers: boot.handle("resource/qcom-ufs-regs")?,
        })
    }
}

fn read(owner: &Owner, grants: Grants) -> Result<[Handle; 7], &'static str> {
    // Staging is private CPU memory and must exist before any UFS DMA.
    let staging = NvStaging::allocate_native().map_err(|_| "NV staging")?;
    let mut ufs = owner.lock();
    let space = ufs.lend().ok_or("UFS can't be lent")?;
    let registers = || Registers::sdm845_from(grants.power, grants.registers).map_err(|_| "UFS registers");
    let firmware = modem_load::load(grants.authority, registers()?, space)?;
    let control = Buffer::new(space, CONTROL_BYTES).map_err(|_| "control buffer")?;
    let inventory = NvInventory::attach(Hci::new(registers()?), control).map_err(|_| "NV inventory")?;
    let mut snapshot = NvSnapshot::new(inventory, staging);
    if snapshot.capture().is_err() || snapshot.blocks() != PAYLOAD_BLOCKS {
        let stop = snapshot.stop_and_zero();
        println!("modemd: NV snapshot blocks={} stop={stop:?}", snapshot.blocks());
        return Err("NV snapshot");
    }
    let nv = snapshot.publish().map_err(|_| "NV publish")?;
    Ok([firmware.mba, firmware.bundle, firmware.wlan, nv[0], nv[1], nv[2], nv[3]])
}

/// Answer modemd's requests on `channel` for the life of the process, on a thread of its own.
pub fn serve(owner: Owner, channel: Handle, grants: Option<Grants>) {
    let thread = dross_rt::thread::spawn_with(
        dross_rt::thread::Options { stack_bytes: 1 << 20, ..Default::default() },
        move || {
            let mut request = [0u8; 64];
            loop {
                let Ok((n, nh)) = sys::channel_read(channel, &mut request, &mut [], u64::MAX) else { return };
                if nh != 0 || &request[..n] != REQUEST {
                    continue;
                }
                let answer = match grants {
                    None => Err("modem grants missing"),
                    Some(grants) => read(&owner, grants),
                };
                match answer {
                    Ok(handles) => {
                        if sys::channel_write(channel, READY, &handles).is_err() {
                            for h in handles {
                                let _ = sys::close(h);
                            }
                        }
                        println!("modemd: modem files sent");
                    }
                    Err(why) => {
                        println!("modemd: modem files refused: {why}");
                        let _ = sys::channel_write(channel, &refused(why), &[]);
                    }
                }
            }
        },
    );
    match thread {
        Ok(t) => {
            let _ = t.detach();
        }
        Err(e) => println!("modemd: no files thread {e:?}"),
    }
}
