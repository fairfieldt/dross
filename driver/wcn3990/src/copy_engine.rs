//! WCN3990 copy engines as ath10k drives them on SNOC (Linux v6.12 ce.c, snoc.c,
//! adc218676eef): 64-bit descriptors, read indices reflected to DDR
//! (rri_on_ddr), source write indices published through shadow registers
//! (shadow_reg_support), host_ce_config_wlan ring sizes.
//!
//! Pure protocol and register sequencing. The executor supplies the WLAN
//! membase registers and one DMA arena that the device reaches at `iova`
//! through its own SMMU context; nothing here maps memory or touches hardware.
use crate::{
    Error, Result, ce,
    snoc::{CE_ATTR_DIS_INTR, regs},
};
use alloc::{vec, vec::Vec};

/// WLAN membase register window, offsets as in `snoc::regs`.
pub trait Registers {
    fn read(&mut self, offset: u32) -> u32;
    fn write(&mut self, offset: u32, value: u32);
}
/// Device-visible memory: byte offsets into one arena the device sees at `iova()`.
pub trait Arena {
    fn iova(&self) -> u64;
    fn len(&self) -> usize;
    fn read(&mut self, offset: usize, out: &mut [u8]);
    fn write(&mut self, offset: usize, bytes: &[u8]);
}

/// snoc.c host_ce_config_wlan: (flags, src_nentries, src_sz_max, dest_nentries,
/// has send callback, has receive callback).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct HostPipe {
    pub flags: u32,
    pub src_entries: u32,
    pub src_max: u32,
    pub dest_entries: u32,
    pub send: bool,
    pub recv: bool,
}
const fn host(flags: u32, src_entries: u32, src_max: u32, dest_entries: u32, send: bool, recv: bool) -> HostPipe {
    HostPipe { flags, src_entries, src_max, dest_entries, send, recv }
}
pub const HOST_CE_CONFIG: [HostPipe; 12] = [
    host(0, 16, 2048, 0, true, false),
    host(0, 0, 2048, 512, false, true),
    host(0, 0, 2048, 64, false, true),
    host(0, 32, 2048, 0, true, false),
    host(CE_ATTR_DIS_INTR, 2048, 256, 0, true, false),
    host(0, 0, 512, 512, false, true),
    host(0, 0, 0, 0, false, false),
    host(0, 2, 2048, 2, false, false),
    host(0, 0, 2048, 128, false, false),
    host(0, 0, 2048, 512, false, true),
    host(0, 0, 2048, 512, false, true),
    host(0, 0, 2048, 512, false, true),
];
/// Receive buffers posted per destination ring. Linux posts nentries - 1 skbs;
/// a bounded bring-up keeps the Linux ring sizes but posts at most this many.
pub const RX_POST: u32 = 16;
/// Pipes the host sends on (HTC control CE0, WMI CE3, HTT CE4). Each has a
/// pool of at most TX_POOL buffers, used by slot modulo the pool size; a send
/// waits while that many are outstanding.
pub const TX_PIPES: [usize; 3] = [0, 3, 4];
pub const TX_POOL: usize = 32;
const DESC: usize = ce::DESCRIPTOR_BYTES;
const ALIGN: usize = 64;
/// ce.h CE_DDR_RRI_MASK and CE_DDR_DRRI_SHIFT.
const RRI_MASK: u32 = 0xffff;
const DRRI_SHIFT: u32 = 16;
/// hw.c wcn3990_wm_reg: cc_mask | wm_mask, cleared by per_engine_service.
pub const HOST_IS_CLEAR: u32 = 0x1 | 0x1e;
const HOST_IE_CC: u32 = 0x1;
const HOST_IE_WM: u32 = 0x1e;

