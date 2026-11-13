// SPDX-License-Identifier: GPL-2.0-only
//! Trusted finite GMU adapter. Every MMIO window is an explicit kernel grant;
//! shared HFI buffers use the kernel's private no-WB-alias Normal-NC allocator.
use adreno630::{
    gmu::{self, Hardware, Mapping, Space},
    hfi, power,
};
use alloc::vec::Vec;
use dross_abi::{dma, io, vm};
use dross_rt::{Handle, bootstrap::Bootstrap, println, sys};
use qcom_platform::adreno::addresses as address;

fn scoped_offset(space: Space, word: u32) -> u32 {
    let space = match space {
        Space::Gmu => address::Space::Gmu,
        Space::Rscc => address::Space::Rscc,
        Space::Pdc => address::Space::Pdc,
        Space::PdcSequence => address::Space::PdcSequence,
    };
    address::user_offset(space, word).expect("scoped GMU register")
}
fn gpu_offset(word: u32) -> u32 {
    address::user_offset(address::Space::Gpu, word).expect("scoped GPU register")
}

struct Window {
    base: u64,
    offset: u32,
    bytes: u32,
    readonly: bool,
}
impl Window {
    fn map(
        b: &Bootstrap,
        name: &str,
        physical: u64,
        offset: u32,
        bytes: u32,
        readonly: bool,
    ) -> Result<Self, gmu::Error> {
        let grant = b.handle(name).ok_or(gmu::Error::Platform)?;
        let memory = sys::mem_physical(grant, physical, bytes as u64).map_err(|e| {
            println!("adreno630: mapping {name} denied {e:?}");
            gmu::Error::Platform
        })?;
        let mapped = sys::vm_map(
            memory,
            0,
            bytes as u64,
            0,
            vm::READ | if readonly { 0 } else { vm::WRITE },
        );
        let _ = sys::close(memory);
        Ok(Self {
            base: mapped.map_err(|_| gmu::Error::Platform)?,
            offset,
            bytes,
            readonly,
        })
    }
    fn map_readonly_memory(b: &Bootstrap, name: &str) -> Result<Self, gmu::Error> {
        Self::map_readonly_extent(b, name, 0, 4096)
    }
    fn map_readonly_extent(
        b: &Bootstrap,
        name: &str,
        offset: u32,
        bytes: u32,
    ) -> Result<Self, gmu::Error> {
        let memory = b.handle(name).ok_or(gmu::Error::Platform)?;
        if sys::mem_size(memory).map_err(|_| gmu::Error::Platform)? != bytes as u64 {
            return Err(gmu::Error::Configuration);
        }
        let base =
            sys::vm_map(memory, 0, bytes as u64, 0, vm::READ).map_err(|_| gmu::Error::Platform)?;
        Ok(Self {
            base,
            offset,
            bytes,
            readonly: true,
        })
    }
    fn at(&self, offset: u32) -> Option<u64> {
        (offset % 4 == 0
            && offset >= self.offset
            && offset
                .checked_add(4)
                .is_some_and(|end| end <= self.offset + self.bytes))
        .then(|| self.base + (offset - self.offset) as u64)
    }
    fn read(&self, offset: u32) -> u32 {
        io::device_fence();
        let p = self.at(offset).expect("scoped MMIO read");
        let v = unsafe { (p as *const u32).read_volatile() };
        io::device_fence();
        v
    }
    fn write(&mut self, offset: u32, value: u32) {
        assert!(!self.readonly, "read-only PLL inventory");
        let p = self.at(offset).expect("scoped MMIO write");
        io::device_fence();
        unsafe { (p as *mut u32).write_volatile(value) };
        io::device_fence();
    }
}
struct Buffer {
    memory: Handle,
    at: u64,
    bytes: u32,
    iova: u64,
}
struct ClientBuffer {
    buffer: Buffer,
    id: u32,
    readonly: bool,
    live: bool,
}
/// CPU alias is kernel-guaranteed Normal-NC/NX; IOVA belongs to GPU stream0.
#[derive(Clone, Copy)]
pub struct ClientBo {
    pub id: u32,
    pub bytes: u64,
    pub cpu: u64,
    pub iova: u64,
}
pub const CLIENT_IOVA_START: u64 = adreno630::client_memory::IOVA_START;
pub const CLIENT_IOVA_BYTES: u64 = adreno630::client_memory::BYTES;
impl Buffer {
    fn allocate(domain: Handle, mapping: Mapping, flags: u64) -> Result<Self, gmu::Error> {
        // The allocation syscall, not a bootstrap flag, guarantees private
        // Normal-NC memory with no cacheable kernel direct-map alias.
        let memory = sys::dma_memory_nc_create(domain, mapping.bytes as u64).map_err(|e| {
            println!("adreno630: NC control allocation failed {e:?}");
            gmu::Error::Platform
        })?;
        let at = sys::vm_map(memory, 0, mapping.bytes as u64, 0, vm::READ | vm::WRITE)
            .map_err(|_| gmu::Error::Platform)?;
        let buffer = Self {
            memory,
            at,
            bytes: mapping.bytes,
            iova: mapping.iova,
        };
        sys::dma_map(domain, memory, 0, mapping.bytes as u64, mapping.iova, flags).map_err(
            |e| {
                println!("adreno630: GMU DMA mapping failed {e:?}");
                gmu::Error::Platform
            },
        )?;
        Ok(buffer)
    }
    fn read(&self, word: usize) -> u32 {
        assert!(word < self.bytes as usize / 4);
        unsafe { ((self.at as *const u32).add(word)).read_volatile() }
    }
    fn write(&mut self, word: usize, value: u32) {
        assert!(word < self.bytes as usize / 4);
        unsafe { ((self.at as *mut u32).add(word)).write_volatile(value) }
    }
}
// Buffers and MMIO mappings deliberately have no reclaiming Drop. The GMU
// owner quarantines them on errors; kernel domain teardown pins backing until reset.
pub struct Native {
    gmu: Window,
    gpu: Window,
    pdc: Window,
    pdc_seq: Window,
    power_authority: Handle,
    lease: Option<Handle>,
    dma_grant: Handle,
    dma_group: u64,
    domain: Option<Handle>,
    buffers: Vec<Buffer>,
    gpu_dma: Option<(Handle, u64)>,
    gpu_domain: Option<Handle>,
    gpu_buffers: Vec<Buffer>,
    client_buffers: Vec<ClientBuffer>,
    next_client_id: u32,
    next_client_iova: u64,
    zap: Option<(Handle, Handle)>,
    completed_boot_polls: [Option<u32>; 4],
    loaded_gmu_version: Option<u32>,
}
impl Native {
    pub fn map(b: &Bootstrap) -> Result<Self, gmu::Error> {
        let dma_grant = b
            .handle("resource/qcom-adreno-gmu-dma")
            .ok_or(gmu::Error::Platform)?;
        let dma_group = b
            .value_u64("qcom-adreno-gmu-dma-group")
            .ok_or(gmu::Error::Platform)?;
        if b.value_u64("qcom-adreno-gmu-dma-granule") != Some(4096) {
            return Err(gmu::Error::Configuration);
        }
        Ok(Self {
            gmu: Window::map(
                b,
                "resource/qcom-adreno-gmu-regs",
                address::GMU_BASE,
                0,
                address::GMU_USER_BYTES as u32,
                false,
            )?,
            gpu: Window::map(
                b,
                "resource/qcom-adreno-gpu-regs",
                address::GPU_BASE,
                0,
                address::GPU_BYTES as u32,
                false,
            )?,
            pdc: Window::map(
                b,
                "resource/qcom-adreno-pdc",
                address::PDC_BASE,
                0,
                address::PDC_BYTES as u32,
                false,
            )?,
            pdc_seq: Window::map(
                b,
                "resource/qcom-adreno-pdc-seq",
                address::PDC_SEQ_BASE,
                0,
                address::PDC_BYTES as u32,
                false,
            )?,
            power_authority: b
                .handle("resource/qcom-gpu-power")
                .ok_or(gmu::Error::Platform)?,
            lease: None,
            dma_grant,
            dma_group,
            domain: None,
            buffers: Vec::new(),
            gpu_dma: None,
            gpu_domain: None,
            gpu_buffers: Vec::new(),
            client_buffers: Vec::new(),
            next_client_id: 1,
            next_client_iova: CLIENT_IOVA_START,
            zap: None,
            completed_boot_polls: [None; 4],
            loaded_gmu_version: None,
        })
    }
    /// Enable a separate finite CP owner. This must run before GMU start;
    /// stream0 context creation occurs while GX is still proven off.
    pub fn enable_cp(&mut self, b: &Bootstrap) -> Result<(), gmu::Error> {
        if self.domain.is_some() || self.gpu_dma.is_some() {
            return Err(gmu::Error::State);
        }
        if b.value_u64("qcom-adreno-gpu-dma-granule") != Some(4096) {
            return Err(gmu::Error::Configuration);
        }
        let grant = b
            .handle("resource/qcom-adreno-gpu-dma")
            .ok_or(gmu::Error::Platform)?;
        let group = b
            .value_u64("qcom-adreno-gpu-dma-group")
            .ok_or(gmu::Error::Platform)?;
        let authority = b
            .handle("resource/qcom-adreno-zap-auth")
            .ok_or(gmu::Error::Platform)?;
        let elf = b.handle("zap").ok_or(gmu::Error::Platform)?;
        self.gpu_dma = Some((grant, group));
        self.zap = Some((authority, elf));
        Ok(())
    }
    pub fn cp_destination(&self) -> Result<adreno630::pm4::Buffer, adreno630::core::Error> {
        let b = self
            .gpu_buffers
            .get(4)
            .ok_or(adreno630::core::Error::MissingGpuDma)?;
        adreno630::pm4::Buffer::new(b.iova, b.bytes as u64).map_err(adreno630::core::Error::Packet)
    }
    /// Called only under the serialized Ready-owner GPU hold. All mappings
    /// remain pinned through reset; retired storage can be reused only after
    /// the caller has observed the preceding real synchronous CP fence.
    pub fn client_allocate(
        &mut self,
        bytes: u64,
        readonly: bool,
    ) -> Result<ClientBo, adreno630::core::Error> {
        use adreno630::core::Error;
        let bytes = bytes.checked_add(4095).ok_or(Error::Configuration)? & !4095;
        let bytes = u32::try_from(bytes).map_err(|_| Error::Configuration)?;
        if bytes == 0 {
            return Err(Error::Configuration);
        }
        let id = self.next_client_id;
        self.next_client_id = id.checked_add(1).ok_or(Error::Configuration)?;
        let index = if let Some(i) = self
            .client_buffers
            .iter()
            .position(|b| !b.live && b.readonly == readonly && b.buffer.bytes >= bytes)
        {
            i
        } else {
            let domain = self.gpu_domain.ok_or(Error::MissingGpuDma)?;
            let (iova, end) = adreno630::client_memory::reserve(self.next_client_iova, u64::from(bytes))
                .ok_or(Error::Configuration)?;
            self.client_buffers
                .try_reserve(1)
                .map_err(|_| Error::Platform)?;
            let buffer = Buffer::allocate(
                domain,
                Mapping { iova, bytes },
                dma::READ | dma::EXECUTE | if readonly { 0 } else { dma::WRITE },
            )
            .map_err(|_| Error::Platform)?;
            self.next_client_iova = end;
            self.client_buffers.push(ClientBuffer {
                buffer,
                id,
                readonly,
                live: false,
            });
            self.client_buffers.len() - 1
        };
        let b = &mut self.client_buffers[index];
        b.live = true;
        b.id = id;
        println!(
            "ADRENO BO id={id} bytes={} NC iova={:x}",
            b.buffer.bytes, b.buffer.iova
        );
        Ok(ClientBo {
            id,
            bytes: u64::from(b.buffer.bytes),
            cpu: b.buffer.at,
            iova: b.buffer.iova,
        })
    }
    pub fn client_source(&self, id: u32) -> Result<adreno630::pm4::Buffer, adreno630::core::Error> {
        let b = self
            .client_buffers
            .iter()
            .find(|b| b.id == id && b.live)
            .ok_or(adreno630::core::Error::Destination)?;
        adreno630::pm4::Buffer::new(b.buffer.iova, u64::from(b.buffer.bytes))
            .map_err(adreno630::core::Error::Packet)
    }
    /// Logical retirement only. No SMMU unmap or physical page release while
    /// GX is live; backing stays in this finite owner's cache until reset.
    pub fn client_retire(&mut self, id: u32) -> Result<(), adreno630::core::Error> {
        let b = self
            .client_buffers
            .iter_mut()
            .find(|b| b.id == id && b.live)
            .ok_or(adreno630::core::Error::Destination)?;
        b.live = false;
        Ok(())
    }
    fn reg_window(&self, space: Space) -> &Window {
        match space {
            Space::Gmu => &self.gmu,
            Space::Rscc => &self.gmu,
            Space::Pdc => &self.pdc,
            Space::PdcSequence => &self.pdc_seq,
        }
    }
    fn reg_window_mut(&mut self, space: Space) -> &mut Window {
        match space {
            Space::Gmu => &mut self.gmu,
            Space::Rscc => &mut self.gmu,
            Space::Pdc => &mut self.pdc,
            Space::PdcSequence => &mut self.pdc_seq,
        }
    }
    fn gmu_oob(&mut self, set: u32, ack: u32) -> Result<(), gmu::Error> {
        self.gmu.write(scoped_offset(Space::Gmu, 0x5194), 1 << set);
        let until = sys::after_ms(10);
        while self.gmu.read(scoped_offset(Space::Gmu, 0x5192)) & (1 << ack) == 0 {
            if sys::clock() >= until {
                return Err(gmu::Error::Timeout(Space::Gmu, 0x5192));
            }
            sys::yield_now();
        }
        self.gmu.write(scoped_offset(Space::Gmu, 0x5191), 1 << ack);
        Ok(())
    }
}
impl hfi::Io for Native {
    fn words(&self) -> usize {
        self.buffers.first().map_or(0, |b| b.bytes as usize / 4)
    }
    fn read(&mut self, word: usize) -> u32 {
        self.buffers[0].read(word)
    }
    fn write(&mut self, word: usize, value: u32) {
        self.buffers[0].write(word, value);
    }
    // HFI producer/consumer fields share cache lines: these are ordering
    // barriers on real NC memory, never cache clean/invalidate on shared WB.
    fn publish(&mut self) {
        io::device_fence();
    }
    fn acquire(&mut self) {
        io::device_fence();
    }
    fn doorbell(&mut self) {
        self.gmu.write(scoped_offset(Space::Gmu, 0x5194), 1);
    }
    fn diagnostics(&mut self, d: &hfi::Diagnostics, error: Option<hfi::Error>) {
        // Only copies retained by normal poll/queue reads; no MMIO here.
        if error.is_some() {
            let p = self.completed_boot_polls;
            println!("GMU image DTCM version={:x?}", self.loaded_gmu_version);
            println!("GMU completed FW_INIT={:x?} BOOT_OOB={:x?}", p[0], p[1]);
            println!("GMU completed SPTPRAC={:x?} HFI_CTRL={:x?}", p[2], p[3]);
        }
        println!(
            "HFI opcode={} seq={} sent={:08x} result={error:?}",
            d.opcode,
            d.sent >> 20,
            d.sent
        );
        println!(
            "HFI cmd observed={:?} published={:?}",
            d.command_indices, d.published_command_write
        );
        println!(
            "HFI rsp observed={:?} elapsed_ns={} stale={}",
            d.response_indices, d.elapsed_ns, d.stale_replies
        );
        println!(
            "HFI reply declared={} observed={} first4={:x?}",
            d.reply_words, d.reply_observed, d.reply
        );
    }
    fn now_ns(&mut self) -> u64 {
        sys::clock()
    }
    fn pause(&mut self) {
        sys::yield_now();
    }
}
impl Hardware for Native {
    fn power_on(&mut self, gmu_hz: u64, hub_hz: u64, _: u64) -> Result<(), gmu::Error> {
        if (gmu_hz, hub_hz) != (200_000_000, 150_000_000) {
            return Err(gmu::Error::Configuration);
        }
        // The fixed kernel profile owns the sole RSC/ledger and acknowledges
        // this process-bound lease after all voltage/clock transitions succeed.
        // No writable shared GCC/RSC/GPUCC mapping exists in this process.
        if self.lease.is_some() {
            return Err(gmu::Error::State);
        }
        // A session starts several power owners at once (console, touch, keys, Bluetooth, modem): another holder's
        // turn (Busy, ShouldWait) is waited out for up to 3 s, as dwc3d, qcom-touchd and btd do.
        let give_up = sys::after_ms(3000);
        let lease = loop {
            match sys::platform_power_acquire(self.power_authority) {
                Err(dross_abi::Error::Busy | dross_abi::Error::ShouldWait) if sys::clock() < give_up => sys::yield_now(),
                result => break result,
            }
        }
        .map_err(|e| {
            println!("adreno630: fixed GPU power lease refused {e:?}");
            gmu::Error::Platform
        })?;
        self.lease = Some(lease);
        println!("adreno630: kernel GPU power lease acknowledged; clocks held");
        Ok(())
    }
    fn dma_ready(&mut self, hfi: Mapping, debug: Mapping, log: Mapping) -> Result<(), gmu::Error> {
        if self.lease.is_none() {
            return Err(gmu::Error::State);
        }
        // Kernel independently checks real power/reset state and refuses
        // firmware SMR/ASID ownership. No bootstrap "powered" boolean is used.
        let domain = Handle(
            sys::raw(
                dross_abi::sys::DMA_DOMAIN_CREATE,
                [self.dma_grant.0 as u64, self.dma_group, 0, 0, 0, 0],
            )
            .map_err(|e| {
                println!("adreno630: scoped GMU domain refused {e:?}");
                gmu::Error::Platform
            })? as u32,
        );
        self.domain = Some(domain);
        self.buffers
            .try_reserve(4)
            .map_err(|_| gmu::Error::Platform)?;
        for mapping in [
            hfi,
            debug,
            log,
            Mapping {
                iova: 0x60000000,
                bytes: 4096,
            },
        ] {
            self.buffers
                .push(Buffer::allocate(domain, mapping, dma::READ | dma::WRITE)?);
        }
        if let Some((grant, group)) = self.gpu_dma {
            let domain = Handle(
                sys::raw(
                    dross_abi::sys::DMA_DOMAIN_CREATE,
                    [grant.0 as u64, group, 0, 0, 0, 0],
                )
                .map_err(|e| {
                    println!("adreno630: scoped GPU domain refused {e:?}");
                    gmu::Error::Platform
                })? as u32,
            );
            self.gpu_domain = Some(domain);
            self.gpu_buffers
                .try_reserve(5)
                .map_err(|_| gmu::Error::Platform)?;
            // Separate domain, disjoint allocations: ring/privileged shadow,
            // fence, SQE code and the sole public finite-test destination.
            for mapping in [
                Mapping {
                    iova: 0x1000000,
                    bytes: 32768,
                },
                Mapping {
                    iova: 0x1010000,
                    bytes: 4096,
                },
                Mapping {
                    iova: 0x1020000,
                    bytes: 4096,
                },
                Mapping {
                    iova: 0x1030000,
                    bytes: 40960,
                },
                Mapping {
                    iova: 0x1040000,
                    bytes: 4096,
                },
            ] {
                let index = self.gpu_buffers.len();
                let flags = match index {
                    0 => dma::READ | dma::EXECUTE,
                    1 => dma::READ | dma::WRITE | dma::PRIVILEGED,
                    3 => dma::READ | dma::EXECUTE,
                    _ => dma::READ | dma::WRITE,
                };
                self.gpu_buffers
                    .push(Buffer::allocate(domain, mapping, flags)?);
            }
            println!("adreno630: separate GPU stream0 mapped before GMU firmware starts");
        }
        println!("adreno630: GMU scoped DMA mapped; HFI/debug/log/dummy use private NC RAM");
        Ok(())
    }
    fn reg_read(&mut self, space: Space, word: u32) -> u32 {
        assert!(self.lease.is_some(), "acknowledged kernel GPU power lease");
        let value = self.reg_window(space).read(scoped_offset(space, word));
        if space == Space::Gmu && word == 0x2bf8 {
            self.loaded_gmu_version = Some(value);
        }
        value
    }
    fn reg_write(&mut self, space: Space, word: u32, value: u32) {
        assert!(self.lease.is_some(), "acknowledged kernel GPU power lease");
        self.reg_window_mut(space)
            .write(scoped_offset(space, word), value);
    }
    fn observe_poll(&mut self, space: Space, reg: u32, value: u32, complete: bool) {
        if !complete {
            println!("GMU poll failed {space:?}+{reg:x}={value:08x}");
            return;
        }
        if space == Space::Gmu {
            let slot = match reg {
                0x501c => Some(0),
                0x5192 => Some(1),
                0x50d0 => Some(2),
                0x5180 => Some(3),
                _ => None,
            };
            if let Some(slot) = slot {
                if self.completed_boot_polls[slot].is_none() {
                    self.completed_boot_polls[slot] = Some(value);
                }
            }
        }
    }
    fn device_barrier(&mut self) {
        io::device_fence();
    }
    fn delay_us(&mut self, us: u32) {
        let until = sys::clock().saturating_add(us as u64 * 1000);
        while sys::clock() < until {
            core::hint::spin_loop();
        }
    }
    fn gpu_quiescent(&mut self) -> Result<(), gmu::Error> {
        if self.gmu.read(scoped_offset(Space::Gmu, 0x50d0)) & 0xc0 == 0xc0 {
            return Ok(());
        }
        self.gmu_oob(16, 24)?;
        let quiet = self.gpu.read(gpu_offset(0x210)) & !1 == 0
            && self.gpu.read(gpu_offset(0x806)) == self.gpu.read(gpu_offset(0x807));
        if !quiet {
            return Err(gmu::Error::Platform);
        }
        self.gmu.write(scoped_offset(Space::Gmu, 0x5194), 1 << 24);
        Ok(())
    }
    fn ensure_gx_retention(&mut self) -> Result<(), gmu::Error> {
        let lease = self.lease.ok_or(gmu::Error::State)?;
        sys::gpu_gx_control(lease).map_err(|e| {
            println!("adreno630: GX retention refused {e:?}");
            gmu::Error::Platform
        })
    }
    fn power_off(&mut self) -> Result<(), gmu::Error> {
        // Source owner already proved GPU idle, GMU slumber/RSC sleep and
        // CM3 reset. Keep shared CX/MX/XO/BCM votes and clocks until system
        // reset, so existing firmware display clients cannot be undervolted.
        if self.gmu.read(address::CM3_SYSRESET_OFFSET) & 1 == 0 {
            return Err(gmu::Error::Platform);
        }
        Ok(())
    }
}

