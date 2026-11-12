// SPDX-License-Identifier: GPL-2.0-only
//! Dedicated host0/2 typed view using the EXISTING singleton/hardware Lock3.
//! Never widens MSS Access/LockedPartition or adopts an unknown host item.
use super::*;
use crate::board::qcom_adsp_prepare::StartCustody;
use dross_abi::Error;
use qcom_audio::{adsp_glink as glink,adsp_smp2p::{self as edge,Snapshot}};
pub(crate) struct Session { mapping:Arc<Mapping>, host:Item, remote:Option<Item>, out_flags:u32, out_word:u32 }
fn error(_:wlan::Error)->Error{Error::InvalidArgs}
fn with_metadata<T>(mapping:&Arc<Mapping>,custody:&StartCustody,f:impl FnOnce(&[u8],&[core::ops::Range<usize>],wcn3990::smem::Partition)->Result<T,Error>)->Result<T,Error>{
    custody.verify()?;
    let lock=Lock::take(mapping.clone()).map_err(|_|Error::Busy)?;
    let released=lock.released.clone();
    let result=(||{
        let mut access=AdspReadOnly{mapping:mapping.clone(),verify:&||custody.verify_mapping_window()};
        let (data,valid,part)=super::super::qcom_adsp_inventory_model::partition_snapshot(&mut access)?;
        // This exact metadata was physically qualified; still derive all
        // offsets from the current locked TOC and refuse changed geometry.
        if part.offset!=0x1af000 || part.size!=0x30000 || part.cacheline!=32 || !matches!((part.host0,part.host1),(0,2)|(2,0)){return Err(Error::NotSupported)}
        f(&data,&valid,part)
    })();
    drop(lock);
    if !released.load(Ordering::Acquire){return Err(Error::Busy)}
    custody.verify()?;
    result
}
fn write_word(mapping:&Mapping,at:usize,value:u32)->Result<(),Error>{
    if !LOCAL_LOCK.load(Ordering::Acquire)||lock_read()!=1||at&3!=0||!(0x1af000..0x1df000).contains(&at){return Err(Error::AccessDenied)}
    unsafe{((mapping.base+at as u64)as *mut u32).write_volatile(value.to_le())};Ok(())
}
impl Session {
    pub(crate) fn create(mapping:&crate::paging::adsp::Smem,custody:&StartCustody)->Result<Self,Error>{
        custody.verify()?;
        let mapping=Arc::new(Mapping{base:mapping.base()});
        let (host,remote)=with_metadata(&mapping,custody,|data,valid,part|{
            if part.item_sparse(data,valid,edge::OUTBOUND_ITEM).map_err(error)?.is_some(){return Err(Error::Busy)}
            let plan=part.plan_allocation_sparse(data,valid,edge::OUTBOUND_ITEM,edge::ITEM_BYTES).map_err(error)?;
            let remote=part.item_sparse(data,valid,edge::INBOUND_ITEM).map_err(error)?;
            if remote.is_some_and(|r|r.cached||r.size<edge::ITEM_BYTES){return Err(Error::NotSupported)}
            let image=edge::outbound_image();
            // No version/public frontier until all payload and allocation
            // metadata is visible. The 4B allocation padding is zero too.
            for at in (plan.data.start..plan.data.end).step_by(4){
                custody.verify_mapping_window()?;
                let offset=at-plan.data.start;
                let value=if offset==4{0}else{image.get(offset..offset+4).map(|b|u32::from_le_bytes(b.try_into().unwrap())).unwrap_or(0)};
                write_word(&mapping,at,value)?;
            }
            barrier();
            write_word(&mapping,plan.data.start+4,u32::from_le_bytes(image[4..8].try_into().unwrap()))?;
            for (n,b) in plan.header.chunks_exact(4).enumerate(){write_word(&mapping,plan.header_offset+n*4,u32::from_le_bytes(b.try_into().unwrap()))?;}
            barrier();
            if mapping.read(plan.publish_offset).map_err(error)?!=plan.old_free{return Err(Error::Busy)}
            write_word(&mapping,plan.publish_offset,plan.new_free)?;barrier();
            if mapping.read(plan.publish_offset).map_err(error)?!=plan.new_free{return Err(Error::Busy)}
            Ok((Item{offset:plan.data.start,size:edge::ITEM_BYTES,cached:false},remote))
        })?;
        let session=Self{mapping,host,remote,out_flags:0,out_word:edge::OUTBOUND_WORD};
        session.kick(custody)?;
        Ok(session)
    }
    fn kick(&self,custody:&StartCustody)->Result<(),Error>{
        custody.verify()?;barrier();
        let ipc=crate::mem::map_mmio(0x17990000,4096)+12;
        dross_abi::io::write32(ipc,edge::IPC_MASK);dross_abi::io::write32(ipc,0);barrier();custody.verify()
    }
    fn lookup(&mut self,custody:&StartCustody)->Result<(),Error>{
        if self.remote.is_some(){return Ok(())}
        self.remote=with_metadata(&self.mapping,custody,|data,valid,part|{
            let host=part.item_sparse(data,valid,edge::OUTBOUND_ITEM).map_err(error)?.ok_or(Error::Busy)?;
            if host!=self.host{return Err(Error::Busy)}
            let item=part.item_sparse(data,valid,edge::INBOUND_ITEM).map_err(error)?;
            // Linux qcom_smp2p reads the peer item without a size check; the peer may
            // round its allocation up, so accept any item that holds 16 entries.
            if item.is_some_and(|r|r.cached||r.size<edge::ITEM_BYTES){return Err(Error::NotSupported)}
            Ok(item)
        })?;Ok(())
    }
    /// Only a retained parser-validated peer item view is copied; no lock is
    /// held across Auth or publication. The header is sampled around the copy.
    pub(crate) fn snapshot(&mut self,custody:&StartCustody)->Result<Option<Snapshot>,Error>{
        custody.verify()?;self.lookup(custody)?;
        let Some(item)=self.remote else{return Ok(None)};
        for _ in 0..4 {
            let mut before=[0u32;5];
            for (n,w) in before.iter_mut().enumerate(){*w=self.mapping.read(item.offset+n*4).map_err(error)?;}
            barrier();
            if before[1]&255==0{return Ok(None)}
            let count=(before[3]>>16) as usize;
            if count>16{return Err(Error::InvalidArgs)}
            let mut bytes=[0u8;edge::ITEM_BYTES];
            for (n,w) in before.iter().enumerate(){bytes[n*4..n*4+4].copy_from_slice(&w.to_le_bytes());}
            for n in 5..5+count*5{bytes[n*4..n*4+4].copy_from_slice(&self.mapping.read(item.offset+n*4).map_err(error)?.to_le_bytes());}
            barrier();
            let mut after=[0u32;5];
            for (n,w) in after.iter_mut().enumerate(){*w=self.mapping.read(item.offset+n*4).map_err(error)?;}
            if before==after{custody.verify()?;return Snapshot::parse(&bytes).map_err(|_|Error::InvalidArgs)}
        }
        Err(Error::Busy)
    }

