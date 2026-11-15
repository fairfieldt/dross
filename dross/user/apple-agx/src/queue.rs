// SPDX-License-Identifier: GPL-2.0-or-later
//! Passive G14/13.5 queue, context and notifier initial encodings.
//!
//! Derived from Aurora fc0a069587a6588426d9d9a87b6ad45389ef629d
//! asahi/{workqueue.rs,queue/mod.rs,fw/workqueue.rs,fw/event.rs,fw/channels.rs}.
//! These are internal trusted-owner firmware objects, not an application UAPI.
use crate::{Error, bootstrap::Region, event::Slot, mailbox::QueueKind, uat::HALF_SIZE};

pub const CONTEXT_BYTES: usize = 0x40;
pub const RING_STATE_BYTES: usize = 0x70;
pub const QUEUE_INFO_BYTES: usize = 0xb8;
pub const QUEUE_SCRATCH_BYTES: usize = 0x2c18;
pub const RUN_QUEUE_BYTES: usize = 0x40;
pub const NOTIFIER_LIST_BYTES: usize = 0x18;
pub const NOTIFIER_BYTES: usize = 0xb0;
pub const NOTIFIER_BUFFER_OFFSET: usize = 0xa8;
pub const THRESHOLD_BYTES: usize = 8;
/// G14/13.5 calibrated Globals field used by Gpu::start_op/OpGuard.
pub const GLOBALS_PENDING_SUBMISSIONS: usize = 0x8974;

/// Source G14/13.5 DeviceControl DestroyContext. Read the four byte fields
/// from the live context in order0,1,4,0x23 after all its jobs complete. The
/// returned packet is not an invalidation proof; await its actual consumption.
pub fn invalidate_context(context: Region, current: [u8; 4]) -> Result<[u8; 0x40], Error> {
    firmware(context, CONTEXT_BYTES, 4)?;
    let mut packet = [0; 0x40];
    // V>=13.3 inserts Unk0d before GrowTVBAck and shifts DestroyContext too.
    // Compiled selected-enum vectors: apple-agxd/src/execution/check.py.
    word(&mut packet, 0, 0x18);
    packet[8] = current[3];
    packet[0x11] = current[0];
    packet[0x12] = current[1];
    packet[0x13] = current[2];
    pointer(&mut packet, 0x14, context);
    Ok(packet)
}

/// Source G14/13.5 DeviceControl RecoverChannel (Aurora gpu.rs handle_channel_error): after a channel error on
/// `pipe`, the firmware drops the failed work up to `event_value` and runs the channel again. `info` is the queue's
/// info for that pipe. Tag 0xf follows GrowTVBAck (0xe, after 13.3's Unk0d); fields from offset 4, as DestroyContext.
pub fn recover_channel(pipe: QueueKind, info: Region, event_value: u32) -> Result<[u8; 0x40], Error> {
    firmware(info, QUEUE_INFO_BYTES, 8)?;
    let mut packet = [0; 0x40];
    word(&mut packet, 0, 0xf);
    word(&mut packet, 4, pipe_type(pipe));
    pointer(&mut packet, 8, info);
    word(&mut packet, 0x10, event_value);
    Ok(packet)
}
/// The firmware's pipe numbers, as in its channel-error events (event.rs).
fn pipe_type(pipe: QueueKind) -> u32 {
    match pipe {
        QueueKind::Tiler => 0,
        QueueKind::Render => 1,
        QueueKind::Compute => 2,
    }
}

