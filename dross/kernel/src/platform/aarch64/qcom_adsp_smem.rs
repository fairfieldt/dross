// SPDX-License-Identifier: GPL-2.0-only
//! Dedicated host0/2 typed view using the EXISTING singleton/hardware Lock3.
//! Never widens MSS Access/LockedPartition or adopts an unknown host item.
use super::*;
use crate::board::qcom_adsp_prepare::StartCustody;
use dross_abi::Error;
use qcom_audio::adsp_smp2p::{self as edge,Snapshot};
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
}