/// Independent read-only gate: no command-DB power plan or DMA grant is
/// needed to inventory the actual clock configuration before policy admission.
pub struct PowerInventory {
    gcc: [Window; 4],
    gpucc: Window,
}
impl PowerInventory {
    pub fn map(b: &Bootstrap) -> Result<Self, gmu::Error> {
        Ok(Self {
            gcc: [
                Window::map_readonly_memory(b, "hardware/qcom-gcc-pll0")?,
                Window::map_readonly_extent(b, "hardware/qcom-gcc-44000", 0x44000, 4096)?,
                Window::map_readonly_extent(b, "hardware/qcom-gcc-52000", 0x52000, 4096)?,
                Window::map_readonly_extent(b, "hardware/qcom-gcc-71000", 0x71000, 4096)?,
            ],
            gpucc: Window::map_readonly_extent(b, "hardware/qcom-gpucc", 0, 0x9000)?,
        })
    }
    fn gcc(&self, offset: u32) -> u32 {
        self.gcc
            .iter()
            .find(|w| w.at(offset).is_some())
            .expect("fixed inventory register")
            .read(offset)
    }
    pub fn inventory(&self, b: &Bootstrap) -> Result<(), gmu::Error> {
        for offset in [0, 4, 0xc, 0x38, 0x52000, 0x52004, 0x44038, 0x71004, 0x7100c] {
            println!("ADRENO GCC {offset:05x}={:08x}", self.gcc(offset));
        }
        println!(
            "ADRENO GPLL0even={:?}",
            power::gpll0_even_rate(self.gcc(0), self.gcc(4), self.gcc(0x38), self.gcc(0xc))
        );
        // GPUCC is reached through CFG_AHB; its driver probes registers before
        // CX and bulk clocks. MEMNOC is enabled only after CX/GMU/CXO/AXI.
        if self.gcc(0x71004) & 0x80000001 != 1 {
            println!("ADRENO GPUCC/CM3 inventory skipped: GCC access clocks not qualified");
            println!("ADRENO read-only GCC inventory complete; no votes, DMA or firmware boot");
            return Ok(());
        }
        for offset in [0x106c, 0x1540, 0x1098, 0x109c, 0x1120, 0x1124] {
            println!("ADRENO GPUCC {offset:04x}={:08x}", self.gpucc.read(offset));
        }

        if [0x44038, 0x7100c]
            .iter()
            .all(|&o| self.gcc(o) & 0x80000001 == 1)
            && self.gpucc.read(0x1540) & (1 << 31) != 0
            && [0x1098, 0x109c]
                .iter()
                .all(|&o| self.gpucc.read(o) & 0x80000001 == 1)
        {
            let reset = Window::map(
                b,
                "resource/qcom-adreno-gmu-regs",
                address::CM3_SYSRESET & !4095,
                address::CM3_SYSRESET_OFFSET & !4095,
                4096,
                true,
            )?;
            println!(
                "ADRENO qualified CM3_RESET={:08x}",
                reset.read(address::CM3_SYSRESET_OFFSET)
            );
        } else {
            println!("ADRENO CM3 inventory skipped: power/clocks not qualified");
        }
        println!("ADRENO read-only power inventory complete; no votes, DMA or firmware boot");
        Ok(())
    }
}

