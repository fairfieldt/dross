//! ufsd: serves one partition of a UFS logical unit as a block device. See README.md.
//!
//! ```text
//! channel disk
//! native ufsd @disk=block %lun=0 %partition=userdata %writable=1
//! native fsd @disk=block @root=service %writable=1
//! ```
//!
//! PCI uses QEMU's UFS model. On SDM845, powered MMIO and scoped SMMU grants
//! select inherited takeover only; no failed takeover falls back to a PHY reset.
//! With `storage-admin` it is the phones' storage service instead (src/phone.rs).
#![no_std]
#![no_main]
extern crate alloc;
use dross_rt::bootstrap::Bootstrap;
use dross_rt::pci::Pci;
use dross_rt::{Handle, Error as NativeError, println};
use ufsd::block::Server;
use ufsd::hci::Hci;
use ufsd::native::{BlockChannel, Buffer, PCI_CLASS, Registers};
use ufsd::safety::{Disk, Selection};
use ufsd::ufs::{CONTROL_BYTES, NoPlatform, Ufs, WINDOW_BYTES};
dross_rt::main!(main);

const PCI_MS: u64 = 10_000;
type Driver = Ufs<Registers, Buffer, Buffer>;

enum StartError {
    Native(NativeError),
    Ufs(ufsd::Error),
    #[cfg(target_arch = "aarch64")]
    NotInheritable(ufsd::qcom::Handoff),
}
impl core::fmt::Display for StartError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Native(error) => write!(f, "native {error:?}"),
            Self::Ufs(error) => write!(f, "UFS {error:?}"),
            #[cfg(target_arch = "aarch64")]
            Self::NotInheritable(handoff) => write!(f, "not inheritable {handoff:?}"),
        }
    }
}
impl From<NativeError> for StartError {
    fn from(error: NativeError) -> Self { Self::Native(error) }
}
impl From<ufsd::Error> for StartError {
    fn from(error: ufsd::Error) -> Self { Self::Ufs(error) }
}

fn pci_controller(boot: &Bootstrap) -> Result<(Driver, Handle), StartError> {
    let pci = Pci::with_timeout(boot.handle("pci").ok_or(NativeError::NotFound)?, PCI_MS);
    let device = pci.find_class(PCI_CLASS).and_then(|bdf| pci.open(bdf))?;
    device.enable()?;
    let registers = device.map_bar(0)?;
    let mut space = device.dma_space()?;
    let control = Buffer::new(&mut space, CONTROL_BYTES)?;
    let window = Buffer::new(&mut space, WINDOW_BYTES)?;
    let window_handle = window.handle();
    let ufs = Ufs::bring_up(Hci::new(Registers::pci(registers)), control, window, &mut NoPlatform)?;
    Ok((ufs, window_handle))
}

#[cfg(target_arch = "aarch64")]
fn sdm845_controller(boot: &Bootstrap) -> Result<(Driver, Handle), StartError> {
    // The MMIO grant is issued only while the platform owner retains power
    // votes. Inspect idle state before replacing firmware's DMA translation.
    if boot.handle("resource/ufs-dma").or_else(||boot.handle("resource/qcom-ufs-dma")).is_none() { return Err(NativeError::NotFound.into()); }
    let hci = Hci::new(Registers::sdm845(boot)?);
    let handoff = ufsd::qcom::Handoff::read(&hci);
    println!("ufsd: SDM845 inherited controller {handoff:?}");
    if !handoff.inheritable() { return Err(StartError::NotInheritable(handoff)); }
    let mut space = ufsd::native::sdm845_dma(boot)?;
    let control = Buffer::new(&mut space, CONTROL_BYTES)?;
    let window = Buffer::new(&mut space, WINDOW_BYTES)?;
    let window_handle = window.handle();
    Ok((Ufs::inherit(hci, control, window)?, window_handle))
}


fn main(boot: Handle) -> i32 {
    let b = Bootstrap::read(boot).expect("ufsd bootstrap");
    // The phones' storage service (src/phone.rs): the broker names it serves instead of one partition on `block`.
    #[cfg(target_arch = "aarch64")]
    if b.handle("storage-admin").is_some() {
        return ufsd::phone::run(b);
    }
    let selection = match Selection::from_values(
        b.value("lun"),
        b.value("partition"),
        b.value("block-start"),
        b.value("block-count"),
        b.value("writable"),
    ) {
        Ok(selection) => selection,
        Err(error) => {
            println!("ufsd: refused: {error:?}");
            return 1;
        }
    };
    let Some(channel) = b.handle("block") else {
        println!("ufsd: needs block handle");
        return 1;
    };
    #[cfg(target_arch = "aarch64")]
    let controller = if b.handle("resource/qcom-ufs-power").or_else(||b.handle("resource/ufs-power")).is_some() {
        sdm845_controller(&b)
    } else {
        pci_controller(&b)
    };
    #[cfg(not(target_arch = "aarch64"))]
    let controller = pci_controller(&b);
    let (ufs, window_handle) = match controller {
        Ok(controller) => controller,
        Err(error) => {
            println!("ufsd: controller startup failed: {error}");
            return 1;
        }
    };
    let mut disk = match Disk::open(ufs, &selection) {
        Ok(disk) => disk,
        Err((mut ufs, error)) => {
            println!("ufsd: refused: {error:?}");
            let _ = ufs.stop();
            return 1;
        }
    };
    let view = *disk.view();
    for partition in &disk.partitions {
        println!("ufsd: LUN {} partition {}: blocks {}..={}", view.lun, partition.name, partition.first, partition.last);
    }
    println!(
        "ufsd: serving LUN {} blocks {} count {} of {} bytes, {}",
        view.lun,
        view.first,
        view.blocks,
        view.block_size,
        if view.writable { "writable" } else { "read-only" }
    );
    let mut channel = BlockChannel::new(channel, window_handle);
    let mut server = Server::of_run(dross_rt::service::Service::from(&b).start());
    println!("ufsd: generation {:#x}", server.generation());
    server.run(&mut disk, &mut channel);
    // The client has gone, after flushing what it cares about. A controller that won't stop keeps its memory.
    if let Err(error) = disk.stop() {
        println!("ufsd: controller did not stop: {error:?}");
        return 1;
    }
    println!("ufsd: stopped");
    0
}
