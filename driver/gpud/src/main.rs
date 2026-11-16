//! gpud: userspace D700 hardware, per-client GPU address spaces and bounded
//! rendering/compute submission, through either VFIO or dross capabilities.

// Off Linux only the tests use the probe.
#![cfg_attr(not(any(target_os = "linux", target_os = "dross")), allow(dead_code))]

#[cfg(any(target_os = "linux", target_os = "dross"))]
mod cedar;
mod cedar_pcid;
#[cfg(target_os="dross")]
extern crate dross_c_runtime as libc;
mod dma_smoke;
#[cfg(any(target_os = "linux", target_os = "dross"))]
mod hw;
mod probe;
#[cfg(any(target_os = "linux", target_os = "dross"))]
mod proto;
#[cfg(any(target_os = "linux", target_os = "dross"))]
mod serve;
#[cfg(any(target_os = "linux", target_os = "dross"))]
mod transport;
mod si;
mod vangogh;
mod dcn;
mod dcn_status;
#[cfg(any(target_os = "linux", target_os = "dross"))]
mod soc15;
mod client_va;
mod stall;
mod retirement;
#[cfg(any(target_os="linux",target_os="dross"))]
mod display;
#[cfg(any(target_os = "linux", target_os = "dross"))]
mod supervisor;
#[cfg(any(target_os = "linux", target_os = "dross"))]
mod stop;

use anyhow::Result;
use clap::{Parser, Subcommand};
use std::path::{Path, PathBuf};

#[derive(Parser)]
#[command(about = "Userspace AMD GPU driver")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    #[cfg(target_os="dross")]
    /// Check the native C driver runtime without opening a PCI function.
    RuntimeCheck,
    /// Check the Van Gogh SDMA ring, indirect buffer and MSI completion.
    DeckSdmaTest {
        address: String,
        #[arg(long)]
        discovery: PathBuf,
        #[arg(long, default_value = "/lib/firmware")]
        firmware_dir: String,
        /// Also initialize the graphics and compute queues and test their IBs.
        #[arg(long)]
        graphics: bool,
    },
    /// Check Van Gogh GMC initialization, table readback and invalidation.
    DeckMemoryTest {
        address: String,
        #[arg(long)]
        discovery: PathBuf,
    },
    /// Check firmware-mode DCN scanout flips and restore the original surface.
    DeckDisplayTest {
        address: String,
        #[arg(long)]
        discovery: PathBuf,
    },
    /// Decode a captured AMD IP discovery binary without opening hardware.
    Discovery {
        /// Linux debugfs amdgpu_discovery blob, copied while amdgpu owns the GPU.
        path: PathBuf,
    },
    /// Open a GPU bound to vfio-pci and check config space, VBIOS, registers, VRAM, DMA mappings and MSI.
    Probe {
        /// PCI address, e.g. 0000:02:00.0
        address: String,
        /// The ACPI VFCT table holding the VBIOS images.
        #[arg(long, default_value = "/sys/firmware/acpi/tables/VFCT")]
        vfct: PathBuf,
        /// Write the GPU's VBIOS image from VFCT here.
        #[arg(long)]
        dump_vbios: Option<PathBuf>,
        /// Only read: no VRAM test, no MSI route.
        #[arg(long)]
        read_only: bool,
        /// Captured IP discovery binary for a SoC15 register probe.
        #[arg(long)]
        discovery: Option<PathBuf>,
    },
    /// Have the GPU's DMA engine (no microcode needed) write a dword to VRAM and to an IOMMU-mapped host buffer.
    DmaSmoke {
        /// PCI address, e.g. 0000:02:00.0
        address: String,
    },
    /// Serve Cedar's Radeon interface, to the `client` channels of the bootstrap message. The display
    /// supervisor starts this.
    Cedar,
    /// Bring the GPU up and serve clients (RADV through libgpud_drm.so): on dross the `client` channels of the
    /// bootstrap message, on Linux a Unix socket.
    Serve {
        /// PCI address, e.g. 0000:02:00.0
        address: String,
        #[arg(long, default_value = "/lib/firmware")]
        firmware_dir: String,
        /// On Linux. Default: /run/gpud/ADDRESS.sock, where libgpud_drm.so looks for every GPU.
        #[arg(long)]
        socket: Option<String>,
        /// Captured IP discovery metadata required by Van Gogh.
        #[arg(long)]
        discovery: Option<PathBuf>,
        /// Take over the LCD Deck's firmware display with Linux's Display Core.
        #[arg(long)]
        display_core: bool,
    },
    /// Initialize a supported AMD GPU and run its ring and IB tests.
    Init {
        /// PCI address, e.g. 0000:02:00.0
        address: String,
        /// Directory containing amdgpu firmware files.
        #[arg(long, default_value = "/lib/firmware")]
        firmware_dir: String,
        /// Captured IP discovery metadata required by Van Gogh.
        #[arg(long)]
        discovery: Option<PathBuf>,
    },
}