impl adreno630::core::Io for Native {
    fn gpu_layout(&self) -> Option<adreno630::core::Layout> {
        use adreno630::core::{Layout, Region};
        if self.gpu_buffers.len() != 5 {
            return None;
        }
        let region = |n: usize| Region {
            iova: self.gpu_buffers[n].iova,
            bytes: self.gpu_buffers[n].bytes,
        };
        Some(Layout {
            ring: region(0),
            shadow: region(1),
            fence: region(2),
            sqe: region(3),
        })
    }
    fn gpu_read(&mut self, word: u32) -> u32 {
        self.gpu
            .read(address::user_offset(address::Space::Gpu, word).expect("scoped GPU register"))
    }
    fn gpu_write(&mut self, word: u32, value: u32) {
        self.gpu.write(
            address::user_offset(address::Space::Gpu, word).expect("scoped GPU register"),
            value,
        );
    }
    fn upload_sqe(&mut self, code: &[u8]) -> Result<(), adreno630::core::Error> {
        let b = self
            .gpu_buffers
            .get_mut(3)
            .ok_or(adreno630::core::Error::MissingGpuDma)?;
        if code.len() > b.bytes as usize || code.len() % 4 != 0 {
            return Err(adreno630::core::Error::Configuration);
        }
        for (word, chunk) in code.chunks_exact(4).enumerate() {
            b.write(word, u32::from_le_bytes(chunk.try_into().unwrap()));
        }
        io::device_fence();
        Ok(())
    }
    fn ring_write(&mut self, word: usize, value: u32) {
        self.gpu_buffers[0].write(word, value);
    }
    fn ring_publish(&mut self) {
        io::device_fence();
    }
    fn writable_destination(&self, dst: adreno630::pm4::Buffer) -> bool {
        self.gpu_buffers
            .get(4)
            .is_some_and(|b| dst.extent() == (b.iova, b.bytes as u64))
    }
    fn executable_source(&self, src: adreno630::pm4::Buffer) -> bool {
        self.client_buffers
            .iter()
            .any(|b| b.live && src.extent() == (b.buffer.iova, u64::from(b.buffer.bytes)))
    }
    fn fence_read(&mut self) -> u32 {
        io::device_fence();
        let v = self.gpu_buffers[2].read(0);
        io::device_fence();
        v
    }
    fn destination_read(
        &mut self,
        dst: adreno630::pm4::Buffer,
        word: usize,
    ) -> Result<u32, adreno630::core::Error> {
        if !<Self as adreno630::core::Io>::writable_destination(self, dst)
            || word >= self.gpu_buffers[4].bytes as usize / 4
        {
            return Err(adreno630::core::Error::Destination);
        }
        io::device_fence();
        let v = self.gpu_buffers[4].read(word);
        io::device_fence();
        Ok(v)
    }
    fn authenticate_zap(&mut self) -> Result<(), adreno630::core::Error> {
        let (authority, elf) = self.zap.ok_or(adreno630::core::Error::Platform)?;
        // Fixed ABI118: kernel validates immutable OEM image, owns physical
        // staging and private metadata, enforces PAS13 and qualified watchdog.
        sys::authenticate_zap(authority, elf).map_err(|e| {
            println!("adreno630: signed ZAP auth refused {e:?}");
            adreno630::core::Error::Platform
        })
    }
}
