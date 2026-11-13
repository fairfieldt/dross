//! Host execution only; kernel mappings/hardware locks are modeled RAM here.
use std::{cell::RefCell, fs, path::PathBuf, rc::Rc};
use wcn3990::{Result, glink_edge::Descriptor, smem::Partition, smem_owner::*};
struct Memory(Rc<RefCell<Vec<u8>>>);
unsafe impl LockedMemory for Memory {
    fn read32(&mut self, at: usize) -> Result<u32> {
        Ok(u32::from_le_bytes(self.0.borrow()[at..at + 4].try_into().unwrap()))
    }
    fn write32(&mut self, at: usize, value: u32) -> Result<()> {
        self.0.borrow_mut()[at..at + 4].copy_from_slice(&value.to_le_bytes());
        Ok(())
    }
    fn release_barrier(&mut self) {}
}
fn main() {
    let out = PathBuf::from(std::env::args().nth(1).expect("output directory"));
    fs::create_dir_all(&out).unwrap();
    let data = Rc::new(RefCell::new(vec![0; 0x200000]));
    let p = 0xb9000;
    let size = 0x7c000u32;
    {
        let mut b = data.borrow_mut();
        b[p..p + 4].copy_from_slice(b"$PRT");
        b[p + 6..p + 8].copy_from_slice(&1u16.to_le_bytes());
        b[p + 8..p + 12].copy_from_slice(&size.to_le_bytes());
        b[p + 12..p + 16].copy_from_slice(&32u32.to_le_bytes());
        b[p + 16..p + 20].copy_from_slice(&size.to_le_bytes());
    }
    let part = Partition { offset: p, size: size as usize, host0: 0, host1: 1, cacheline: 32 };
    let mut first =
        unsafe { LockedPartition::new(Memory(data.clone()), (), part, Epoch::mss_preparation(7).unwrap()) }.unwrap();
    first.ensure(HostItem::Smp2p428).unwrap();
    let mut payloads = first.finish().unwrap();
    let mut second =
        unsafe { LockedPartition::new(Memory(data.clone()), (), part, Epoch::authenticated_glink(7).unwrap()) }
            .unwrap();
    second.ensure(HostItem::GlinkDescriptor478).unwrap();
    second.ensure(HostItem::GlinkTx479).unwrap();
    payloads.extend(second.finish().unwrap());
    let b = data.borrow();
    let mut metadata = b[p..p + 32].to_vec();
    let mut records = Vec::new();
    for item in payloads {
        metadata.extend_from_slice(&b[item.offset() - 16..item.offset()]);
        for value in [item.kind().id() as u32, item.offset() as u32, item.bytes() as u32] {
            records.extend_from_slice(&value.to_le_bytes());
        }
    }
    fs::write(out.join("rust-allocator-metadata.bin"), metadata).unwrap();
    fs::write(out.join("rust-payload-records.bin"), records).unwrap();
    drop(b);
    let mut words = [128u32, 24, 32, 40, 0x11111111, 0x22222222, 0x33333333, 0x44444444];
    let pointer = words.as_mut_ptr();
    let epoch = unsafe { Epoch::authenticated_glink(7) }.unwrap();
    let mut edge = unsafe { Descriptor::new(pointer.cast(), 32, &words, &epoch) }.unwrap();
    edge.activate().unwrap();
    edge.publish_tx_head(8).unwrap();
    edge.publish_rx_tail(8).unwrap();
    drop(edge);
    fs::write(out.join("rust-glink-descriptor.bin"), words.into_iter().flat_map(u32::to_le_bytes).collect::<Vec<_>>())
        .unwrap();
}