fn main() -> Result<()> {
    #[cfg(target_os="dross")]
    {
        libc::link();
        println!("gpud-native: source {}",option_env!("DROSS_BUILD_SHA").unwrap_or("unrecorded"));
        gpud_platform::dross::install_bootstrap(dross_host::take_bootstrap().expect("native driver bootstrap"));
    }
    let cli = Cli::parse();
    match cli.command {
        #[cfg(target_os="dross")]
        Command::RuntimeCheck => {
            unsafe extern "C"{fn dross_gpud_memory_check(argc:i32,argv:*mut *mut std::ffi::c_char)->i32;}
            let code=unsafe{dross_gpud_memory_check(0,std::ptr::null_mut())};
            anyhow::ensure!(code==0,"native C driver check failed: {code}");
            hw::delegated_firmware_check()?;
            println!("gpud-native: imported GMC address and C runtime checks passed");
            Ok(())
        }
        Command::DeckSdmaTest { address, discovery, firmware_dir, graphics } => {
            #[cfg(any(target_os = "linux", target_os = "dross"))]
            {
                anyhow::ensure!(gpud_platform::on_dross(), "SDMA acceptance requires dross");
                let bytes = std::fs::read(discovery)?;
                let (dma, dev) = gpud_platform::open(address.parse()?, 1 << 20..1 << 40)?;
                hw::vangogh_memory_test(std::sync::Arc::from(dev), std::sync::Arc::from(dma), &bytes, Some(&firmware_dir), graphics)
            }
            #[cfg(not(any(target_os = "linux", target_os = "dross")))]
            { let _ = (address, discovery, firmware_dir, graphics); anyhow::bail!("SDMA acceptance requires dross"); }
        }
        Command::DeckMemoryTest { address, discovery } => {
            #[cfg(any(target_os = "linux", target_os = "dross"))]
            {
                anyhow::ensure!(gpud_platform::on_dross(), "GMC acceptance requires dross");
                let bytes = std::fs::read(discovery)?;
                let (dma, dev) = gpud_platform::open(address.parse()?, 1 << 20..1 << 40)?;
                hw::vangogh_memory_test(std::sync::Arc::from(dev), std::sync::Arc::from(dma), &bytes, None, false)
            }
            #[cfg(not(any(target_os = "linux", target_os = "dross")))]
            { let _ = (address, discovery); anyhow::bail!("GMC acceptance requires dross"); }
        }
        Command::DeckDisplayTest { address, discovery } => {
            #[cfg(any(target_os = "linux", target_os = "dross"))]
            {
                anyhow::ensure!(gpud_platform::on_dross(), "display acceptance requires dross");
                let bytes = std::fs::read(discovery)?;
                let (_dma, dev) = gpud_platform::open(address.parse()?, 1 << 20..1 << 40)?;
                vangogh::display_test(&*dev, &bytes)
            }
            #[cfg(not(any(target_os = "linux", target_os = "dross")))]
            { let _ = (address, discovery); anyhow::bail!("display acceptance requires dross"); }
        }
        Command::Discovery { path } => {
            let d = gpud_platform::discovery::Discovery::parse(&std::fs::read(path)?)?;
            println!("binary {}.{}, IP table v{}, {} bytes", d.binary_version[0],
                d.binary_version[1], d.table_version, d.binary_size);
            for ip in d.ips {
                println!("die {} HWID {} instance {} v{}.{}.{} flags {:#04x} bases {:x?}",
                    ip.die, ip.hw_id, ip.instance, ip.version[0], ip.version[1], ip.version[2],
                    ip.flags, ip.bases);
            }
            Ok(())
        }
        Command::Probe { address, vfct, dump_vbios, read_only, discovery } => {
            let failed = run_probe(&address, &vfct, dump_vbios, read_only, discovery)?;
            if failed > 0 {
                eprintln!("{failed} checks failed");
                std::process::exit(1);
            }
            Ok(())
        }
        Command::Init { address, firmware_dir, discovery } => run_init(&address, &firmware_dir, discovery.as_deref()),
        #[cfg(any(target_os = "linux", target_os = "dross"))]
        Command::Cedar => cedar::run(),
        #[cfg(not(any(target_os = "linux", target_os = "dross")))]
        Command::Cedar => anyhow::bail!("needs dross"),
        Command::Serve { address, firmware_dir, socket, discovery, display_core } => {
            let socket = socket.unwrap_or_else(|| format!("/run/gpud/{address}.sock"));
            #[cfg(any(target_os = "linux", target_os = "dross"))]
            hw::set_display_core(display_core);
            #[cfg(not(any(target_os = "linux", target_os = "dross")))]
            let _ = display_core;
            run_serve(&address, &firmware_dir, &socket, discovery.as_deref())
        }
        Command::DmaSmoke { address } => {
            let failed = run_dma_smoke(&address)?;
            if failed > 0 {
                eprintln!("{failed} checks failed");
                std::process::exit(1);
            }
            Ok(())
        }
    }
}

