//! This processor's side of one SMP2P edge through its SMEM window: our outbound item (428 for the modem),
//! published once per remote run, and the remote's item (435), read lockless. The kernel's former
//! `qcom_mss_smem::Smp2p` over a [`Window`]. Features and the restart acknowledgement are negotiated as Linux's
//! `smp2p.c` does, ringing the doorbell (bit 14 for the modem) only when a word changed.
use crate::{
    smem::{Item, Partition},
    smp2p::{Effects, Error, ITEM_BYTES, Receiver, Result, Snapshot},
    smp2p_volatile::{Local, Remote},
    window::{self, Doorbell, Window},
};

pub struct Host {
    out: Item,
    remote_id: u16,
    remote: Option<Item>,
    epoch: u64,
    published: bool,
}

fn item_ok(window: &impl Window, item: Item, write: bool) -> Result<()> {
    if item.size != ITEM_BYTES || item.cached {
        return Err(Error::Range);
    }
    let range = item.offset..item.offset + item.size;
    if (write && !window.writable(range.clone())) || !window.readable(range) {
        return Err(Error::Range);
    }
    Ok(())
}

impl Host {
    /// `out` is our item as the kernel allocated it; `remote_id` the remote's item number.
    pub fn new(window: &impl Window, out: Item, remote_id: u16, epoch: u64) -> Result<Self> {
        item_ok(window, out, true)?;
        if epoch == 0 {
            return Err(Error::Epoch);
        }
        Ok(Self { out, remote_id, remote: None, epoch, published: false })
    }

    /// A new run of the owner taking over an edge an earlier run published (its handover: our item, the remote's
    /// if found, the epoch). The outbound item must still be the one we published.
    pub fn resume(window: &impl Window, out: Item, remote_id: u16, remote: Option<Item>, epoch: u64) -> Result<Self> {
        let mut host = Self::new(window, out, remote_id, epoch)?;
        if let Some(r) = remote {
            item_ok(window, r, false)?;
        }
        host.remote = remote;
        let pointer = window.pointer(out.offset, ITEM_BYTES, true).map_err(|_| Error::Range)?;
        // SAFETY: mapped writable for the window's life (checked); this process is the item's one host writer.
        unsafe { Local::resume_published(pointer, ITEM_BYTES, &(), epoch) }?;
        host.published = true;
        Ok(host)
    }

    /// The remote's state before our item exists: the baseline a fresh run's `Receiver` is built on, taken
    /// before the remote is reset. None when the remote never published (a first boot).
    pub fn baseline(window: &impl Window, part: Partition, remote_id: u16, epoch: u64) -> Result<Option<Snapshot>> {
        let Some(item) = window::item(window, part, remote_id).map_err(|_| Error::Uncertain)? else { return Ok(None) };
        item_ok(window, item, false)?;
        let pointer = window.pointer(item.offset, ITEM_BYTES, false).map_err(|_| Error::Range)?;
        // SAFETY: mapped readable for the window's life; the remote is the only writer.
        unsafe { Remote::new(pointer, ITEM_BYTES, &(), epoch) }?.snapshot()
    }
    pub fn out(&self) -> Item {
        self.out
    }
    pub fn remote(&self) -> Option<Item> {
        self.remote
    }
    pub fn epoch(&self) -> u64 {
        self.epoch
    }

    /// The remote's state now; None until it has allocated and published its item.
    pub fn snapshot_remote(&mut self, window: &impl Window, part: Partition) -> Result<Option<Snapshot>> {
        if self.remote.is_none() {
            let found = window::item(window, part, self.remote_id).map_err(|_| Error::Uncertain)?;
            let Some(item) = found else { return Ok(None) };
            item_ok(window, item, false)?;
            self.remote = Some(item);
        }
        let item = self.remote.ok_or(Error::State)?;
        let pointer = window.pointer(item.offset, ITEM_BYTES, false).map_err(|_| Error::Range)?;
        // SAFETY: mapped readable for the window's life; the remote is the only writer.
        unsafe { Remote::new(pointer, ITEM_BYTES, &(), self.epoch) }?.snapshot()
    }

    /// Publish our item, once per remote run, while the remote is held in reset.
    pub fn initialize(&mut self, window: &mut impl Window, doorbell: &mut impl Doorbell) -> Result<()> {
        if self.published {
            return Err(Error::State);
        }
        let pointer = window.pointer(self.out.offset, ITEM_BYTES, true).map_err(|_| Error::Range)?;
        // SAFETY: as in `resume`; the caller holds the remote in reset, so nothing reads a half-written item.
        let mut local = unsafe { Local::new(pointer, ITEM_BYTES, &(), self.epoch) }?;
        if local.publish_initial()? {
            window.barrier();
            doorbell.ring().map_err(|_| Error::Uncertain)?;
        }
        self.published = true;
        Ok(())
    }

