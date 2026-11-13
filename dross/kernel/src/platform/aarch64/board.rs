//! What the device tree says about this machine, read once at boot before anything can be allocated.
use bootinfo::{Framebuffer, PixelFormat, direct_map::Range};
use fdt::{Fdt, node::FdtNode};

const MAX_RAM: usize = 32;
const MAX_HOLES: usize = 64;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Uart {
    None,
    Pl011(u64),
    Geni(u64),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Psci {
    None,
    Hvc,
    Smc,
}

pub struct Board {
    ram: [Range; MAX_RAM],
    ram_count: usize,
    holes: [Range; MAX_HOLES],
    hole_count: usize,
    pub uart: Uart,
    pub psci: Psci,
    /// Under QEMU a power-off ends the run. Elsewhere it leaves a dark phone nobody can tell from a dead one.
    pub can_power_off: bool,
    pub framebuffer: Option<Framebuffer>,
    spin_tables: [(u64, u64); crate::cpu::MAX_CPUS],
    spin_count: usize,
}

fn enabled(node: &FdtNode<'_, '_>) -> bool {
    node.property("status").and_then(|p| p.as_str()).is_none_or(|s| s == "okay" || s == "ok")
}

fn compatible(node: &FdtNode<'_, '_>, name: &str) -> bool {
    node.compatible().is_some_and(|c| c.all().any(|s| s == name))
}

/// The tree's console: `stdout-path` names a node or an alias, and may carry options after a colon.
pub fn console<'b, 'a>(fdt: &'b Fdt<'a>) -> Option<FdtNode<'b, 'a>> {
    let named = fdt
        .find_node("/chosen")
        .and_then(|chosen| chosen.property("stdout-path"))
        .and_then(|p| p.as_str())
        .and_then(|path| {
            let path = path.split(':').next()?;
            if path.starts_with('/') {
                fdt.find_node(path)
            } else {
                fdt.find_node(fdt.find_node("/aliases")?.property(path)?.as_str()?)
            }
        });
    named.or_else(|| fdt.find_compatible(&["arm,pl011"])).filter(enabled)
}

impl Board {
    pub fn read(fdt: &Fdt<'_>, limit: u64) -> Board {
        let mut ram = [(0, 0); MAX_RAM];
        let mut ram_count = 0;
        for node in super::memory::ram_nodes(fdt) {
            for region in node.reg().into_iter().flatten() {
                let start = region.starting_address as u64;
                let end = start.saturating_add(region.size.unwrap_or(0) as u64);
                if start < end && end <= limit && ram_count < MAX_RAM {
                    ram[ram_count] = (start, end);
                    ram_count += 1;
                }
            }
        }
        ram[..ram_count].sort_unstable();
        let mut holes = [(0, 0); MAX_HOLES];
        let mut hole_count = 0;
        if let Some(reserved) = fdt.find_node("/reserved-memory") {
            for node in reserved.children().filter(|n| n.property("no-map").is_some()) {
                for region in node.reg().into_iter().flatten() {
                    // Dropping one would map firmware's memory, so this one is fatal.
                    assert!(hole_count < MAX_HOLES, "too many no-map regions");
                    let start = region.starting_address as u64;
                    holes[hole_count] = (start, start.saturating_add(region.size.unwrap_or(0) as u64));
                    hole_count += 1;
                }
            }
        }
        // A GENI port's clock may be off, when a read of it can hang the bus, so only a kernel asked to use it touches it.
        let bootargs = fdt.find_node("/chosen").and_then(|c| c.property("bootargs")).and_then(|p| p.as_str());
        let asked = bootargs.is_some_and(|args| args.split(' ').any(|arg| arg.starts_with("console=ttyMSM0")));
        let uart = console(fdt).map_or(Uart::None, |node| {
            let base = node.reg().and_then(|mut r| r.next()).map(|r| r.starting_address as u64);
            match base {
                Some(base) if compatible(&node, "arm,pl011") => Uart::Pl011(base),
                Some(base) if compatible(&node, "qcom,geni-debug-uart") && asked => Uart::Geni(base),
                _ => Uart::None,
            }
        });
        let psci = match fdt
            .find_compatible(&["arm,psci-1.0", "arm,psci-0.2", "arm,psci"])
            .and_then(|n| n.property("method"))
            .and_then(|p| p.as_str())
        {
            Some("smc") => Psci::Smc,
            Some("hvc") => Psci::Hvc,
            _ => Psci::None,
        };
        let can_power_off = compatible(&fdt.find_node("/").expect("root node"), "linux,dummy-virt");
        let mut spin_tables = [(0, 0); crate::cpu::MAX_CPUS];
        let mut spin_count = 0;
        if let Some(cpus) = fdt.find_node("/cpus") {
            for cpu in cpus.children().filter(enabled) {
                if cpu.property("enable-method").and_then(|p| p.as_str()) != Some("spin-table") { continue; }
                let Some(release) = cpu.property("cpu-release-addr").and_then(|p| p.as_usize()).map(|v| v as u64) else { continue; };
                // m1n1 leaves the boot CPU's unused release slot zero.
                if release == 0 { continue; }
                let reg = cpu.property("reg").and_then(|p| p.as_usize()).expect("spin-table CPU identity") as u64;
                let reserved = fdt.memory_reservations().any(|r| {
                    release >= r.address() as u64 && release.checked_add(8).is_some_and(|end| end <= (r.address() as u64).saturating_add(r.size() as u64))
                });
                let mapped = ram[..ram_count].iter().any(|&(start, end)| release >= start && release + 8 <= end)
                    && !holes[..hole_count].iter().any(|&(start, end)| release < end && release + 8 > start);
                assert!(release % 8 == 0 && reserved && mapped, "spin-table release slot must be reserved mapped RAM");
                if spin_count < spin_tables.len() {
                    spin_tables[spin_count] = (reg, release);
                    spin_count += 1;
                }
            }
        }
        Board { ram, ram_count, holes, hole_count, uart, psci, can_power_off, framebuffer: framebuffer(fdt), spin_tables, spin_count }
    }
    /// Exclude boot-owned Normal-NC frames before constructing the WB direct map.
    pub fn exclude_normal_map(&mut self, start: u64, end: u64) {
        assert!(start < end && self.hole_count < self.holes.len());
        self.holes[self.hole_count] = (start,end);
        self.hole_count += 1;
    }
    pub fn ram(&self) -> &[Range] {
        &self.ram[..self.ram_count]
    }
    pub fn holes(&self) -> &[Range] {
        &self.holes[..self.hole_count]
    }
    pub fn spin_table(&self, cpu: u64) -> Option<u64> {
        self.spin_tables[..self.spin_count].iter().find(|&&(reg, _)| reg == cpu).map(|&(_, release)| release)
    }
}

/// A linear framebuffer left running by firmware. Its stride here is in bytes, and the kernel's in pixels of four bytes.
pub(super) fn framebuffer(fdt: &Fdt<'_>) -> Option<Framebuffer> {
    let node = fdt.find_compatible(&["simple-framebuffer"]).filter(enabled)?;
    // The phone's tree names a reserved region instead of giving a reg.
    let region = node.reg().and_then(|mut regions| regions.next()).or_else(|| {
        let phandle = node.property("memory-region")?.as_usize()?;
        fdt.find_phandle(phandle as u32)?.reg()?.next()
    })?;
    let number = |name: &str| node.property(name)?.as_usize().map(|value| value as u32);
    let format = match node.property("format")?.as_str()? {
        "a8r8g8b8" | "x8r8g8b8" => PixelFormat::Bgr,
        "a8b8g8r8" | "x8b8g8r8" => PixelFormat::Rgb,
        "x2r10g10b10" => PixelFormat::Bgr10,
        _ => return None,
    };
    let (width, height, stride) = (number("width")?, number("height")?, number("stride")?);
    // That region can be larger than the frame, and what's past the frame isn't ours to map.
    let size = (stride as u64) * (height as u64);
    if stride % 4 != 0 || stride / 4 < width || size > region.size? as u64 {
        return None;
    }
    Some(Framebuffer { base: region.starting_address as u64, size, width, height, stride: stride / 4, format })
}