#[cfg(any(target_os = "linux", target_os = "dross"))]
/// Native Deck discovery is an exact read-only Memory grant, not a Unix path.
fn read_discovery(path: Option<&Path>) -> Result<Option<Vec<u8>>> {
    #[cfg(target_os = "dross")]
    {
        let Some(path) = path else { return Ok(None) };
        anyhow::ensure!(path == Path::new("/discovery.bin"), "unsupported native discovery name");
        let memory = gpud_platform::dross::bootstrap_handle("discovery").ok_or_else(|| anyhow::anyhow!("missing discovery Memory"))?;
        let size = gpud_platform::dross::bootstrap_value_u64("discovery-size").ok_or_else(|| anyhow::anyhow!("missing exact discovery length"))?;
        anyhow::ensure!((1..=16 * 1024 * 1024).contains(&size) && size <= dross_rt::sys::mem_size(memory).map_err(|e| anyhow::anyhow!("discovery Memory: {e:?}"))?, "invalid discovery Memory size");
        let mapped = (size + 4095) & !4095;
        let at = dross_rt::sys::vm_map(memory, 0, mapped, 0, dross_abi::vm::READ).map_err(|e| anyhow::anyhow!("map discovery: {e:?}"))?;
        let bytes = unsafe { std::slice::from_raw_parts(at as *const u8, size as usize) }.to_vec();
        dross_rt::sys::vm_unmap(at, mapped).map_err(|e| anyhow::anyhow!("unmap discovery: {e:?}"))?;
        Ok(Some(bytes))
    }
    #[cfg(not(target_os = "dross"))]
    { Ok(path.map(std::fs::read).transpose()?) }
}

#[cfg(any(target_os = "linux", target_os = "dross"))]
fn run_init(address: &str, firmware_dir: &str, discovery: Option<&Path>) -> Result<()> {
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    let (dma, dev) = gpud_platform::open(address.parse()?, 1 << 20..1 << 40)?;
    hw::log("debug", "opened");
    let discovery = read_discovery(discovery)?;
    let device = hw::Device::create(Arc::from(dev), Arc::from(dma), firmware_dir, discovery.as_deref())?;
    hw::log("debug", "created");
    let t0 = Instant::now();
    device.init()?;
    println!("init: {:.0} ms", t0.elapsed().as_secs_f64() * 1000.0);
    let failed = device.ib_tests(Duration::from_secs(1));
    for r in device.rings() {
        println!("ring {:<12} {}", r.name, if r.ready { "ready" } else { "not ready" });
    }
    std::thread::sleep(Duration::from_millis(100));
    println!("interrupts: {}", device.interrupts.load(std::sync::atomic::Ordering::Relaxed));
    drop(device);
    hw::log("debug", "closed");
    if failed > 0 {
        anyhow::bail!("{failed} IB tests failed");
    }
    Ok(())
}