    /// One observation: what changed on the remote's side, and our answers to it (features, the restart
    /// acknowledgement), published and rung.
    pub fn observe(
        &mut self,
        window: &mut impl Window,
        part: Partition,
        doorbell: &mut impl Doorbell,
        receiver: &mut Receiver,
    ) -> Result<Effects> {
        if !self.published {
            return Err(Error::State);
        }
        let remote = self.snapshot_remote(window, part)?;
        let flags = window.read32(self.out.offset + 16).map_err(|_| Error::Range)?;
        let effects = receiver.observe(self.epoch, remote, flags)?;
        let pointer = window.pointer(self.out.offset, ITEM_BYTES, true).map_err(|_| Error::Range)?;
        // SAFETY: as in `resume`.
        let mut local = unsafe { Local::resume_published(pointer, ITEM_BYTES, &(), self.epoch) }?;
        let mut changed = local.negotiate_features(effects.negotiated_features)?;
        if let Some(flags) = effects.ack_flags {
            changed |= local.acknowledge_restart(flags & 2 != 0)?;
        }
        if changed {
            window.barrier();
            doorbell.ring().map_err(|_| Error::Uncertain)?;
        }
        Ok(effects)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        smp2p::{INBOUND_ITEM, OUTBOUND_ITEM, outbound_image},
        window::fake::{Fake, PAIR},
    };

    struct Count(u32);
    impl Doorbell for Count {
        fn ring(&mut self) -> crate::Result<()> {
            self.0 += 1;
            Ok(())
        }
    }
    const OUT: usize = PAIR + 48;
    const IN: usize = OUT + 344 + 16;

    fn remote_image(bits: u32, flags: u32) -> [u8; ITEM_BYTES] {
        let mut b = outbound_image();
        b[8..12].copy_from_slice(&1u32.to_le_bytes());
        b[16..20].copy_from_slice(&flags.to_le_bytes());
        b[20..36].fill(0);
        b[20..32].copy_from_slice(b"slave-kernel");
        b[36..40].copy_from_slice(&bits.to_le_bytes());
        b
    }

    #[test]
    fn publishes_once_then_qualifies_a_fresh_ready_and_acknowledges_restart() {
        let mut f = Fake::new();
        f.remote_item(PAIR + 32, OUTBOUND_ITEM, ITEM_BYTES);
        let mut w = f.window();
        let part = window::partition(&w, 1).unwrap().unwrap();
        let out = window::item(&w, part, OUTBOUND_ITEM).unwrap().unwrap();
        assert_eq!(out.offset, OUT);
        let mut bell = Count(0);
        let mut host = Host::new(&w, out, INBOUND_ITEM, 7).unwrap();
        // SAFETY: the remote has not published: an absent baseline, as before a first boot.
        let mut receiver = unsafe { Receiver::before_boot(7, None) }.unwrap();
        assert_eq!(host.observe(&mut w, part, &mut bell, &mut receiver), Err(Error::State));
        host.initialize(&mut w, &mut bell).unwrap();
        assert_eq!(bell.0, 1);
        assert_eq!(host.initialize(&mut w, &mut bell), Err(Error::State));
        assert_eq!(host.snapshot_remote(&w, part).unwrap(), None);
        f.remote_item(OUT + 344, INBOUND_ITEM, ITEM_BYTES);
        f.bytes(IN, &remote_image(2, 0));
        let e = host.observe(&mut w, part, &mut bell, &mut receiver).unwrap();
        assert!(e.qualified && e.rising == 2);
        assert!(receiver.qualified_ready());
        let rung = bell.0;
        // The modem starts a restart (flag bit 0): we acknowledge with our bit 1, once.
        f.bytes(IN, &remote_image(2, 1));
        let e = host.observe(&mut w, part, &mut bell, &mut receiver).unwrap();
        assert!(e.restart);
        assert_eq!(bell.0, rung, "a restart after ready is reported, not acknowledged into a running session");
    }

    #[test]
    fn resume_requires_our_published_item() {
        let mut f = Fake::new();
        f.remote_item(PAIR + 32, OUTBOUND_ITEM, ITEM_BYTES);
        let mut w = f.window();
        let part = window::partition(&w, 1).unwrap().unwrap();
        let out = window::item(&w, part, OUTBOUND_ITEM).unwrap().unwrap();
        assert!(Host::resume(&w, out, INBOUND_ITEM, None, 7).is_err(), "never published");
        let mut host = Host::new(&w, out, INBOUND_ITEM, 7).unwrap();
        host.initialize(&mut w, &mut Count(0)).unwrap();
        let again = Host::resume(&w, out, INBOUND_ITEM, None, 7).unwrap();
        assert_eq!(again.out(), out);
        assert!(Host::resume(&w, out, INBOUND_ITEM, None, 0).is_err());
    }
}
