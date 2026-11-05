// SPDX-License-Identifier: BSD-3-Clause
// Copyright(c) 2026 Tom Fairfield
#![no_std]
#![no_main]
extern crate alloc;
use deck_wifi::{
    Io, coex, credentials, efuse,
    firmware::{self, DownloadIo, Firmware},
    h2c, identify, power, radio, rfk, rsn, rx, station, tx, txpower,
};
use dross_rt::{
    Handle,
    bootstrap::Bootstrap,
    pci::{DmaBuffer, DmaSpace, Mmio, Pci},
    println, sys,
};
dross_rt::main!(main);
#[path = "native/connection.rs"]
mod connection;
#[path = "native/network.rs"]
mod network;
#[path = "native/transport.rs"]
mod transport;
#[path = "native/retained.rs"]
mod retained;
struct FirmwareDma {
    _space: DmaSpace,
    ring: DmaBuffer,
    packet: DmaBuffer,
}
struct Commands {
    ring: DmaBuffer,
    packet: DmaBuffer,
    next: u16,
}
struct Receive {
    ring: DmaBuffer,
    buffers: alloc::vec::Vec<DmaBuffer>,
    next: u16,
    tag: u16,
}
struct Transmit {
    ring: DmaBuffer,
    buffers: alloc::vec::Vec<DmaBuffer>,
    next: u16,
}
struct Native {
    bar: Mmio,
    timer: Handle,
    dma: Option<FirmwareDma>,
    receive: Option<Receive>,
    commands: Option<Commands>,
    transmit: Option<Transmit>,
    transmit_enabled: bool,
    mailbox: u8,
    command_sequence: u16,
}
impl Io for Native {
    fn read8(&self, r: u16) -> u8 {
        self.bar.read8(r as usize)
    }
    fn read16(&self, r: u16) -> u16 {
        assert!((r as usize) + 2 <= self.bar.len());
        unsafe { self.bar.as_ptr().add(r as usize).cast::<u16>().read_volatile() }
    }
    fn read32(&self, r: u16) -> u32 {
        self.bar.read32(r as usize)
    }
    fn write8(&mut self, r: u16, v: u8) {
        assert!((r as usize) < self.bar.len());
        unsafe { self.bar.as_ptr().add(r as usize).write_volatile(v) }
    }
    fn write16(&mut self, r: u16, v: u16) {
        assert!((r as usize) + 2 <= self.bar.len());
        unsafe { self.bar.as_ptr().add(r as usize).cast::<u16>().write_volatile(v) }
    }
    fn write32(&mut self, r: u16, v: u32) {
        self.bar.write32(r as usize, v);
    }
    fn now_us(&self) -> u64 {
        sys::clock() / 1000
    }
    fn delay_us(&mut self, us: u32) {
        let end = sys::clock().saturating_add(us as u64 * 1000);
        if us >= 1000 {
            let _ = sys::notify_wait(self.timer, end);
        } else {
            while sys::clock() < end {
                core::hint::spin_loop();
            }
        }
    }
    fn stage(&mut self, stage: u32) {
        let name = match stage {
            1 => "MAC FIFO",
            2 => "chip MAC",
            3 => "BB",
            4 => "AGC",
            5 => "RFK table",
            6 => "RF A",
            7 => "RF B",
            8 => "DACK and efuse trims",
            9 => "channel",
            101 => "pre-TX GAPK/IQK/DPK",
            102 => "pre-TX calibration verified",
            _ => "unknown",
        };
        println!("deck-wifi: radio {name}");
    }
}
impl DownloadIo for Native {
    fn reserved_page(&mut self, bytes: &[u8], deadline: u64) -> deck_wifi::Result<()> {
        let buffers = self.dma.as_ref().ok_or(deck_wifi::Error::InvalidFirmware)?;
        let (buffer, packet) = firmware::beacon_descriptors(bytes, buffers.packet.iova)?;
        buffers.packet.slice()[..48].copy_from_slice(&packet);
        buffers.packet.slice()[48..48 + bytes.len()].copy_from_slice(bytes);
        buffers.ring.slice()[..16].copy_from_slice(&buffer);
        core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
        let control = self.read8(0x0101);
        let beacon = self.read8(0x0550);
        let queue = self.read8(0x0422);
        // BCN_VALID is W1C. It is set by hardware after fetching the reserved
        // page into TX packet RAM; no frame reaches RF (BB/RF remain reset).
        self.write16(0x0204, 0x8000);
        self.write8(0x0101, control | 1);
        self.write8(0x0550, (beacon & !8) | 0x10);
        self.write8(0x0422, queue & !0x40);
        self.update8(0x0383, 0x10, 0x10);
        let end = self.now_us().saturating_add(10_000).min(deadline);
        let result = loop {
            let value = self.read16(0x0204);
            if value & 0x8000 != 0 {
                break Ok(());
            }
            if self.now_us() >= end {
                break Err(deck_wifi::Error::Timeout {
                    register: 0x0204,
                    mask: 0x8000,
                    expected: 0x8000,
                    actual: value as u32,
                });
            }
            self.delay_us(10);
        };
        // No reserved area has been allocated for normal operation yet.
        self.write16(0x0204, 0x8000);
        self.write8(0x0550, beacon);
        self.write8(0x0422, queue);
        self.write8(0x0101, control);
        result
    }
}
fn setup_download(io: &mut Native, device: &dross_rt::pci::Device) -> core::result::Result<(), alloc::string::String> {
    let mut space = device.dma_space().map_err(|e| alloc::format!("DMA domain: {e:?}"))?;
    let ring = space.alloc(4096).map_err(|e| alloc::format!("beacon DMA ring: {e:?}"))?;
    let packet = space.alloc(8192).map_err(|e| alloc::format!("firmware DMA packet: {e:?}"))?;
    if ring.iova + ring.len as u64 > 1 << 32 || packet.iova + packet.len as u64 > 1 << 32 {
        return Err(alloc::format!("firmware DMA must fit 32 bits"));
    }
    println!("deck-wifi: beacon ring IOVA {:#x}, firmware packet IOVA {:#x}", ring.iova, packet.iova);
    io.dma = Some(FirmwareDma { _space: space, ring, packet });
    reset_download(io);
    Ok(())
}
fn reset_download(io: &mut Native) {
    let ring = io.dma.as_ref().unwrap().ring.iova as u32;
    io.dma.as_ref().unwrap().ring.slice().fill(0);
    core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
    // Match rtw_pci_setup on each MAC/firmware cycle, reusing the same mapped
    // backing rather than mapping duplicate IOVAs in the existing domain.
    io.write32(0x00b0, 0);
    io.write32(0x00b8, 0);
    io.write32(0x10b8, 0);
    io.update8(0x0303, 0xf7, 0xf7);
    io.write32(0x0308, ring);
    io.write32(0x039c, u32::MAX);
    io.update32(0x0300, (1 << 20) | (1 << 15), (1 << 20) | (1 << 15));
}
fn diagnostics(io: &Native, phase: &str) {
    const REGISTERS: &[u16] = &[
        0x0000, 0x001c, 0x0064, 0x0070, 0x0074, 0x0080, 0x00b4, 0x00bc, 0x00ec, 0x0100, 0x011c, 0x0210, 0x0284, 0x0288,
        0x0300, 0x0308, 0x0338, 0x0380, 0x03b4, 0x03fc, 0x0550, 0x0608, 0x06a0, 0x06a4, 0x1010, 0x1080, 0x10d0, 0x10d4,
        0x10f8, 0x10fc, 0x1c3c, 0x1d30, 0x1d70, 0x2c04, 0x2c08, 0x2c0c, 0x2c10, 0x2c14, 0x3c00, 0x3c04, 0x3c60, 0x4c00,
        0x4c04, 0x4c60,
    ];
    for chunk in REGISTERS.chunks(4) {
        let mut row = alloc::string::String::new();
        use core::fmt::Write;
        for &register in chunk {
            let _ = write!(row, " {register:04x}={:08x}", io.read32(register));
        }
        println!("deck-wifi: diag {phase}{row}");
    }
    if let Some(receive) = io.receive.as_ref() {
        println!(
            "deck-wifi: diag {phase} RX descriptors {:08x?}",
            (0..8).map(|i| receive.ring.read32(i * 4)).collect::<alloc::vec::Vec<_>>()
        );
        println!(
            "deck-wifi: diag {phase} RX buffer0 {:08x?}",
            (0..8).map(|i| receive.buffers[0].read32(i * 4)).collect::<alloc::vec::Vec<_>>()
        );
    }
}
const RX_COUNT: usize = 64;
const RX_BUFFER_SIZE: usize = 11478;
fn setup_receive(io: &mut Native) -> core::result::Result<(), alloc::string::String> {
    if io.receive.is_some() {return reset_receive(io);}
    let space = &mut io.dma.as_mut().ok_or_else(|| alloc::format!("missing DMA domain"))?._space;
    let ring = space.alloc(4096).map_err(|e| alloc::format!("RX descriptor ring: {e:?}"))?;
    let mut buffers = alloc::vec::Vec::new();
    for index in 0..RX_COUNT {
        let buffer = space.alloc(12288).map_err(|e| alloc::format!("RX buffer {index}: {e:?}"))?;
        let address = u32::try_from(buffer.iova).map_err(|_| alloc::format!("RX IOVA exceeds 32 bits"))?;
        let desc = &mut ring.slice()[index * 8..index * 8 + 8];
        desc[..2].copy_from_slice(&(RX_BUFFER_SIZE as u16).to_le_bytes());
        desc[4..8].copy_from_slice(&address.to_le_bytes());
        buffers.push(buffer);
    }
    let command_ring = space.alloc(4096).map_err(|e| alloc::format!("H2C descriptor ring: {e:?}"))?;
    let command_packet = space.alloc(4096).map_err(|e| alloc::format!("H2C packet: {e:?}"))?;
    io.receive = Some(Receive { ring, buffers, next: 0, tag: 0 });
    io.commands = Some(Commands { ring: command_ring, packet: command_packet, next: 0 });
    reset_receive(io)
}
/// MAC/firmware reinitialization owns this reset. All prior DMA was stopped
/// before suspend; no new mappings or backing are allocated on resume.
fn reset_receive(io:&mut Native)->core::result::Result<(),alloc::string::String> {
    let receive=io.receive.as_mut().ok_or_else(||alloc::format!("missing retained RX ring"))?;
    receive.ring.slice().fill(0);receive.next=0;receive.tag=0;
    for (index,buffer) in receive.buffers.iter().enumerate() {
        let descriptor=&mut receive.ring.slice()[index*8..index*8+8];
        descriptor[..2].copy_from_slice(&(RX_BUFFER_SIZE as u16).to_le_bytes());
        descriptor[4..8].copy_from_slice(&(buffer.iova as u32).to_le_bytes());
    }
    let receive_address=u32::try_from(receive.ring.iova).map_err(|_|alloc::format!("retained RX IOVA exceeds32 bits"))?;
    let commands=io.commands.as_mut().ok_or_else(||alloc::format!("missing retained H2C ring"))?;
    commands.ring.slice().fill(0);commands.packet.slice().fill(0);commands.next=0;
    let command_address=u32::try_from(commands.ring.iova).map_err(|_|alloc::format!("retained H2C IOVA exceeds32 bits"))?;
    io.mailbox=0;io.command_sequence=0;
    // Every TX queue gets a valid empty descriptor ring even though no TX
    // queue is submitted. BCN retains its own transport ring.
    let empty = io.dma.as_ref().unwrap().ring.iova as u32;
    io.dma.as_ref().unwrap().ring.slice().fill(0);
    for (address, count) in
        [(0x0310, 0x0380), (0x0330, 0x038a), (0x0328, 0x0388), (0x0320, 0x0386), (0x0318, 0x0384), (0x0340, 0x038c)]
    {
        io.write32(address, empty);
        io.write16(count, 4);
    }
    io.write32(0x1320, command_address);
    io.write16(0x1328, h2c::QUEUE_COUNT);
    io.write32(0x0338, receive_address);
    io.write16(0x0382, RX_COUNT as u16);
    core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
    io.write32(0x039c, u32::MAX);
    io.update32(0x1330, (1 << 16) | (1 << 8), (1 << 16) | (1 << 8));
    io.update32(0x0300, (1 << 20) | (1 << 15), (1 << 20) | (1 << 15));
    println!("deck-wifi: RX ring IOVA {receive_address:#x}, {} retained buffers of {} bytes", RX_COUNT, RX_BUFFER_SIZE);
    Ok(())
}
fn send_command(
    io: &mut Native,
    packet: &[u8; h2c::PACKET_SIZE],
    deadline: u64,
) -> core::result::Result<(), alloc::string::String> {
    let mut packet = *packet;
    packet[6..8].copy_from_slice(&io.command_sequence.to_le_bytes());
    let commands = io.commands.as_mut().ok_or_else(|| alloc::format!("missing H2C transport"))?;
    let (buffer, descriptor) =
        h2c::descriptors(commands.packet.iova).map_err(|e| alloc::format!("H2C descriptors: {e:?}"))?;
    commands.packet.slice()[..h2c::DESCRIPTOR_SIZE].copy_from_slice(&descriptor);
    commands.packet.slice()[h2c::DESCRIPTOR_SIZE..h2c::DESCRIPTOR_SIZE + h2c::PACKET_SIZE].copy_from_slice(&packet);
    let offset = commands.next as usize * 16;
    commands.ring.slice()[offset..offset + 16].copy_from_slice(&buffer);
    commands.next = (commands.next + 1) % h2c::QUEUE_COUNT;
    let next = commands.next;
    core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
    io.write16(0x132c, next);
    h2c::wait_consumed(io, next, deadline).map_err(|e| alloc::format!("H2C queue completion: {e:?}"))?;
    io.command_sequence = io.command_sequence.wrapping_add(1);
    println!(
        "deck-wifi: H2C {:04x} consumed, queue {:#x}",
        u16::from_le_bytes([packet[2], packet[3]]),
        io.read32(0x132c)
    );
    Ok(())
}
fn receive_beacons(io: &mut Native, deadline: u64) -> core::result::Result<u32, alloc::string::String> {
    let (mut packets, mut beacons, mut bad, mut c2h) = (0, 0, 0, 0);
    while io.now_us() < deadline {
        let Some(packet) = io.receive_packet()? else {
            io.delay_us(1000);
            continue;
        };
        match packet {
            Ok(packet) if packet.firmware => {
                c2h += 1;
                if c2h <= 4 {
                    println!("deck-wifi: RX firmware event {:02x?}", &packet.bytes[..packet.bytes.len().min(32)]);
                }
            }
            Ok(packet) => {
                packets += 1;
                match rx::beacon(&packet.bytes) {
                    Ok(Some(beacon)) => {
                        beacons += 1;
                        if beacons <= 24 {
                            println!(
                                "deck-wifi: beacon {:02x?} channel {:?}, signal {:?} dBm, rate {}, interval {}, SSID {:?}",
                                beacon.bssid,
                                beacon.channel.or(packet.channel),
                                packet.signal,
                                packet.rate,
                                beacon.interval,
                                core::str::from_utf8(beacon.ssid)
                            );
                        }
                    }
                    Ok(None) => {}
                    Err(_) => bad += 1,
                }
            }
            Err(_) => bad += 1,
        }
    }
    println!("deck-wifi: passive RX {packets} packets, {beacons} beacons, {c2h} firmware events, {bad} rejected");
    Ok(beacons)
}