#[cfg(any(target_os = "linux", target_os = "dross"))]
fn run_serve(address: &str, firmware_dir: &str, socket: &str, discovery: Option<&Path>) -> Result<()> {
    use std::sync::Arc;

    let (dma, dev) = gpud_platform::open(address.parse()?, 1 << 20..1 << 40)?;
    let discovery = read_discovery(discovery)?;
    serve::run(Arc::from(dev), Arc::from(dma), firmware_dir, socket, discovery.as_deref())
}

#[cfg(not(any(target_os = "linux", target_os = "dross")))]
fn run_serve(_: &str, _: &str, _: &str, _: Option<&Path>) -> Result<()> {
    anyhow::bail!("gpud serve needs Linux (VFIO)")
}

#[cfg(not(any(target_os = "linux", target_os = "dross")))]
fn run_init(_: &str, _: &str, _: Option<&Path>) -> Result<()> {
    anyhow::bail!("gpud init needs Linux (VFIO)")
}

#[cfg(any(target_os = "linux", target_os = "dross"))]
fn run_dma_smoke(address: &str) -> Result<u32> {
    let (dma, dev) = gpud_platform::open(address.parse()?, 1 << 20..1 << 40)?;
    dma_smoke::run(&mut std::io::stdout().lock(), &*dev, &*dma)
}

#[cfg(not(any(target_os = "linux", target_os = "dross")))]
fn run_dma_smoke(_: &str) -> Result<u32> {
    anyhow::bail!("gpud dma-smoke needs Linux (VFIO)")
}

#[cfg(any(target_os = "linux", target_os = "dross"))]
fn run_probe(address: &str, vfct: &PathBuf, dump_vbios: Option<PathBuf>, read_only: bool, discovery: Option<PathBuf>) -> Result<u32> {
    use gpud_platform::{PciAddress, PciDevice};
    #[cfg(target_os="linux")] use gpud_platform::vfio;
    use std::io::Write;

    let addr: PciAddress = address.parse()?;
    let discovery = read_discovery(discovery.as_deref())?;
    let mut out = std::io::stdout().lock();
    if gpud_platform::on_dross() {
        let (dma, dev) = gpud_platform::open(addr, 1 << 20..1 << 40)?;
        writeln!(out, "dross      reset {:?}", dev.reset_capability())?;
        let opts = probe::Options { vfct: std::fs::read(vfct).ok(), dump_vbios, read_only, discovery };
        return probe::probe(&mut out, &*dev, &*dma, &opts);
    }
    #[cfg(target_os="linux")]
    {
    let group = vfio::iommu_group(addr)?;
    writeln!(out, "driver     {}", vfio::driver(addr).as_deref().unwrap_or("none"))?;
    for (a, d) in vfio::group_devices(group)? {
        writeln!(out, "group {group:<4} {a} {}", d.as_deref().unwrap_or("(no driver)"))?;
    }
    // SI's GART and page tables hold 40-bit addresses; IOVA 0 up to 1 MiB stays unmapped to catch stray zeros.
    let (container, dev) = vfio::open(addr, 1 << 20..1 << 40)?;
    let iommu = container.iommu_info().unwrap_or_default();
    writeln!(
        out,
        "vfio       {} regions, {} irq indices, MSI vectors {}, INTx {}, reset {:?}, DMA mappings available {}",
        dev.num_regions(),
        dev.num_irqs(),
        dev.irq_count(1)?,
        dev.irq_count(0)?,
        dev.reset_capability(),
        iommu.dma_mappings_available.map_or("?".into(), |n| n.to_string())
    )?;
    match dev.hot_reset_dependents() {
        Ok(deps) => {
            for (g, a) in deps {
                writeln!(out, "bus reset  would also reset {a} (group {g})")?;
            }
        }
        Err(e) => writeln!(out, "bus reset  unavailable ({e})")?,
    }
    let opts = probe::Options { vfct: std::fs::read(vfct).ok(), dump_vbios, read_only, discovery };
    probe::probe(&mut out, &dev, &container, &opts)
    }
    #[cfg(not(target_os="linux"))]
    anyhow::bail!("native gpud requires delegated PCI access")
}

#[cfg(not(any(target_os = "linux", target_os = "dross")))]
fn run_probe(_: &str, _: &PathBuf, _: Option<PathBuf>, _: bool, _: Option<PathBuf>) -> Result<u32> {
    anyhow::bail!("gpud probe needs Linux (VFIO)")
}