fn word(out: &mut [u8], offset: usize, value: u32) {
    out[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}
fn pointer(out: &mut [u8], offset: usize, region: Region) {
    out[offset..offset + 8].copy_from_slice(&region.address().canonical().to_le_bytes());
}
pub(crate) fn firmware(region: Region, size: usize, alignment: u64) -> Result<(), Error> {
    region.require(size, alignment)?;
    if region.address().raw() < HALF_SIZE {
        return Err(Error::Address);
    }
    Ok(())
}
pub(crate) fn disjoint(regions: &[Region]) -> Result<(), Error> {
    for (index, first) in regions.iter().enumerate() {
        if regions[index + 1..]
            .iter()
            .any(|second| first.overlaps(*second))
        {
            return Err(Error::Overlap);
        }
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RingLayout(u32);
impl RingLayout {
    /// One slot is always left empty to distinguish full from empty.
    pub fn new(entries: u32) -> Result<Self, Error> {
        if entries < 2 {
            return Err(Error::Length);
        }
        Ok(Self(entries))
    }
    pub const fn entries(self) -> u32 {
        self.0
    }
    pub const fn ring_bytes(self) -> u64 {
        self.0 as u64 * 8
    }
    pub fn check(self, index: u32) -> Result<(), Error> {
        if index < self.0 {
            Ok(())
        } else {
            Err(Error::Index)
        }
    }
    pub fn next(self, index: u32) -> Result<u32, Error> {
        self.check(index)?;
        Ok(if index == self.0 - 1 { 0 } else { index + 1 })
    }
    pub fn entry_offset(self, index: u32) -> Result<u64, Error> {
        self.check(index)?;
        Ok(index as u64 * 8)
    }
    pub fn can_push(self, write: u32, done: u32) -> Result<bool, Error> {
        self.check(done)?;
        Ok(self.next(write)? != done)
    }
    pub fn initial_state(self) -> [u8; RING_STATE_BYTES] {
        let mut out = [0; RING_STATE_BYTES];
        word(&mut out, 0x50, self.0);
        out
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Priority(u8);
impl Priority {
    pub fn new(index: u8) -> Result<Self, Error> {
        if index < 4 {
            Ok(Self(index))
        } else {
            Err(Error::Priority)
        }
    }
    pub const fn index(self) -> u8 {
        self.0
    }
    fn encode(self, kind: QueueKind) -> [u8; 0x1c] {
        let table = [
            (0u32, 0u32, 0xffffffffffff0000u64, 1u32, 0u32, 1u32),
            (1, 1, 0xffffffff00000000, 0, 0, 0),
            (2, 2, 0xffff000000000000, 0, 0, 2),
            (3, 3, 0, 0, 0, 3),
        ];
        let (mut a, b, c, d, e, mut f) = table[self.0 as usize];
        // T8112/G14's source default disables compute preemption. Preserve its
        // priority fields rather than adding a speculative preemption switch.
        if kind == QueueKind::Compute {
            a = 0;
            f = 1;
        }
        let mut out = [0; 0x1c];
        word(&mut out, 0, a);
        word(&mut out, 4, b);
        out[8..16].copy_from_slice(&c.to_le_bytes());
        word(&mut out, 16, d);
        word(&mut out, 20, e);
        word(&mut out, 24, f);
        out
    }
}

pub struct QueueInfo {
    pub layout: RingLayout,
    pub kind: QueueKind,
    pub priority: Priority,
    pub state: Region,
    pub ring: Region,
    pub notifier_list: Region,
    pub gpu_scratch: Region,
    pub gpu_context: Region,
    pub uuid: u32,
}
impl QueueInfo {
    pub fn encode(&self) -> Result<[u8; QUEUE_INFO_BYTES], Error> {
        firmware(self.state, RING_STATE_BYTES, 4)?;
        firmware(
            self.ring,
            usize::try_from(self.layout.ring_bytes()).map_err(|_| Error::Length)?,
            8,
        )?;
        firmware(self.notifier_list, NOTIFIER_LIST_BYTES, 8)?;
        firmware(self.gpu_scratch, QUEUE_SCRATCH_BYTES, 4)?;
        firmware(self.gpu_context, CONTEXT_BYTES, 1)?;
        disjoint(&[
            self.state,
            self.ring,
            self.notifier_list,
            self.gpu_scratch,
            self.gpu_context,
        ])?;
        let mut out = [0; QUEUE_INFO_BYTES];
        pointer(&mut out, 0, self.state);
        pointer(&mut out, 8, self.ring);
        pointer(&mut out, 0x10, self.notifier_list);
        pointer(&mut out, 0x18, self.gpu_scratch);
        word(&mut out, 0x2c, u32::MAX);
        out[0x30..0x4c].copy_from_slice(&self.priority.encode(self.kind));
        word(&mut out, 0x4c, u32::MAX);
        word(&mut out, 0x50, self.uuid);
        word(&mut out, 0x54, u32::MAX);
        pointer(&mut out, 0xa4, self.gpu_context);
        Ok(out)
    }
}

pub struct RunQueue {
    pub kind: QueueKind,
    pub queue: Region,
    pub layout: RingLayout,
    pub write_pointer: u32,
    pub event: Slot,
    pub is_new: bool,
}
impl RunQueue {
    pub fn encode(&self) -> Result<[u8; RUN_QUEUE_BYTES], Error> {
        firmware(self.queue, QUEUE_INFO_BYTES, 4)?;
        self.layout.check(self.write_pointer)?;
        let mut out = [0; RUN_QUEUE_BYTES];
        word(&mut out, 0, self.kind as u32);
        pointer(&mut out, 4, self.queue);
        word(&mut out, 0xc, self.write_pointer);
        word(&mut out, 0x10, self.event.number());
        out[0x14] = u8::from(self.is_new);
        Ok(out)
    }
}

pub fn gpu_context() -> [u8; CONTEXT_BYTES] {
    let mut out = [0; CONTEXT_BYTES];
    out[0] = 0xff;
    out[1] = 0xff;
    out[5] = 1;
    out[0x1e] = 0xff;
    out[0x23] = 2;
    out
}
pub fn notifier_list(own_region: Region) -> Result<[u8; NOTIFIER_LIST_BYTES], Error> {
    firmware(own_region, NOTIFIER_LIST_BYTES, 8)?;
    let mut out = [0; NOTIFIER_LIST_BYTES];
    pointer(&mut out, 8, own_region); // next = &self.list_head; prev remains null.
    Ok(out)
}
pub fn notifier(threshold: Region, generation: u32) -> Result<[u8; NOTIFIER_BYTES], Error> {
    firmware(threshold, THRESHOLD_BYTES, 8)?;
    let mut out = [0; NOTIFIER_BYTES];
    pointer(&mut out, 0, threshold);
    word(&mut out, 8, generation);
    word(&mut out, 0x10, 0x50);
    out[NOTIFIER_BUFFER_OFFSET..NOTIFIER_BUFFER_OFFSET + 8].fill(0xff);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::uat::GpuVa;
    fn region(offset: u64, size: u64) -> Region {
        Region::new(GpuVa::new(0xffffffa800000000 + offset).unwrap(), size).unwrap()
    }
    #[test]
    fn recover_channel_matches_the_compiled_device_control_layout() {
        // execution/check.py asserts these offsets on Aurora's compiled DeviceControlMsg::RecoverChannel.
        let info = region(0x123000, QUEUE_INFO_BYTES as u64);
        let packet = recover_channel(QueueKind::Compute, info, 0x1234).unwrap();
        assert_eq!(packet[0..4], 0xfu32.to_le_bytes());
        assert_eq!(packet[4..8], 2u32.to_le_bytes());
        assert_eq!(packet[8..16], 0xffffffa800123000u64.to_le_bytes());
        assert_eq!(packet[0x10..0x14], 0x1234u32.to_le_bytes());
        assert!(packet[0x14..].iter().all(|byte| *byte == 0));
        assert!(recover_channel(QueueKind::Render, region(0x123000, 8), 1).is_err());
    }
    #[test]
    fn rings_bound_indices_and_leave_one_empty_including_u32_edge() {
        assert_eq!(RingLayout::new(1), Err(Error::Length));
        let ring = RingLayout::new(256).unwrap();
        assert_eq!(ring.next(255), Ok(0));
        assert_eq!(ring.next(256), Err(Error::Index));
        assert_eq!(ring.can_push(255, 0), Ok(false));
        assert_eq!(ring.can_push(255, 1), Ok(true));
        let huge = RingLayout::new(u32::MAX).unwrap();
        assert_eq!(huge.next(u32::MAX - 1), Ok(0));
        assert_eq!(
            huge.entry_offset(u32::MAX - 1),
            Ok((u32::MAX as u64 - 1) * 8)
        );
    }
    #[test]
    fn source_notifier_defaults_and_queue_overlap_are_checked() {
        let list = region(0, NOTIFIER_LIST_BYTES as u64);
        assert_eq!(
            &notifier_list(list).unwrap()[8..16],
            &list.address().canonical().to_le_bytes()
        );
        let bytes = notifier(region(0x4000, 8), 19).unwrap();
        assert_eq!(&bytes[8..12], &19u32.to_le_bytes());
        assert_eq!(&bytes[0xa8..], &[0xff; 8]);
        let mut queue = QueueInfo {
            layout: RingLayout::new(256).unwrap(),
            kind: QueueKind::Compute,
            priority: Priority::new(2).unwrap(),
            state: region(0x8000, 0x70),
            ring: region(0xc000, 2048),
            notifier_list: list,
            gpu_scratch: region(0x10000, 0x2c18),
            gpu_context: region(0x14000, 0x40),
            uuid: 7,
        };
        let bytes = queue.encode().unwrap();
        assert_eq!(&bytes[0x30..0x38], &[0, 0, 0, 0, 2, 0, 0, 0]);
        assert_eq!(&bytes[0x48..0x4c], &1u32.to_le_bytes());
        queue.ring = queue.state;
        assert_eq!(queue.encode(), Err(Error::Length));
        queue.ring = region(0x8000, 2048);
        assert_eq!(queue.encode(), Err(Error::Overlap));
    }
}