    pub(crate) fn flags(&self)->u32{self.out_flags}
    /// Narrow the outbound features to the peer's once it has published
    /// (Linux qcom_smp2p_negotiate), then kick so the peer sees equal words.
    pub(crate) fn negotiate(&mut self,custody:&StartCustody,peer:&Snapshot)->Result<(),Error>{
        let Some(word)=edge::negotiated_word(self.out_word,peer) else{return Ok(())};
        custody.verify()?;
        // Exclusively owned new host429 data: version stays 1, only features change.
        unsafe{((self.mapping.base+self.host.offset as u64+4)as *mut u32).write_volatile(word.to_le())};
        barrier();self.out_word=word;
        crate::println!("qcom-adsp-start: peer443 features {:#x}; host429 narrowed to {:#x}",peer.features,word>>8);
        self.kick(custody)
    }
    pub(crate) fn acknowledge(&mut self,custody:&StartCustody,flags:u32)->Result<(),Error>{
        custody.verify()?;
        if flags&!2!=0{return Err(Error::InvalidArgs)}
        // This is exclusively owned new host429 data, not allocator metadata.
        unsafe{((self.mapping.base+self.host.offset as u64+16)as *mut u32).write_volatile(flags.to_le())};
        barrier();self.out_flags=flags;self.kick(custody)
    }
    /// One host item in the APPS-ADSP partition, allocated as Linux
    /// qcom_smem_alloc does (header, release barrier, then the free pointer),
    /// or the existing item of the same size (Linux treats -EEXIST as success).
    /// `zero` clears the payload before it is published.
    fn allocate(&self,custody:&StartCustody,id:u16,bytes:usize,zero:bool)->Result<(Item,bool),Error>{
        with_metadata(&self.mapping,custody,|data,valid,part|{
            if let Some(item)=part.item_sparse(data,valid,id).map_err(error)?{
                if item.cached||item.size!=bytes{return Err(Error::NotSupported)}
                return Ok((item,true));
            }
            let plan=part.plan_allocation_sparse(data,valid,id,bytes).map_err(error)?;
            if zero{
                for at in (plan.data.start..plan.data.end).step_by(4){write_word(&self.mapping,at,0)?;}
                barrier();
            }
            for (n,b) in plan.header.chunks_exact(4).enumerate(){write_word(&self.mapping,plan.header_offset+n*4,u32::from_le_bytes(b.try_into().unwrap()))?;}
            barrier();
            if self.mapping.read(plan.publish_offset).map_err(error)?!=plan.old_free{return Err(Error::Busy)}
            write_word(&self.mapping,plan.publish_offset,plan.new_free)?;barrier();
            if self.mapping.read(plan.publish_offset).map_err(error)?!=plan.new_free{return Err(Error::Busy)}
            Ok((Item{offset:plan.data.start,size:bytes,cached:false},false))
        })
    }
    /// Linux qcom_glink_smem_register and R11 glink_smem_native_probe: the
    /// 32-byte descriptor (478) and the 16 KiB TX FIFO (479). The descriptor
    /// is zeroed before it is published; Linux leaves the FIFO as found.
    pub(crate) fn glink_attach(&mut self,custody:&StartCustody)->Result<Glink,Error>{
        let (descriptor,a)=self.allocate(custody,glink::DESCRIPTOR_ITEM,glink::DESCRIPTOR_BYTES,true)?;
        let (tx,b)=self.allocate(custody,glink::TX_ITEM,glink::TX_BYTES,false)?;
        custody.verify()?;
        Ok(Glink{mapping:self.mapping.clone(),descriptor,tx,rx:None,existing:a||b})
    }
    /// The ADSP's FIFO 480 once it has allocated it. R11 get_rx_fifo accepts
    /// a cached or an uncached item; the edge checks size and alignment.
    pub(crate) fn glink_rx(&mut self,custody:&StartCustody,edge:&mut Glink)->Result<Option<Item>,Error>{
        if edge.rx.is_some(){return Ok(edge.rx)}
        let item=with_metadata(&self.mapping,custody,|data,valid,part|part.item_sparse(data,valid,glink::RX_ITEM).map_err(error))?;
        edge.rx=item;
        Ok(item)
    }
}
/// The LPASS GLINK edge's SMEM window. Reads: the descriptor and both FIFOs.
/// Writes: the host TX head and RX tail words and the TX FIFO. No SMEM lock is
/// held for these, as in Linux qcom_glink_smem.
pub(crate) struct Glink{mapping:Arc<Mapping>,pub(crate) descriptor:Item,pub(crate) tx:Item,rx:Option<Item>,pub(crate) existing:bool}
fn inside(item:Item,offset:usize)->bool{offset>=item.offset&&offset+4<=item.offset+item.size}
impl glink::Shared for Glink{
    fn read32(&mut self,offset:usize)->qcom_audio::Result<u32>{
        if offset&3!=0||!(inside(self.descriptor,offset)||inside(self.tx,offset)||self.rx.is_some_and(|r|inside(r,offset))){return Err(qcom_audio::Error::Invalid)}
        self.mapping.read(offset).map_err(|_|qcom_audio::Error::Invalid)
    }
    fn write32(&mut self,offset:usize,value:u32)->qcom_audio::Result<()>{
        let host=offset==self.descriptor.offset+4||offset==self.descriptor.offset+8;
        if offset&3!=0||!(host||inside(self.tx,offset)){return Err(qcom_audio::Error::Invalid)}
        // SAFETY: inside this edge's own host items in the admitted NC SMEM mapping.
        unsafe{((self.mapping.base+offset as u64)as *mut u32).write_volatile(value.to_le())};
        Ok(())
    }
    fn barrier(&mut self){barrier()}
    fn kick(&mut self)->qcom_audio::Result<()>{
        barrier();
        let ipc=crate::mem::map_mmio(0x17990000,4096)+12;
        dross_abi::io::write32(ipc,glink::IPC_MASK);dross_abi::io::write32(ipc,0);barrier();
        Ok(())
    }
}