fn dump(name: &str, bytes: &[u8]) {
    for (i, line) in bytes.chunks(32).enumerate() {
        let mut hex = alloc::string::String::new();
        use core::fmt::Write;
        for b in line {
            let _ = write!(hex, "{b:02x}");
        }
        println!("deck-wifi: {name} {:03x} {hex}", i * 32);
    }
}
fn run(b: &Bootstrap) -> core::result::Result<(), alloc::string::String> {
    let mode = b.value("wifi-mode").unwrap_or("probe");
    if b.handle("power").is_some() && (mode!="station" || b.handle("ethernet").is_none()) {
        return Err(alloc::format!("private Wi-Fi power requires persistent station/OETH"));
    }
    if mode == "rsn-check" {
        rsn::self_check().map_err(|e| alloc::format!("native RSN platform check: {e:?}"))?;
        println!("deck-wifi: native RSN entropy/allocator/timer/PBKDF2/M1-M2 check passed; controlled port closed");
        return Ok(());
    }
    if !matches!(mode, "probe" | "efuse" | "firmware" | "beacons" | "commands" | "txpower" | "rfk" | "station") {
        return Err(alloc::format!("unsupported wifi-mode {mode}"));
    }
    if matches!(mode, "txpower" | "rfk" | "station") && b.value("wifi-country") != Some("US") {
        return Err(alloc::format!("TX power readback requires explicit wifi-country=US"));
    }
    let mut private = if mode == "station" { Some(connection::credentials(b)?) } else { None };
    if private
        .as_ref()
        .is_some_and(|credentials| b.value_u64("wifi-channel").unwrap_or(48) != credentials.channel as u64)
    {
        return Err(alloc::format!("Wi-Fi channel does not match private configuration"));
    }
    let firmware = if let Some(fw) = b.handle("file/rtw8822c_fw.bin").or_else(|| b.handle("firmware")) {
        let size = sys::mem_size(fw).map_err(|e| alloc::format!("firmware size: {e:?}"))?;
        if size > 1 << 20 {
            return Err(alloc::format!("firmware too large: {size}"));
        }
        let address =
            sys::vm_map(fw, 0, size, 0, dross_abi::vm::READ).map_err(|e| alloc::format!("firmware map: {e:?}"))?;
        let bytes = unsafe { core::slice::from_raw_parts(address as *const u8, size as usize) };
        let fw = if let Some(exact_size) = b.value_u64("wifi-firmware-size") {
            let exact = bytes
                .get(..usize::try_from(exact_size).map_err(|_| alloc::format!("firmware size overflow"))?)
                .ok_or_else(|| alloc::format!("firmware size exceeds memory object"))?;
            Firmware::parse(exact)
        } else {
            Firmware::parse_padded(bytes)
        }
        .map_err(|e| alloc::format!("firmware parse: {e:?}"))?;
        println!(
            "deck-wifi: firmware signature {:#06x}, {}.{}.{}, h2c {}, features {:#x}, {} chunks",
            fw.signature,
            fw.version,
            fw.subversion,
            fw.subindex,
            fw.h2c_version,
            fw.features,
            fw.chunks()
        );
        for s in fw.segments.iter().flatten() {
            println!("deck-wifi: firmware {:?} at {:#x}, {} bytes", s.memory, s.address, s.bytes.len());
        }
        Some(fw)
    } else {
        None
    };
    if matches!(mode, "firmware" | "beacons" | "commands" | "txpower" | "rfk" | "station") && firmware.is_none() {
        return Err(alloc::format!("missing file/rtw8822c_fw.bin"));
    }
    let pci = Pci::with_timeout(b.handle("pci").ok_or_else(|| alloc::format!("missing pci handle"))?, 2000);
    let bdf = pci.find(0x10ec, 0xc822, 0).map_err(|e| alloc::format!("find 10ec:c822: {e:?}"))?;
    let device = pci.open(bdf).map_err(|e| alloc::format!("open {bdf:04x}: {e:?}"))?;
    println!(
        "deck-wifi: RTL8822CE {:02x}:{:02x}.{} class {:06x}",
        bdf >> 8,
        (bdf >> 3) & 31,
        bdf & 7,
        device.info.class
    );
    let command = device.config_read(4, 2).map_err(|e| alloc::format!("PCI command: {e:?}"))?;
    let pm = (|| {
        let mut cap = (device.config_read(0x34, 1).ok()? as u16) & !3;
        for _ in 0..48 {
            if cap < 0x40 {
                break;
            }
            let hdr = device.config_read(cap, 2).ok()?;
            if hdr & 255 == 1 {
                return device.config_read(cap + 4, 2).ok();
            }
            cap = ((hdr >> 8) as u16) & !3;
        }
        None
    })();
    println!("deck-wifi: PCI command {command:#06x}, PMCSR {pm:?}");
    if pm.is_some_and(|v| v & 3 != 0) {
        return Err(alloc::format!("device is not in D0"));
    }
    // Probe needs only memory decoding. Efuse always blocks stale DMA before
    // changing MAC clocks, and restores the caller's command after shutdown.
    let next_command = if mode == "probe" { command | 2 } else { (command | 2) & !4 };
    device.config_write(4, 2, next_command).map_err(|e| alloc::format!("memory decoding: {e:?}"))?;
    let result = (|| {
        let bar_index = device
            .info
            .bars
            .iter()
            .position(|bar| bar.size >= 0x1800 && bar.flags & 1 == 0)
            .ok_or_else(|| alloc::format!("no RTL8822CE memory BAR"))?;
        let bar = device.map_bar(bar_index).map_err(|e| alloc::format!("BAR{bar_index}: {e:?}"))?;
        let timer = sys::notify_create().map_err(|e| alloc::format!("timer: {e:?}"))?;
        let mut io = Native {
            bar,
            timer,
            dma: None,
            receive: None,
            commands: None,
            transmit: None,
            transmit_enabled: false,
            mailbox: 0,
            command_sequence: 0,
        };
        let id = identify(&io).map_err(|e| alloc::format!("identify: {e:?}"))?;
        println!("deck-wifi: BAR{bar_index} {:#x} bytes, identity {id:?}", io.bar.len());
        if mode == "probe" {
            return Ok(());
        }
        let deadline = io.now_us() + 8_000_000;
        let result = (|| {
            println!("deck-wifi: MAC power on (RF held in reset)");
            power::on(&mut io, deadline).map_err(|e| alloc::format!("power on: {e:?}"))?;
            if matches!(mode, "firmware" | "beacons" | "commands" | "txpower" | "rfk" | "station") {
                setup_download(&mut io, &device)?;
                device
                    .config_write(4, 2, next_command | 4)
                    .map_err(|e| alloc::format!("enable firmware DMA: {e:?}"))?;
                // The firmware reports immutable hardware capabilities through
                // C2HEVT while the physical efuse remains readable directly.
                io.write8(0x01a0, 0xfd);
                println!("deck-wifi: 3081 firmware upload");
                firmware::download(&mut io, firmware.as_ref().unwrap(), deadline)
                    .map_err(|e| alloc::format!("firmware download: {e:?}"))?;
                println!("deck-wifi: 3081 firmware ready {:#06x}, C2HEVT {:#x}", io.read16(0x80), io.read8(0x1a0));
            }
            println!("deck-wifi: physical efuse read");
            let mut physical = [0; efuse::PHYSICAL_SIZE];
            efuse::read_physical(&mut io, &mut physical, deadline).map_err(|e| alloc::format!("efuse read: {e:?}"))?;
            dump("physical", &physical);
            let mut logical = [0; efuse::LOGICAL_SIZE];
            efuse::decode(&physical, &mut logical).map_err(|e| alloc::format!("efuse decode: {e:?}"))?;
            dump("logical", &logical);
            let calibration =
                efuse::Calibration::parse(&logical).map_err(|e| alloc::format!("efuse calibration: {e:?}"))?;
            println!("deck-wifi: calibration {calibration:?}");
            if mode == "station" {
                if let Some(channel) = b.handle("ethernet") {
                    network::announce(&mut io, channel, calibration.mac)?;
                }
            }
            if matches!(mode, "beacons" | "commands" | "txpower" | "rfk" | "station") {
                let mut paths = if id.sys_cfg & (1 << 27) != 0 { 2 } else { 1 };
                if io.read8(0x01a0) == 0x19 {
                    let mut report = [0; 13];
                    for (index, byte) in report.iter_mut().enumerate() {
                        *byte = io.read8(0x01a2 + index as u16);
                    }
                    let capabilities = firmware::HardwareCapabilities::parse(&report)
                        .map_err(|e| alloc::format!("hardware feature report: {e:?}"))?;
                    println!("deck-wifi: hardware capabilities {capabilities:?}, raw {report:02x?}");
                    if capabilities.antennas == 1 {
                        paths = 1;
                    }
                    io.write8(0x01a0, 0);
                }
                // Linux uses a diagnostic firmware boot only for efuse/caps,
                // then power-cycles and boots normal firmware for radio service.
                io.write8(0x0100, 0);
                device.config_write(4, 2, next_command).map_err(|e| alloc::format!("stop feature DMA: {e:?}"))?;
                let restart_deadline = io.now_us() + 8_000_000;
                power::off(&mut io, restart_deadline).map_err(|e| alloc::format!("feature MAC power off: {e:?}"))?;
                // rtw_pci_phy_cfg's required RFE5 analogue supply selection.
                io.update32(0x1010, 3 << 28, 1 << 28);
                power::on(&mut io, restart_deadline).map_err(|e| alloc::format!("normal MAC power on: {e:?}"))?;
                reset_download(&mut io);
                device
                    .config_write(4, 2, next_command | 4)
                    .map_err(|e| alloc::format!("normal firmware DMA: {e:?}"))?;
                io.write8(0x01a0, 0);
                println!("deck-wifi: normal 3081 firmware upload");
                firmware::download(&mut io, firmware.as_ref().unwrap(), restart_deadline)
                    .map_err(|e| alloc::format!("normal firmware download: {e:?}"))?;
                println!("deck-wifi: normal firmware ready {:#06x}, C2HEVT {:#x}", io.read16(0x80), io.read8(0x1a0));
                let channel = b.value_u64("wifi-channel").unwrap_or(48);
                let channel = u8::try_from(channel).map_err(|_| alloc::format!("invalid Wi-Fi channel"))?;
                setup_receive(&mut io)?;
                println!("deck-wifi: passive receiver initialization, channel {channel} / 20 MHz");
                let radio_deadline = io.now_us() + 15_000_000;
                let warnings = radio::initialize(
                    &mut io,
                    &physical,
                    radio::Config {
                        cut: id.cut,
                        rfe: calibration.rfe_option,
                        crystal: calibration.crystal,
                        paths,
                        channel,
                    },
                    radio_deadline,
                )
                .map_err(|e| alloc::format!("radio initialization: {e:?}"))?;
                println!(
                    "deck-wifi: passive radio ready, upstream calibration diagnostics {warnings}, CR {:#x}, RCR {:#x}, RX index {:#x}",
                    io.read8(0x100),
                    io.read32(0x608),
                    io.read32(0x3b4)
                );
                if matches!(mode, "commands" | "txpower" | "rfk" | "station") {
                    let command_deadline = io.now_us() + 100_000;
                    send_command(&mut io, &h2c::general_info(0), command_deadline)?;
                    let packet = h2c::phydm_info(1, calibration.rfe_option, id.cut, paths)
                        .map_err(|e| alloc::format!("PHYDM command: {e:?}"))?;
                    send_command(&mut io, &packet, command_deadline)?;
                }
                let power_plan = if matches!(mode, "txpower" | "rfk" | "station") {
                    let plan = txpower::calculate(
                        &logical,
                        txpower::Config { country: *b"US", rfe: calibration.rfe_option, paths, channel, bandwidth: 0 },
                    )
                    .map_err(|e| alloc::format!("TX power plan: {e:?}"))?;
                    println!(
                        "deck-wifi: RFE5 US TX gain plan,6Mbps {:?}/{:?},54Mbps {:?}/{:?}",
                        plan.applied_index(0, 4),
                        plan.applied_index(1, 4),
                        plan.applied_index(0, 11),
                        plan.applied_index(1, 11)
                    );
                    let apply_deadline = io.now_us() + 100_000;
                    txpower::apply(&mut io, &plan, apply_deadline)
                        .map_err(|e| alloc::format!("TX power readback: {e:?}"))?;
                    println!(
                        "deck-wifi: {} TX gain writes read back; all RF transmit queues remain paused",
                        plan.writes().len()
                    );
                    Some(plan)
                } else {
                    None
                };
                let grant_deadline = io.now_us() + 100_000;
                let mut grant = Some(coex::receive_path(&mut io, channel, grant_deadline)
                    .map_err(|e| alloc::format!("passive antenna grants: {e:?}"))?);
                println!("deck-wifi: passive antenna grants configured, saved {grant:?}");
                diagnostics(&io, "before");
                let reception = (|| {
                    let selected = if let Some(credentials) = private.as_ref() {
                        let deadline = io.now_us() + 2_000_000;
                        Some(connection::select(&mut io, credentials, deadline)?)
                    } else {
                        None
                    };
                    if matches!(mode, "rfk" | "station") {
                        let deadline = io.now_us() + 20_000_000;
                        println!("deck-wifi: pre-TX calibration begins; all RF queues paused");
                        let calibration = rfk::calibrate(
                            &mut io,
                            &logical,
                            rfk::Config { cut: id.cut, rfe: calibration.rfe_option, paths, channel },
                            deadline,
                        );
                        io.pause_transmit();
                        let diagnostics =
                            calibration.map_err(|failure| alloc::format!("pre-TX RF calibration: {failure:?}"))?;
                        println!("deck-wifi: pre-TX calibration {diagnostics:?}");
                        let deadline = io.now_us() + 100_000;
                        txpower::apply(&mut io, power_plan.as_ref().unwrap(), deadline)
                            .map_err(|e| alloc::format!("post-calibration TX power readback: {e:?}"))?;
                        println!("deck-wifi: post-calibration TX gain verified; all RF queues paused");
                    }
                    if let Some(candidate) = selected {
                        println!("deck-wifi: compatible AP selected, signal {} dBm", candidate.signal);
                        let mut connection = connection::Connection::associate(
                            &mut io,
                            calibration.mac,
                            &candidate,
                            private.as_ref().unwrap(),
                        )?;
                        if b.handle("power").is_none(){drop(private.take());}
                        let deadline = io.now_us() + 10_000_000;
                        connection.handshake(&mut io, deadline)?;
                        if let Some(power)=b.handle("power") {
                            let context=retained::Context{device:&device,firmware:firmware.as_ref().unwrap(),id,
                                physical:&physical,logical:&logical,calibration,paths,channel,command:next_command,
                                bar_index,credentials:private.as_ref().unwrap(),grant:&mut grant};
                            retained::serve(&mut io,&mut connection,b.handle("ethernet").unwrap(),power,context);
                        }
                        // Ordinary stations retain no extra copy after joining.
                        drop(private.take());
                        network::serve(&mut io, &mut connection, b.handle("ethernet"))
                    } else {
                        let receive_deadline = io.now_us() + 2_000_000;
                        receive_beacons(&mut io, receive_deadline).and_then(|beacons| {
                            if beacons == 0 { Err(alloc::format!("no validated beacons received")) } else { Ok(()) }
                        })
                    }
                })();
                io.pause_transmit();
                diagnostics(&io, "after");
                let restore_deadline = io.now_us() + 100_000;
                let restored = grant.as_ref().unwrap()
                    .restore(&mut io, restore_deadline)
                    .map_err(|e| alloc::format!("restore antenna grants: {e:?}"));
                reception.and(restored)?;
            }
            Ok(())
        })();
        let dma_stop = if io.dma.is_some() {
            io.pause_transmit();
            io.write8(0x0100, 0);
            device.config_write(4, 2, next_command).map_err(|e| alloc::format!("disable firmware DMA: {e:?}"))
        } else {
            Ok(())
        };
        println!("deck-wifi: MAC power off");
        let cleanup_deadline = io.now_us() + 2_000_000;
        let cleanup = power::off(&mut io, cleanup_deadline).map_err(|e| alloc::format!("power off: {e:?}"));
        let result=result.and(dma_stop).and(cleanup);
        if result.is_err() {
            if let Some(channel)=b.handle("power") {
                println!("deck-wifi: private startup failed; all native backing/capabilities retained");
                retained::failed(channel);
            }
        }
        result
    })();
    // Keep DMA blocked after a failed power/firmware operation even if the
    // device arrived with bus mastering set. Backing is still live here.
    let restore_command = if mode != "probe" && result.is_err() { command & !4 } else { command };
    let restore = device.config_write(4, 2, restore_command).map_err(|e| alloc::format!("restore PCI command: {e:?}"));
    result.and(restore)
}
fn main(handle: Handle) -> i32 {
    let bootstrap = match Bootstrap::read(handle) {
        Ok(b) => b,
        Err(e) => {
            println!("deck-wifi: bootstrap: {e:?}");
            return 1;
        }
    };
    // Same-endpoint duplicate keeps pcid ownership alive if a bounded SDK call
    // closes its active channel on error. Never reuse a timed-out connection.
    let _quiet_pci=if bootstrap.handle("power").is_some() {
        match bootstrap.handle("pci").and_then(|h|sys::dup(h,dross_abi::rights::ALL).ok()) {
            Some(handle)=>Some(handle),None=>return 1,
        }
    }else{None};
    match run(&bootstrap) {
        Ok(()) => {
            println!("deck-wifi: done");
            0
        }
        Err(e) => {
            println!("deck-wifi: failed: {e}");
            if let Some(channel)=bootstrap.handle("power") {retained::failed(channel);}
            1
        }
    }
}
