//! Bounded xHCI DMA/MSI acceptance without device enumeration. The controller
//! reads one command and writes a completion through coherent physical RAM.
use super::*;
use dross_rt::Error;

struct Buffer {
    memory: Handle,
    ptr: u64,
    physical: u64,
}
impl Buffer {
    fn new(resource: Handle) -> Result<Self, Error> {
        let (memory, physical) = sys::dma_buffer_create(resource, 4096)?;
        match sys::vm_map(memory, 0, 4096, 0, vm::READ | vm::WRITE) {
            Ok(ptr) => Ok(Self {
                memory,
                physical,
                ptr,
            }),
            Err(e) => {
                let _ = sys::dma_buffer_reclaim(resource, memory);
                let _ = sys::close(memory);
                Err(e)
            }
        }
    }
    fn read(&self, offset: u32) -> u32 {
        assert!(offset % 4 == 0 && offset < 4096);
        unsafe { ((self.ptr + offset as u64) as *const u32).read_volatile() }
    }
    fn write(&self, offset: u32, value: u32) {
        assert!(offset % 4 == 0 && offset < 4096);
        unsafe {
            ((self.ptr + offset as u64) as *mut u32).write_volatile(value);
        }
    }
    fn address(&self, offset: u32, value: u64) {
        self.write(offset, value as u32);
        self.write(offset + 4, (value >> 32) as u32);
    }
}
impl Drop for Buffer {
    fn drop(&mut self) {
        let _ = sys::vm_unmap(self.ptr, 4096);
        let _ = sys::close(self.memory);
        // The kernel pin survives this drop. Reclamation is explicit after halt.
    }
}
fn write64(m: &Mapping, offset: u32, value: u64) {
    m.write(offset, value as u32);
    m.write(offset + 4, (value >> 32) as u32);
}
fn wait(ms: u64, mut ready: impl FnMut() -> bool) -> bool {
    let end = sys::after_ms(ms);
    loop {
        if ready() {
            return true;
        }
        if sys::clock() >= end {
            return false;
        }
        sys::yield_now();
    }
}
pub(super) fn test(boot: &Bootstrap) {
    let dma = boot
        .handle("resource/dma-physical")
        .expect("explicit coherent physical DMA capability");
    let (dbi_phys, dbi_len) = pair(boot, "dbi");
    let (config_phys, config_len) = pair(boot, "config");
    let dbi = Mapping::new(
        boot.handle("resource/dbi").unwrap(),
        dbi_phys,
        dbi_len,
        true,
    );
    let config = Mapping::new(
        boot.handle("resource/config").unwrap(),
        config_phys,
        config_len,
        true,
    );
    let mut host = unsafe { Host::claim(dbi.base, config.base, config_phys) }.unwrap();
    let mut usb = None;
    let mut bridges = Vec::new();
    let mut buses = [false; 256];
    buses[0] = true;
    for bus in 0..256u16 {
        if !buses[bus as usize] {
            continue;
        }
        for device in 0..32u16 {
            for function in 0..8u16 {
                let bdf = bus << 8 | device << 3 | function;
                let id = host.read32(bdf, 0).unwrap();
                if id & 0xffff == 0xffff {
                    if function == 0 {
                        break;
                    } else {
                        continue;
                    }
                }
                let class = host.read32(bdf, 8).unwrap() >> 8;
                if class >> 8 == 0x0604 {
                    let route = host.read32(bdf, 0x18).unwrap();
                    let secondary = (route >> 8 & 255) as usize;
                    let subordinate = (route >> 16 & 255) as usize;
                    if secondary > bus as usize && secondary <= subordinate {
                        buses[secondary] = true;
                        bridges.push((bdf, secondary, subordinate));
                    }
                }
                if id == 0x11421b21 && class == 0x0c0330 {
                    usb = Some(bdf);
                }
                if function == 0 && host.read32(bdf, 12).unwrap() & (0x80 << 16) == 0 {
                    break;
                }
            }
        }
    }
    let bdf = usb.expect("ASMedia xHCI function");
    let bus = bar_address(&mut host, bdf, 0);
    let (cpu, resource) = (0..boot.value_u64("windows").unwrap())
        .find_map(|i| {
            let key = format!("window/{i}");
            let (cpu, len) = pair(boot, &key);
            let pci = boot.value_u64(&format!("bus-window/{i}")).unwrap();
            designware::translate(pci, cpu, len, bus, 65536)
                .map(|at| (at, boot.handle(&format!("resource/{key}")).unwrap()))
        })
        .expect("xHCI BAR in delegated window");
    let m = Mapping::new(resource, cpu, 65536, true);
    let op = m.read(0) & 255;
    let rt = m.read(0x18) & !31;
    let db = m.read(0x14) & !3;
    let slots = m.read(4) & 255;
    let ports = m.read(4) >> 24;
    assert!(
        (0x20..=0x100).contains(&op)
            && op % 4 == 0
            && op + 0x400 + ports * 16 <= 65536
            && rt + 0x40 <= 65536
            && db + 4 <= 65536
    );
    assert!(m.read(0x10) & 1 != 0 && slots > 0, "64-bit xHCI DMA");
    let original = host.read32(bdf, 4).unwrap() as u16;
    host.write16(bdf, 4, (original | 2 | 0x400) & !4).unwrap(); // MMIO, no MSI, DMA stopped
    assert_eq!(m.read(op + 4) & 1, 1, "firmware xHCI must be halted");
    let mut buffers = Vec::new();
    let mut bridge_commands = Vec::new();
    let mut binding = None;
    let mut msi_cap = None;
    let saved_msi = [
        dbi.read(0x820),
        dbi.read(0x824),
        dbi.read(0x828),
        dbi.read(0x82c),
    ];
    let result = (|| -> Result<(u64, u64, u32), &'static str> {
        if !wait(1000, || m.read(op + 4) & (1 << 11) == 0) {
            return Err("controller not ready");
        }
        m.write(op, 2);
        if !wait(10000, || {
            m.read(op) & 2 == 0 && m.read(op + 4) & (1 << 11) == 0
        }) {
            return Err("controller reset timeout");
        }
        if m.read(op + 8) & 1 == 0 {
            return Err("4 KiB controller pages unsupported");
        }
        let scratch = ((m.read(8) >> 21 & 31) << 5) | (m.read(8) >> 27);
        if scratch > 32 {
            return Err("scratchpad count exceeds acceptance bound");
        }
        for _ in 0..4 {
            buffers.push(Buffer::new(dma).map_err(|_| "ring DMA allocation")?);
        }
        // Command, event, event-segment table, device-context base array.
        if scratch > 0 {
            buffers.push(Buffer::new(dma).map_err(|_| "scratchpad array")?);
            buffers[3].address(0, buffers[4].physical);
            for i in 0..scratch {
                buffers.push(Buffer::new(dma).map_err(|_| "scratchpad page")?);
                buffers[4].address(i * 8, buffers.last().unwrap().physical);
            }
        }
        let command = buffers[0].physical;
        let event = buffers[1].physical;
        buffers[0].address(255 * 16, command);
        buffers[0].write(255 * 16 + 12, (6 << 10) | 3);
        buffers[2].address(0, event);
        buffers[2].write(8, 256);
        dross_rt::io::dma_release();
        m.write(op + 0x38, 1);
        write64(&m, op + 0x30, buffers[3].physical);
        write64(&m, op + 0x18, command | 1);
        let ir = rt + 0x20;
        let notification = sys::notify_create().map_err(|_| "IRQ notification")?;
        let source = boot.value_u64("pcie-msi").ok_or("MSI root source")? as u32;
        let authority = boot
            .handle("resource/pcie-msi")
            .ok_or("MSI root authority")?;
        let irq =
            sys::irq_bind(authority, source, notification, 1, 0).map_err(|_| "MSI IRQ binding")?;
        binding = Some((irq, notification));
        let mut cap = host.read32(bdf, 0x34).unwrap() & 0xfc;
        for _ in 0..48 {
            if cap < 0x40 {
                break;
            }
            let header = host.read32(bdf, cap as u16).unwrap();
            if header & 255 == 5 {
                let control = (header >> 16) as u16;
                if control & 1 != 0 {
                    return Err("firmware MSI already active");
                }
                msi_cap = Some((cap as u16, control));
                break;
            }
            cap = header >> 8 & 0xfc;
        }
        let (cap, control) = msi_cap.ok_or("MSI capability")?;
        buffers.push(Buffer::new(dma).map_err(|_| "MSI target")?);
        let target = buffers.last().unwrap().physical;
        dbi.write(0x828, 0);
        dbi.write(0x82c, u32::MAX);
        dbi.write(0x830, 1);
        dbi.write(0x820, target as u32);
        dbi.write(0x824, (target >> 32) as u32);
        host.write32(bdf, cap + 4, target as u32)
            .map_err(|_| "MSI address")?;
        let data = if control & 0x80 != 0 {
            host.write32(bdf, cap + 8, (target >> 32) as u32)
                .map_err(|_| "MSI high address")?;
            cap + 12
        } else {
            cap + 8
        };
        host.write16(bdf, data, 0).map_err(|_| "MSI data")?;
        host.write16(bdf, cap + 2, (control & !0x70) | 1)
            .map_err(|_| "MSI enable")?;
        dbi.write(0x828, 1);
        dbi.write(0x82c, !1);
        println!("rv-usb: MSI vector 0, target {target:#x}, PLIC source {source}");
        m.write(ir, 3);
        m.write(ir + 8, 1);
        write64(&m, ir + 0x18, event | 8);
        write64(&m, ir + 0x10, buffers[2].physical);
        for &(bridge, secondary, subordinate) in &bridges {
            if secondary <= (bdf >> 8) as usize && (bdf >> 8) as usize <= subordinate {
                let old = host.read32(bridge, 4).map_err(|_| "bridge command")? as u16;
                bridge_commands.push((bridge, old));
                println!("rv-usb: parent {bridge:04x} command {old:#x}");
                host.write16(bridge, 4, old | 6)
                    .map_err(|_| "bridge DMA forwarding")?;
            }
        }
        host.write16(bdf, 4, original | 6 | 0x400)
            .map_err(|_| "enable trusted bus mastering")?;
        m.write(op, 5);
        if !wait(1000, || m.read(op + 4) & 1 == 0) {
            return Err("controller run timeout");
        }
        let mut index = 0u32;
        for command_index in 0..2u32 {
            // A port event may already hold a masked PLIC claim. Preserve its
            // notification until device/root pending state is cleared and ACKed.
            buffers[0].write(command_index * 16 + 12, (23 << 10) | 1);
            dross_rt::io::dma_release();
            m.write(db, 0);
            let end = sys::after_ms(2000);
            loop {
                let control = buffers[1].read(index * 16 + 12);
                if control & 1 != 0 {
                    dross_rt::io::dma_acquire();
                    let pointer = buffers[1].read(index * 16) as u64
                        | ((buffers[1].read(index * 16 + 4) as u64) << 32);
                    let status = buffers[1].read(index * 16 + 8);
                    let kind = (control >> 10) & 63;
                    index += 1;
                    if index >= 256 {
                        return Err("event ring acceptance bound");
                    }
                    write64(&m, ir + 0x18, (event + index as u64 * 16) | 8);
                    if kind == 33 && pointer == command + command_index as u64 * 16 {
                        if status >> 24 != 1 {
                            return Err("No Op command failed");
                        }
                        break;
                    }
                } else {
                    if sys::clock() >= end {
                        return Err("No Op DMA completion timeout");
                    }
                    if m.read(op + 4) & (1 << 2 | 1 << 12) != 0 {
                        return Err("host controller error");
                    }
                    sys::yield_now();
                }
            }
            let bits =
                sys::notify_wait(notification, end).map_err(|_| "PCI MSI notification timeout")?;
            println!(
                "rv-usb: MSI notification {bits:#x}, host pending {:#x}",
                dbi.read(0x830)
            );
            if bits & 1 == 0 || dbi.read(0x830) & 1 == 0 {
                return Err("PCI MSI notification bits");
            }
            // Device deassertion precedes PLIC completion and re-enable. The
            // second command must generate a fresh notification after ACK.
            m.write(op + 4, 8);
            m.write(ir, 3);
            dbi.write(0x830, 1);
            sys::irq_ack(irq).map_err(|_| "MSI IRQ ACK")?;
            println!(
                "rv-usb: command {} DMA completion and MSI ACK PASS",
                command_index + 1
            );
        }
        Ok((command, event, index))
    })();
    println!(
        "rv-usb: pre-stop CMD {:#x} STS {:#x} IMAN {:#x}",
        m.read(op),
        m.read(op + 4),
        m.read(rt + 0x20)
    );
    m.write(op, 0);
    let halted = wait(1000, || m.read(op + 4) & 1 != 0);
    host.write16(bdf, 4, (original | 2 | 0x400) & !4).unwrap();
    let mastering_off = host.read32(bdf, 4).unwrap() & 4 == 0;
    for (bridge, command) in bridge_commands {
        host.write16(bridge, 4, command).unwrap();
    }
    m.write(rt + 0x20, 0);
    dbi.write(0x82c, u32::MAX);
    dbi.write(0x828, 0);
    dbi.write(0x830, 1);
    if let Some((cap, control)) = msi_cap {
        host.write16(bdf, cap + 2, control & !1).unwrap();
    }
    if let Some((irq, notification)) = binding {
        sys::close(irq).unwrap();
        sys::close(notification).unwrap();
    }
    dbi.write(0x820, saved_msi[0]);
    dbi.write(0x824, saved_msi[1]);
    dbi.write(0x828, saved_msi[2]);
    dbi.write(0x82c, saved_msi[3]);
    if halted && mastering_off {
        write64(&m, op + 0x18, 0);
        write64(&m, op + 0x30, 0);
        m.write(rt + 0x28, 0);
        for buffer in &buffers {
            sys::dma_buffer_reclaim(dma, buffer.memory).unwrap();
        }
    } else {
        println!("rv-usb: controller did not quiesce; DMA backing remains pinned");
    }
    println!(
        "rv-usb: xHCI status {:#x}, PCI command {:#x}",
        m.read(op + 4),
        host.read32(bdf, 4).unwrap() & 0xffff
    );
    if let Err(e) = result {
        println!("rv-usb: {e}");
    }
    assert!(halted && mastering_off, "xHCI quiescence");
    let (command, event, events) = result.expect("xHCI coherent DMA acceptance");
    drop(buffers);
    println!("rv-usb: No Op command {command:#x}, completion {event:#x}, {events} events");
    println!("rv-usb: coherent command DMA, completion and quiescent reclamation PASS");
    println!("rv-usb: MSI interrupt delivery, ACK and redelivery PASS");
}