#[derive(Clone, Debug, Default)]
struct Ring {
    entries: u32,
    offset: usize,
    sw_index: u32,
    write_index: u32,
    hw_index: u32,
    /// Arena offset of each slot's buffer, while the device may own it.
    buffers: Vec<Option<usize>>,
}
impl Ring {
    fn mask(&self) -> u32 {
        self.entries - 1
    }
    /// Nothing posted that the device hasn't given back.
    fn idle(&self) -> bool {
        self.sw_index == self.write_index
    }
    /// ce.h CE_RING_DELTA(mask, from, to) = (to - from) & mask.
    fn delta(&self, from: u32, to: u32) -> u32 {
        to.wrapping_sub(from) & self.mask()
    }
}
#[derive(Clone, Debug, Default)]
struct Pipe {
    src: Option<Ring>,
    dest: Option<Ring>,
    buffer: usize,
    /// Free receive buffers not yet posted (arena offsets).
    spare: Vec<usize>,
}
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Counters {
    pub sent: u32,
    pub send_done: u32,
    pub received: u32,
    pub posted: u32,
    /// Completed receive descriptors whose address word no longer names the
    /// posted buffer (Linux never reads it back), and the first such descriptor.
    pub address_rewritten: u32,
    pub first_rewritten: Option<[u8; 16]>,
    /// Completions longer than the buffer: ath10k warns and drops them.
    pub oversize: u32,
}
pub struct Engine {
    pipes: Vec<Pipe>,
    rri: usize,
    bytes: usize,
    started: bool,
    pub counters: Counters,
}
fn align(at: usize) -> usize {
    at.div_ceil(ALIGN) * ALIGN
}
impl Engine {
    /// Lays out the RRI words, every ring and the TX/RX buffers in one arena.
    pub fn new(arena_bytes: usize) -> Result<Self> {
        let mut at = align(regs::CE_COUNT as usize * 4);
        let mut pipes = vec![Pipe::default(); HOST_CE_CONFIG.len()];
        for (pipe, h) in pipes.iter_mut().zip(HOST_CE_CONFIG) {
            for (entries, slot) in [(h.src_entries, &mut pipe.src), (h.dest_entries, &mut pipe.dest)] {
                if entries == 0 {
                    continue;
                }
                let entries = entries.next_power_of_two();
                *slot = Some(Ring { entries, offset: at, buffers: vec![None; entries as usize], ..Ring::default() });
                at = align(at + entries as usize * DESC);
            }
        }
        for (index, (pipe, h)) in pipes.iter_mut().zip(HOST_CE_CONFIG).enumerate() {
            pipe.buffer = h.src_max as usize;
            if TX_PIPES.contains(&index) {
                let ring = pipe.src.as_mut().ok_or(Error::Range)?;
                for slot in ring.buffers.iter_mut().take(TX_POOL) {
                    *slot = Some(at);
                    at = align(at + h.src_max as usize);
                }
            }
            if let Some(ring) = &pipe.dest
                && h.src_max != 0
            {
                for _ in 0..(ring.entries - 1).min(RX_POST) {
                    pipe.spare.push(at);
                    at = align(at + h.src_max as usize);
                }
            }
        }
        if at > arena_bytes {
            return Err(Error::Length);
        }
        Ok(Self { pipes, rri: 0, bytes: at, started: false, counters: Counters::default() })
    }
    pub fn bytes(&self) -> usize {
        self.bytes
    }
    fn ring_iova<A: Arena>(arena: &A, offset: usize) -> Result<u64> {
        let address = arena.iova().checked_add(offset as u64).ok_or(Error::Range)?;
        if address >= ce::ADDRESS_LIMIT {
            return Err(Error::Range);
        }
        Ok(address)
    }
    fn rri_word<A: Arena>(&self, arena: &mut A, id: usize) -> u32 {
        let mut b = [0; 4];
        arena.read(self.rri + id * 4, &mut b);
        u32::from_le_bytes(b)
    }
    /// ath10k_ce_src_ring_read_index_get / dest: DDR copy only for DIS_INTR pipes.
    fn read_index<R: Registers, A: Arena>(&self, regs_: &mut R, arena: &mut A, id: usize, dest: bool) -> u32 {
        if HOST_CE_CONFIG[id].flags & CE_ATTR_DIS_INTR != 0 {
            let word = self.rri_word(arena, id);
            if dest { (word >> DRRI_SHIFT) & RRI_MASK } else { word & RRI_MASK }
        } else {
            let base = regs::ce(id as u32);
            regs_.read(base + if dest { regs::CURRENT_DRRI } else { regs::CURRENT_SRRI })
        }
    }
    fn update<R: Registers>(r: &mut R, offset: u32, mask: u32, value: u32) {
        let old = r.read(offset);
        r.write(offset, (old & !mask) | (value & mask));
    }
    /// ath10k_ce_alloc_rri, ath10k_snoc_init_pipes and ath10k_ce_enable_interrupts,
    /// in ath10k_snoc_hif_power_up order. Rings are zeroed first, as Linux does.
    pub fn power_up<R: Registers, A: Arena>(&mut self, r: &mut R, arena: &mut A) -> Result<()> {
        if self.started || arena.len() < self.bytes {
            return Err(Error::Busy);
        }
        Self::ring_iova(arena, self.bytes)?;
        arena.write(self.rri, &[0; regs::CE_COUNT as usize * 4]);
        let rri = Self::ring_iova(arena, self.rri)?;
        r.write(regs::CE_RRI_LOW, rri as u32);
        r.write(regs::CE_RRI_HIGH, (rri >> 32) as u32 & 0x1f);
        for id in 0..regs::CE_COUNT {
            Self::update(r, regs::ce(id) + regs::CTRL1, regs::CTRL1_UPD_RRI, regs::CTRL1_UPD_RRI);
        }
        for id in 0..HOST_CE_CONFIG.len() {
            self.init_pipe(r, arena, id)?;
        }
        for (id, h) in HOST_CE_CONFIG.iter().enumerate() {
            let ie = regs::ce(id as u32) + regs::HOST_IE;
            let on = h.flags & CE_ATTR_DIS_INTR == 0 && (h.send || h.recv);
            Self::update(r, ie, HOST_IE_CC, if on { HOST_IE_CC } else { 0 });
            Self::update(r, ie, HOST_IE_WM, 0);
        }
        self.started = true;
        Ok(())
    }
    fn init_pipe<R: Registers, A: Arena>(&mut self, r: &mut R, arena: &mut A, id: usize) -> Result<()> {
        let h = HOST_CE_CONFIG[id];
        let base = regs::ce(id as u32);
        if let Some(entries) = self.pipes[id].src.as_ref().map(|s| s.entries) {
            let offset = self.pipes[id].src.as_ref().map(|s| s.offset).unwrap_or(0);
            arena.write(offset, &vec![0; entries as usize * DESC]);
            let sw = self.read_index(r, arena, id, false) & (entries - 1);
            let write = r.read(base + regs::SR_WR_INDEX) & (entries - 1);
            let ring = self.pipes[id].src.as_mut().ok_or(Error::Missing)?;
            ring.sw_index = sw;
            ring.hw_index = sw;
            ring.write_index = write;
            let address = Self::ring_iova(arena, offset)?;
            r.write(base + regs::SR_BASE_LO, address as u32);
            r.write(base + regs::SR_BASE_HI, (address >> 32) as u32 & 0x1f);
            r.write(base + regs::SR_SIZE, entries);
            Self::update(r, base + regs::CTRL1, regs::CTRL1_DMAX_MASK, h.src_max);
            Self::update(r, base + regs::CTRL1, regs::CTRL1_SRC_SWAP, 0);
            Self::update(r, base + regs::SRC_WATERMARK, 0xffff_0000, 0);
            Self::update(r, base + regs::SRC_WATERMARK, 0xffff, entries);
        }
        if let Some(entries) = self.pipes[id].dest.as_ref().map(|d| d.entries) {
            let offset = self.pipes[id].dest.as_ref().map(|d| d.offset).unwrap_or(0);
            arena.write(offset, &vec![0; entries as usize * DESC]);
            let sw = self.read_index(r, arena, id, true) & (entries - 1);
            let write = r.read(base + regs::DST_WR_INDEX) & (entries - 1);
            let ring = self.pipes[id].dest.as_mut().ok_or(Error::Missing)?;
            ring.sw_index = sw;
            ring.write_index = write;
            let address = Self::ring_iova(arena, offset)?;
            r.write(base + regs::DR_BASE_LO, address as u32);
            Self::update(r, base + regs::DR_BASE_HI, 0x1f, (address >> 32) as u32);
            r.write(base + regs::DR_SIZE, entries);
            Self::update(r, base + regs::CTRL1, regs::CTRL1_DST_SWAP, 0);
            Self::update(r, base + regs::DST_WATERMARK, 0xffff_0000, 0);
            Self::update(r, base + regs::DST_WATERMARK, 0xffff, entries);
        }
        Ok(())
    }
    /// ath10k_snoc_rx_post: every pipe with a destination ring and a buffer size.
    pub fn post_receive<R: Registers, A: Arena>(&mut self, r: &mut R, arena: &mut A) -> Result<u32> {
        if !self.started {
            return Err(Error::Busy);
        }
        let mut posted = 0;
        for id in 0..self.pipes.len() {
            while let Some(&buffer) = self.pipes[id].spare.last() {
                if !self.post_one(r, arena, id, buffer)? {
                    break;
                }
                self.pipes[id].spare.pop();
                posted += 1;
            }
        }
        self.counters.posted += posted;
        Ok(posted)
    }
    /// __ath10k_ce_rx_post_buf_64. Returns false when the ring is full.
    fn post_one<R: Registers, A: Arena>(&mut self, r: &mut R, arena: &mut A, id: usize, buffer: usize) -> Result<bool> {
        let address = Self::ring_iova(arena, buffer)?;
        let ring = self.pipes[id].dest.as_mut().ok_or(Error::Missing)?;
        if ring.delta(ring.write_index, ring.sw_index.wrapping_sub(1)) == 0 {
            return Ok(false);
        }
        let slot = ring.write_index as usize;
        if ring.buffers[slot].is_some() {
            return Err(Error::Uncertain);
        }
        arena.write(ring.offset + slot * DESC, &ce::receive(address)?);
        ring.buffers[slot] = Some(buffer);
        ring.write_index = (ring.write_index + 1) & ring.mask();
        r.write(regs::ce(id as u32) + regs::DST_WR_INDEX, ring.write_index);
        Ok(true)
    }
    /// _ath10k_ce_send_nolock_64 for one simple (non-gather) buffer. The free
    /// check uses the DDR read index; the new write index goes to the shadow.
    pub fn send<R: Registers, A: Arena>(&mut self, r: &mut R, arena: &mut A, id: usize, transfer: u8, data: &[u8]) -> Result<()> {
        if !self.started || !TX_PIPES.contains(&id) {
            return Err(Error::Busy);
        }
        let h = HOST_CE_CONFIG[id];
        if data.is_empty() || data.len() > h.src_max as usize {
            return Err(Error::Length);
        }
        let shadow = regs::shadow_source_write_index(id as u32).ok_or(Error::Unsupported)?;
        let sw = self.rri_word(arena, id) & RRI_MASK;
        let ring = self.pipes[id].src.as_mut().ok_or(Error::Missing)?;
        let pool = TX_POOL.min(ring.entries as usize);
        if ring.delta(ring.write_index, sw.wrapping_sub(1)) == 0 || ring.delta(ring.sw_index, ring.write_index) as usize >= pool {
            return Err(Error::Busy);
        }
        let slot = ring.write_index as usize;
        let buffer = ring.buffers[slot % pool].ok_or(Error::Missing)?;
        arena.write(buffer, data);
        let address = Self::ring_iova(arena, buffer)?;
        arena.write(ring.offset + slot * DESC, &ce::transmit(address, data.len() as u16, u16::from(transfer))?);
        ring.write_index = (ring.write_index + 1) & ring.mask();
        r.write(shadow, ring.write_index);
        self.counters.sent += 1;
        Ok(())
    }
    /// The rings' software state, for a restarted owner that keeps the running copy engines (`restore`). The
    /// layout itself follows from the arena size and is not saved.
    pub fn save(&self, out: &mut Vec<u64>) {
        out.push(self.started as u64);
        for pipe in &self.pipes {
            for ring in [&pipe.src, &pipe.dest].into_iter().flatten() {
                out.extend([ring.sw_index, ring.write_index, ring.hw_index].map(u64::from));
                out.push(ring.buffers.len() as u64);
                out.extend(ring.buffers.iter().map(|b| b.map_or(u64::MAX, |o| o as u64)));
            }
            out.push(pipe.spare.len() as u64);
            out.extend(pipe.spare.iter().map(|&o| o as u64));
        }
    }
    /// An engine laid out for `arena_bytes` with the state `save` wrote; None if it doesn't fit that layout.
    pub fn restore(arena_bytes: usize, words: &mut impl Iterator<Item = u64>) -> Option<Self> {
        let mut engine = Self::new(arena_bytes).ok()?;
        engine.started = words.next()? == 1;
        let bytes = engine.bytes;
        for pipe in engine.pipes.iter_mut() {
            for ring in [&mut pipe.src, &mut pipe.dest].into_iter().flatten() {
                let mask = ring.mask();
                let mut index = || words.next().and_then(|w| u32::try_from(w).ok()).filter(|w| *w <= mask);
                (ring.sw_index, ring.write_index, ring.hw_index) = (index()?, index()?, index()?);
                if words.next()? != ring.buffers.len() as u64 {
                    return None;
                }
                for b in ring.buffers.iter_mut() {
                    *b = match words.next()? {
                        u64::MAX => None,
                        o if (o as usize) < bytes => Some(o as usize),
                        _ => return None,
                    };
                }
            }
            let spare = words.next()? as usize;
            if spare > 64 {
                return None;
            }
            pipe.spare = (0..spare).map(|_| words.next().map(|o| o as usize).filter(|o| *o < bytes)).collect::<Option<_>>()?;
        }
        Some(engine)
    }
    /// Whether `send` on pipe `id` would find room now (no slot is taken by asking).
    pub fn has_room<A: Arena>(&self, arena: &mut A, id: usize) -> bool {
        if !self.started || !TX_PIPES.contains(&id) {
            return false;
        }
        let sw = self.rri_word(arena, id) & RRI_MASK;
        let Some(ring) = self.pipes[id].src.as_ref() else { return false };
        let pool = TX_POOL.min(ring.entries as usize);
        ring.delta(ring.write_index, sw.wrapping_sub(1)) != 0 && (ring.delta(ring.sw_index, ring.write_index) as usize) < pool
    }
    /// _ath10k_ce_completed_send_next_nolock_64, repeated: retired send count.
    ///
    /// With nothing in flight it touches no register: Linux reads the index only when the CE's interrupt says the
    /// target has finished something, and an idle WCN3990 power-collapses its CE block, so a read then is an external
    /// abort, or a reset of the whole phone (results/phone-combined-modem-wifi/boot-26..29: the idle owner's
    /// 50 ms poll died about 15 s after the copy engines started).
    pub fn completed_sends<R: Registers, A: Arena>(&mut self, r: &mut R, arena: &mut A, id: usize) -> Result<u32> {
        if self.pipes[id].src.as_ref().ok_or(Error::Missing)?.idle() {
            return Ok(0);
        }
        let mut done = 0;
        loop {
            let (mask, sw, hw) = {
                let ring = self.pipes[id].src.as_ref().ok_or(Error::Missing)?;
                (ring.mask(), ring.sw_index, ring.hw_index)
            };
            let mut hw = hw;
            if hw == sw {
                let read = self.read_index(r, arena, id, false);
                if read == 0xffff_ffff {
                    return Err(Error::Uncertain);
                }
                hw = read & mask;
            }
            let read = self.read_index(r, arena, id, false) & mask;
            let ring = self.pipes[id].src.as_mut().ok_or(Error::Missing)?;
            ring.hw_index = hw;
            if read == ring.sw_index {
                break;
            }
            let slot = ring.sw_index as usize;
            arena.write(ring.offset + slot * DESC + 8, &[0, 0]);
            ring.sw_index = (ring.sw_index + 1) & mask;
            done += 1;
            if done > ring.entries {
                return Err(Error::Uncertain);
            }
        }
        self.counters.send_done += done;
        Ok(done)
    }
    /// _ath10k_ce_completed_recv_next_nolock_64 then ath10k_snoc_rx_post_pipe:
    /// one completed buffer (nonzero nbytes), copied out, and the buffer re-posted.
    pub fn receive<R: Registers, A: Arena>(&mut self, r: &mut R, arena: &mut A, id: usize) -> Result<Option<Vec<u8>>> {
        let capacity = self.pipes[id].buffer;
        let ring = self.pipes[id].dest.as_mut().ok_or(Error::Missing)?;
        let slot = ring.sw_index as usize;
        let Some(buffer) = ring.buffers[slot] else {
            return Ok(None);
        };
        // _ath10k_ce_completed_recv_next_nolock_64 reads only nbytes; zero means
        // the descriptor is not done yet (DRRI may move first).
        let mut desc = [0; DESC];
        arena.read(ring.offset + slot * DESC, &mut desc);
        let length = u16::from_le_bytes([desc[8], desc[9]]) as usize;
        if length == 0 {
            return Ok(None);
        }
        let posted = arena.iova() + buffer as u64;
        if u64::from_le_bytes(desc[..8].try_into().map_err(|_| Error::Length)?) & (ce::ADDRESS_LIMIT - 1) != posted {
            self.counters.address_rewritten += 1;
            self.counters.first_rewritten.get_or_insert(desc);
        }
        arena.write(ring.offset + slot * DESC + 8, &[0, 0]);
        ring.buffers[slot] = None;
        ring.sw_index = (ring.sw_index + 1) & ring.mask();
        // ath10k_snoc_process_rx_cb: a completion longer than the buffer is dropped.
        let data = if length > capacity {
            self.counters.oversize += 1;
            None
        } else {
            let mut data = vec![0; length];
            arena.read(buffer, &mut data);
            self.counters.received += 1;
            Some(data)
        };
        if self.post_one(r, arena, id, buffer)? {
            self.counters.posted += 1;
        } else {
            self.pipes[id].spare.push(buffer);
        }
        Ok(Some(data.unwrap_or_default()))
    }
    /// ath10k_ce_per_engine_service: clear copy-complete and watermark status.
    pub fn clear_interrupt<R: Registers>(&self, r: &mut R, id: usize) {
        r.write(regs::ce(id as u32) + regs::HOST_IS, HOST_IS_CLEAR);
    }
    /// Pipes with receive callbacks, in the order an interrupt service checks them.
    pub fn receive_pipes() -> impl Iterator<Item = usize> {
        HOST_CE_CONFIG.iter().enumerate().filter(|(_, h)| h.recv).map(|(i, _)| i)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::collections::BTreeMap;
    #[derive(Default)]
    struct Regs {
        values: BTreeMap<u32, u32>,
        writes: Vec<(u32, u32)>,
        reads: Vec<u32>,
    }
    impl Registers for Regs {
        fn read(&mut self, offset: u32) -> u32 {
            self.reads.push(offset);
            *self.values.get(&offset).unwrap_or(&0)
        }
        fn write(&mut self, offset: u32, value: u32) {
            self.writes.push((offset, value));
            self.values.insert(offset, value);
        }
    }
    struct Mem {
        iova: u64,
        bytes: Vec<u8>,
    }
    impl Arena for Mem {
        fn iova(&self) -> u64 {
            self.iova
        }
        fn len(&self) -> usize {
            self.bytes.len()
        }
        fn read(&mut self, offset: usize, out: &mut [u8]) {
            out.copy_from_slice(&self.bytes[offset..offset + out.len()]);
        }
        fn write(&mut self, offset: usize, bytes: &[u8]) {
            self.bytes[offset..offset + bytes.len()].copy_from_slice(bytes);
        }
    }
    const IOVA: u64 = 0x2000_0000;
    fn started() -> (Engine, Regs, Mem) {
        let mut e = Engine::new(1 << 20).unwrap();
        let mut r = Regs::default();
        // Firmware-programmed target-side bits survive the host's RMW updates.
        r.values.insert(regs::ce(1) + regs::CTRL1, 0x0002_0000);
        let mut m = Mem { iova: IOVA, bytes: vec![0xa5; 1 << 20] };
        e.power_up(&mut r, &mut m).unwrap();
        (e, r, m)
    }
    #[test]
    fn layout_fits_half_a_megabyte_with_linux_ring_sizes() {
        let e = Engine::new(1 << 20).unwrap();
        assert!(e.bytes() <= 512 << 10, "{}", e.bytes());
        assert_eq!(e.pipes[4].src.as_ref().unwrap().entries, 2048);
        assert_eq!(e.pipes[1].dest.as_ref().unwrap().entries, 512);
        assert!(e.pipes[6].src.is_none() && e.pipes[6].dest.is_none());
        assert_eq!(e.pipes[7].spare.len(), 1, "CE7 posts nentries - 1 = 1");
        assert_eq!(e.pipes[1].spare.len(), RX_POST as usize);
        assert!(matches!(Engine::new(64 << 10), Err(Error::Length)));
    }
    #[test]
    fn power_up_writes_rri_then_rings_then_interrupt_enables() {
        let (e, r, m) = started();
        assert_eq!(&r.writes[..2], &[(regs::CE_RRI_LOW, IOVA as u32), (regs::CE_RRI_HIGH, 0)]);
        for id in 0..12 {
            assert_ne!(r.values[&(regs::ce(id) + regs::CTRL1)] & regs::CTRL1_UPD_RRI, 0);
        }
        // CE0: base, size 16, dmax 2048, watermarks 0/16.
        let src = e.pipes[0].src.as_ref().unwrap();
        assert_eq!(r.values[&(regs::ce(0) + regs::SR_BASE_LO)], IOVA as u32 + src.offset as u32);
        assert_eq!(r.values[&(regs::ce(0) + regs::SR_SIZE)], 16);
        assert_eq!(r.values[&(regs::ce(0) + regs::CTRL1)] & 0xffff, 2048);
        assert_eq!(r.values[&(regs::ce(0) + regs::SRC_WATERMARK)], 16);
        // CE1 has no source ring, so its inherited source-swap bit 17 stays;
        // only the RRI update and destination-swap fields change.
        assert_eq!(r.values[&(regs::ce(1) + regs::DR_SIZE)], 512);
        assert_eq!(r.values[&(regs::ce(1) + regs::CTRL1)], 0x2_0000 | regs::CTRL1_UPD_RRI);
        // Copy-complete enabled on CE0/1/2/3/5/9/10/11 only; watermarks off.
        for id in 0..12u32 {
            let ie = r.values.get(&(regs::ce(id) + regs::HOST_IE)).copied().unwrap_or(0);
            assert_eq!(ie, u32::from([0, 1, 2, 3, 5, 9, 10, 11].contains(&id)), "CE{id}");
        }
        // Rings were zeroed; RRI words are zero.
        assert!(m.bytes[src.offset..src.offset + 16 * DESC].iter().all(|b| *b == 0));
        assert!(m.bytes[..48].iter().all(|b| *b == 0));
        // No write outside the CE register block; no destination shadow writes.
        assert!(r.writes.iter().all(|(o, _)| (regs::CE0..regs::CE_RRI_HIGH + 4).contains(o)));
    }
    #[test]
    fn receive_post_fills_destination_rings_and_publishes_write_indices() {
        let (mut e, mut r, mut m) = started();
        r.writes.clear();
        let posted = e.post_receive(&mut r, &mut m).unwrap();
        assert_eq!(posted, 16 * 6 + 1 + 16);
        assert_eq!(r.values[&(regs::ce(1) + regs::DST_WR_INDEX)], 16);
        assert_eq!(r.values[&(regs::ce(7) + regs::DST_WR_INDEX)], 1);
        let ring = e.pipes[2].dest.as_ref().unwrap();
        let mut d = [0; 16];
        m.read(ring.offset, &mut d);
        assert_eq!(u64::from_le_bytes(d[..8].try_into().unwrap()), IOVA + ring.buffers[0].unwrap() as u64);
        assert_eq!(&d[8..], &[0; 8]);
        assert!(r.writes.iter().all(|(o, _)| (o - regs::CE0) % 0x1000 == regs::DST_WR_INDEX));
    }
    #[test]
    fn completed_receive_copies_out_and_reposts_the_same_buffer() {
        let (mut e, mut r, mut m) = started();
        e.post_receive(&mut r, &mut m).unwrap();
        assert_eq!(e.receive(&mut r, &mut m, 2).unwrap(), None, "nbytes 0 is not done");
        let ring = e.pipes[2].dest.as_ref().unwrap().clone();
        let buffer = ring.buffers[0].unwrap();
        m.write(buffer, b"hello");
        m.write(ring.offset + 8, &5u16.to_le_bytes());
        assert_eq!(e.receive(&mut r, &mut m, 2).unwrap().as_deref(), Some(&b"hello"[..]));
        let after = e.pipes[2].dest.as_ref().unwrap().clone();
        assert_eq!((after.sw_index, after.write_index), (1, 17));
        assert_eq!(after.buffers[16], Some(buffer));
        assert_eq!(r.values[&(regs::ce(2) + regs::DST_WR_INDEX)], 17);
        // Like Linux, completion is nbytes only: a rewritten address word is
        // consumed from the slot's own buffer and recorded for the console.
        let slot = after.offset + DESC;
        let second = after.buffers[1].unwrap();
        m.write(second, b"abcd");
        let rewritten = (1u64 << 63) | 0x1234;
        m.write(slot, &rewritten.to_le_bytes());
        m.write(slot + 8, &4u16.to_le_bytes());
        assert_eq!(e.receive(&mut r, &mut m, 2).unwrap().as_deref(), Some(&b"abcd"[..]));
        assert_eq!(e.counters.address_rewritten, 1);
        assert_eq!(e.counters.first_rewritten.unwrap()[..8], rewritten.to_le_bytes());
        // Flag bits above the 35-bit address are not a rewrite.
        let slot = after.offset + 2 * DESC;
        let third = IOVA + after.buffers[2].unwrap() as u64;
        m.write(slot, &((1u64 << 40) | third).to_le_bytes());
        m.write(slot + 8, &1u16.to_le_bytes());
        assert!(e.receive(&mut r, &mut m, 2).unwrap().is_some());
        assert_eq!(e.counters.address_rewritten, 1);
        // Oversize completions are dropped (empty frame) and the buffer re-posted.
        let slot = after.offset + 3 * DESC;
        m.write(slot + 8, &4000u16.to_le_bytes());
        assert_eq!(e.receive(&mut r, &mut m, 2).unwrap().as_deref(), Some(&[][..]));
        assert_eq!((e.counters.oversize, e.counters.received), (1, 3));
        assert_eq!(e.pipes[2].dest.as_ref().unwrap().write_index, 20);
    }
    #[test]
    fn send_uses_ddr_read_index_and_the_shadow_write_index() {
        let (mut e, mut r, mut m) = started();
        r.writes.clear();
        e.send(&mut r, &mut m, 3, 2, &[1, 2, 3, 4]).unwrap();
        assert_eq!(r.writes, [(0x3200c, 1)]);
        let ring = e.pipes[3].src.as_ref().unwrap().clone();
        let mut d = [0; 16];
        m.read(ring.offset, &mut d);
        assert_eq!(u64::from_le_bytes(d[..8].try_into().unwrap()), IOVA + ring.buffers[0].unwrap() as u64);
        assert_eq!(&d[8..12], &[4, 0, 0x20, 0], "nbytes 4, transfer id 2 << 4");
        // Ring full by the DDR read index: 31 of 32 slots usable.
        for _ in 1..31 {
            e.send(&mut r, &mut m, 3, 2, &[0; 8]).unwrap();
        }
        assert_eq!(e.send(&mut r, &mut m, 3, 2, &[0; 8]), Err(Error::Busy));
        // The device reflects read index 5 in DDR and in CURRENT_SRRI.
        m.write(3 * 4, &5u32.to_le_bytes());
        r.values.insert(regs::ce(3) + regs::CURRENT_SRRI, 5);
        assert_eq!(e.completed_sends(&mut r, &mut m, 3).unwrap(), 5);
        e.send(&mut r, &mut m, 3, 2, &[0; 8]).unwrap();
        assert!(matches!(e.send(&mut r, &mut m, 1, 0, &[1]), Err(Error::Busy)));
        // CE4 (HTT, 2048 entries, interrupts off): 32 pooled 256-byte buffers;
        // completions come from the DDR read index only.
        r.writes.clear();
        e.send(&mut r, &mut m, 4, 1, &[0; 4]).unwrap();
        assert_eq!(r.writes, [(0x32010, 1)]);
        for _ in 1..TX_POOL {
            e.send(&mut r, &mut m, 4, 1, &[0; 4]).unwrap();
        }
        assert_eq!(e.send(&mut r, &mut m, 4, 1, &[0; 4]), Err(Error::Busy), "pool exhausted");
        m.write(4 * 4, &2u32.to_le_bytes());
        assert_eq!(e.completed_sends(&mut r, &mut m, 4).unwrap(), 2);
        e.send(&mut r, &mut m, 4, 1, &[0; 4]).unwrap();
        assert!(matches!(e.send(&mut r, &mut m, 4, 1, &[0; 257]), Err(Error::Length)));
        assert!(matches!(e.send(&mut r, &mut m, 0, 0, &[0; 2049]), Err(Error::Length)));
    }
    #[test]
    fn completed_sends_reads_no_register_with_nothing_in_flight() {
        let (mut e, mut r, mut m) = started();
        r.reads.clear();
        for ce in TX_PIPES {
            assert_eq!(e.completed_sends(&mut r, &mut m, ce).unwrap(), 0);
        }
        assert!(r.reads.is_empty(), "{:x?}", r.reads);
        e.send(&mut r, &mut m, 3, 2, &[1]).unwrap();
        r.values.insert(regs::ce(3) + regs::CURRENT_SRRI, 1);
        m.write(3 * 4, &1u32.to_le_bytes());
        assert_eq!(e.completed_sends(&mut r, &mut m, 3).unwrap(), 1);
        r.reads.clear();
        assert_eq!(e.completed_sends(&mut r, &mut m, 3).unwrap(), 0);
        assert!(r.reads.is_empty(), "all retired: idle again");
    }
    #[test]
    fn interrupt_clear_writes_only_host_is() {
        let (e, mut r, _) = started();
        r.writes.clear();
        e.clear_interrupt(&mut r, 2);
        assert_eq!(r.writes, [(regs::ce(2) + regs::HOST_IS, 0x1f)]);
        assert_eq!(Engine::receive_pipes().collect::<Vec<_>>(), [1, 2, 5, 9, 10, 11]);
    }

    #[test]
    fn saved_ring_state_restores_exactly() {
        let (mut e, mut r, mut m) = started();
        e.send(&mut r, &mut m, 3, 1, b"one").unwrap();
        e.send(&mut r, &mut m, 4, 2, b"two").unwrap();
        let mut words = Vec::new();
        e.save(&mut words);
        let back = Engine::restore(m.bytes.len(), &mut words.iter().copied()).unwrap();
        let mut again = Vec::new();
        back.save(&mut again);
        assert_eq!(words, again);
        assert!(Engine::restore(m.bytes.len(), &mut words[..words.len() - 1].iter().copied()).is_none());
    }
}
