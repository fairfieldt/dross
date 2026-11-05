// SPDX-License-Identifier: BSD-3-Clause
// Copyright(c) 2026 Tom Fairfield
//! DMA-ring ownership. No queue is enabled merely by allocating backing.
use super::*;
use alloc::{string::String, vec::Vec};

pub(super) struct Packet {
    pub bytes: Vec<u8>,
    pub channel: Option<u8>,
    pub signal: Option<i8>,
    pub rate: u8,
    pub firmware: bool,
    pub decrypted: bool,
}
impl rfk::Io for Native {
    fn packet(&mut self, packet: &[u8; 32], deadline: u64) -> deck_wifi::Result<()> {
        send_command(self, packet, deadline).map_err(|error| {
            println!("deck-wifi: RFK packet transport: {error}");
            deck_wifi::Error::HardwareInit(-5)
        })
    }
    fn mailbox(&mut self, command: u8, payload: &[u8], deadline: u64) -> deck_wifi::Result<()> {
        Native::mailbox(self, command, payload, deadline)
    }
}
impl Native {
    /// Drain one descriptor, copying its MPDU before reposting the backing.
    /// The inner Err is an untrusted packet; an outer Err is ring corruption.
    pub(super) fn receive_packet(&mut self) -> Result<Option<deck_wifi::Result<Packet>>, String> {
        let hardware = self.read16(0x03b6) & 0xfff;
        if hardware as usize >= RX_COUNT {
            return Err(alloc::format!("RX hardware index invalid: {hardware}"));
        }
        let receive = self.receive.as_mut().ok_or_else(|| alloc::format!("missing RX ring"))?;
        if receive.next == hardware {
            return Ok(None);
        }
        core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
        let index = receive.next as usize;
        let descriptor = &mut receive.ring.slice()[index * 8..index * 8 + 8];
        let tag = u16::from_le_bytes(descriptor[2..4].try_into().unwrap());
        if tag != receive.tag {
            return Err(alloc::format!("RX tag {tag}, expected {}", receive.tag));
        }
        receive.tag = (receive.tag + 1) % 8192;
        let parsed = rx::packet(&receive.buffers[index].slice()[..RX_BUFFER_SIZE]).and_then(|packet| {
            let bytes = if packet.firmware {
                packet.bytes
            } else {
                // Both receive policies append the original 802.11 FCS.
                packet
                    .bytes
                    .get(..packet.bytes.len().checked_sub(4).ok_or(deck_wifi::Error::Truncated)?)
                    .ok_or(deck_wifi::Error::Truncated)?
            };
            Ok(Packet {
                bytes: bytes.to_vec(),
                channel: packet.channel,
                signal: packet.signal_dbm,
                rate: packet.rate,
                firmware: packet.firmware,
                decrypted: packet.decrypted,
            })
        });
        descriptor.fill(0);
        descriptor[..2].copy_from_slice(&(RX_BUFFER_SIZE as u16).to_le_bytes());
        descriptor[4..8].copy_from_slice(&(receive.buffers[index].iova as u32).to_le_bytes());
        receive.next = (receive.next + 1) % RX_COUNT as u16;
        let next = receive.next;
        core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
        self.write16(0x03b4, next);
        Ok(Some(parsed))
    }
    pub(super) fn setup_transmit(&mut self) -> Result<(), String> {
        if self.transmit_enabled {
            return Err(alloc::format!("TX ring already initialized"));
        }
        if let Some(transmit)=self.transmit.as_mut() {
            transmit.ring.slice().fill(0);transmit.next=0;
            let address=transmit.ring.iova as u32;
            self.write32(0x0310,address);self.write16(0x0380,tx::QUEUE_COUNT);
            if self.read32(0x03b0)&0x0fff0fff!=0{return Err(alloc::format!("retained management queue is not empty"));}
            return Ok(());
        }
        let space = &mut self.dma.as_mut().ok_or_else(|| alloc::format!("missing DMA domain"))?._space;
        let ring = space.alloc(4096).map_err(|e| alloc::format!("management TX ring: {e:?}"))?;
        let mut buffers = Vec::new();
        for _ in 0..tx::QUEUE_COUNT {
            let buffer = space.alloc(4096).map_err(|e| alloc::format!("management TX buffer: {e:?}"))?;
            if buffer.iova + buffer.len as u64 > 1 << 32 {
                return Err(alloc::format!("TX IOVA exceeds 32 bits"));
            }
            buffers.push(buffer);
        }
        let address = u32::try_from(ring.iova).map_err(|_| alloc::format!("TX ring exceeds 32 bits"))?;
        ring.slice().fill(0);
        self.write32(0x0310, address);
        self.write16(0x0380, tx::QUEUE_COUNT);
        // Setup occurs after the PCI index reset and before any host frame.
        if self.read32(0x03b0) & 0x0fff0fff != 0 {
            return Err(alloc::format!("management queue is not empty"));
        }
        self.transmit = Some(Transmit { ring, buffers, next: 0 });
        Ok(())
    }
    pub(super) fn pause_transmit(&mut self) {
        self.transmit_enabled = false;
        self.write8(0x0522, 0xff);
    }
    /// Only the management hardware queue is enabled. In TXPAUSE bit7 is a
    /// combined BCN/HI/MG stop, bit4 is MG; bit6 remains set (no beacon TX).
    pub(super) fn enable_transmit(&mut self) -> Result<(), String> {
        if self.transmit.is_none() || self.read8(0x0680) & 0x0c != 0 {
            return Err(alloc::format!("TX requires an isolated ring and software encryption"));
        }
        self.write8(0x0522, 0x6f);
        if self.read8(0x0522) != 0x6f {
            return Err(alloc::format!("management TX unpause did not latch"));
        }
        self.transmit_enabled = true;
        Ok(())
    }
    pub(super) fn submit_frame(&mut self, frame: &[u8], deadline: u64) -> Result<(), String> {
        if !self.transmit_enabled || self.now_us() >= deadline {
            return Err(alloc::format!("RF TX is disabled or expired"));
        }
        let transmit = self.transmit.as_mut().ok_or_else(|| alloc::format!("missing TX ring"))?;
        let index = transmit.next as usize;
        let buffer = &transmit.buffers[index];
        let desc = tx::descriptors(frame, buffer.iova).map_err(|e| alloc::format!("TX descriptor: {e:?}"))?;
        buffer.slice()[..tx::HEADER_SIZE].copy_from_slice(&desc.packet);
        buffer.slice()[tx::HEADER_SIZE..tx::HEADER_SIZE + frame.len()].copy_from_slice(frame);
        transmit.ring.slice()[index * 16..index * 16 + 16].copy_from_slice(&desc.buffer);
        transmit.next = (transmit.next + 1) % tx::QUEUE_COUNT;
        let next = transmit.next;
        core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
        self.write16(0x03b0, next);
        let end = self.now_us().saturating_add(100_000).min(deadline);
        loop {
            let actual = self.read16(0x03b2) & 0xfff;
            if actual == next {
                return Ok(());
            }
            if actual >= tx::QUEUE_COUNT || self.now_us() >= end {
                self.pause_transmit();
                return Err(alloc::format!("management TX DMA stalled: consumer {actual}, expected {next}"));
            }
            self.delay_us(100);
        }
    }
    pub(super) fn mailbox(&mut self, command: u8, payload: &[u8], deadline: u64) -> deck_wifi::Result<()> {
        let mut index = self.mailbox;
        let result = h2c::mailbox(self, &mut index, command, payload, deadline);
        self.mailbox = index;
        result
    }
}
