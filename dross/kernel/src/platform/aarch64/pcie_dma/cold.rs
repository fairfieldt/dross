// SPDX-License-Identifier: GPL-2.0-or-later
//! COLD_DENY_ONLY_V1 policy. Distinct native factory; no Domain or BAR control.
use super::*;

impl<B: Backend> Access<'_, B> {
    // Separate closed value/address whitelist. Never expands legacy CREATE.
    fn cold_store(&mut self, context:&ColdContext, offset: u16, value: u32) -> Result<(), Error> {
        if !((offset >= 0x1000 && offset < 0x1040 && offset % 4 == 0 && value == 0)
            || (offset == 0xc00 && value == 0xffff)
            || (offset == 0x80 && (0x100..0x110).contains(&value))) {
            return Err(Error::AccessDenied);
        }
        if context.owner!=self.lease.owner||context.epoch!=self.lease.epoch||context.deadline!=self.until{return Err(Error::AccessDenied)}
        self.cold_live()?;
        let before = self.fixed()?;
        // Protection/error policy may change after the initial snapshot.
        for (o, mask) in [(0x200,u32::MAX),(0x208,u32::MAX),(0x104,u32::MAX),(0x100,1<<31)] {
            self.expect(Register::Dart(o),0,mask,Error::Busy)?;
        }
        self.cold_live()?;
        self.io.barrier();
        self.trace.attempted();
        let watermark = match self.io.cold_store(context,Register::Dart(offset),value,self.last) {
            Ok(watermark) => watermark,
            Err(error) => {
                self.trace.fail(Rule::Write,Some(Register::Dart(offset)),value as u64,u32::MAX as u64,0,false);
                return Err(error);
            }
        };
        self.cold_merge_watermark(watermark)?;
        self.cold_live()?;
        if before != self.fixed()? { return Err(Error::Busy); }
        Ok(())
    }
    /// Merge the native hook's latest checked sample before another access.
    /// This is clock history, not an extension of the original deadline.
    fn cold_merge_watermark(&mut self, watermark: u64) -> Result<(), Error> {
        if watermark < self.last || watermark >= self.until {
            self.trace.fail(Rule::Clock,None,self.until,u64::MAX,watermark,true);
            return Err(Error::TimedOut);
        }
        self.last = watermark;
        Ok(())
    }
    fn cold_live(&mut self) -> Result<(), Error> {
        if self.io.cold_blocked() { return Err(Error::AccessDenied); }
        self.tick()
    }
    fn cold_flush(&mut self, context:&ColdContext, sid: u16) -> Result<(), Error> {
        if sid >= 16 { return Err(Error::AccessDenied); }
        self.cold_store(context,0x80,0x100 | u32::from(sid))?;
        for _ in 0..1024 {
            self.cold_live()?;
            let command = self.read(Register::Dart(0x80))?;
            if command & (1<<31) == 0 {
                self.io.barrier();
                return self.cold_live();
            }
        }
        Err(Error::TimedOut)
    }
}
impl Snapshot {
    fn denied(&self, old: &Self) -> bool {
        self.config == old.config && self.routes == old.routes
            && self.enables.as_slice() == [0xffff]
            && self.tcr.len() == 16 && self.tcr.iter().all(|v| *v == 0)
            && self.ttbr.len() == 16 && self.ttbr.iter().all(|v| *v == 0)
    }
}
impl<B: Backend> Engine<B> {
    pub fn claim_cold_deny_only_v1(&mut self, lease: &Lease, deadline: u64, not_before:u64) -> Result<(), Error> {
        if self.phase != Phase::Fresh { return Err(Error::Busy); }
        if lease.owner == 0 || lease.epoch != 1 || !lease.live() { return Err(Error::AccessDenied); }
        self.trace.begin(Stage::Claim);
        self.owner = lease.owner;
        self.epoch = lease.epoch;
        self.phase = Phase::Preparing;
        let now = self.backend.now();
        // The original caller budget is never renewed, including on closure.
        self.cold = Some((now,deadline));
        let result = (|| {
            if now < not_before { self.trace.fail(Rule::Clock,None,not_before,u64::MAX,now,true);return Err(Error::TimedOut); }
            if deadline <= now || deadline - now > LIMIT_NS { return Err(Error::TimedOut); }
            if self.profile != J413 { return Err(Error::NotSupported); }
            let geometry = self.profile.geometry()?;
            let metadata = self.backend.metadata(METADATA_BYTES)?;
            self.state = Some(State { published:false, tables:Vec::new(), mappings:Vec::new(), baseline:None, metadata:Some(metadata), bytes:0 });
            let state = self.state.as_mut().unwrap();
            let mut a = Access { io:&mut self.backend, lease, last:now, until:deadline, closing_ok:false, cold_only:true,held:None, trace:&mut self.trace };
            a.cold_live()?;
            config::discover(&mut a)?;
            let baseline = Snapshot::read(&mut a,self.profile,geometry)?;
            if !baseline.inactive() { return Err(Error::Busy); }
            state.baseline = Some(baseline);
            let context=ColdContext{owner:lease.owner,epoch:lease.epoch,deadline,routes:state.baseline.as_ref().unwrap().routes};
            a.cold_live()?;
            let watermark = a.io.cold_prepare(&context,a.last)?;
            a.cold_merge_watermark(watermark)?;
            a.cold_live()?;
            // T8110 blocked domain is TCR0, independent of TTBR contents.
            // Retain the metadata/baseline before any uncertain store. No root
            // is allocated/published; all initial invalid TTBR0 are preserved.
            state.published = true;
            a.trace.stage(Stage::Install);
            for sid in 0..16 {
                let offset = 0x1000 + sid*4;
                a.cold_store(&context,offset,0)?;
                a.expect(Register::Dart(offset),0,u32::MAX,Error::Busy)?;
                a.cold_flush(&context,sid)?;
            }
            // All sixteen TCRs are blocked and flushed BEFORE any enable.
            let blocked = Snapshot::read(&mut a,self.profile,geometry)?;
            let old = state.baseline.as_ref().unwrap();
            if blocked.config != old.config || blocked.routes != old.routes
                || blocked.enables != old.enables || blocked.ttbr != old.ttbr
                || blocked.tcr.iter().any(|v| *v != 0) { return Err(Error::Busy); }
            a.cold_store(&context,0xc00,0xffff)?;
            a.expect(Register::Dart(0xc00),0xffff,u32::MAX,Error::Busy)?;
            for sid in 0..16 { a.cold_flush(&context,sid)?; }
            let after = Snapshot::read(&mut a,self.profile,geometry)?;
            a.trace.stage(Stage::Owned);
            if !after.denied(old) { return Err(Error::Busy); }
            self.cold_after = Some(after);
            let watermark = a.io.cold_finish(&context,a.last)?;
            a.cold_merge_watermark(watermark)?;
            a.cold_live()?;
            self.cold = Some((a.last,deadline));
            Ok(())
        })();
        if result.is_err() || !lease.live() || self.backend.cold_blocked() {
            self.trace.returned();
            self.seal(lease);
            // Cold charges remain in custody even after an early refusal.
            if let Some(state) = &mut self.state { state.published = true; }
            return result.and(Err(Error::AccessDenied));
        }
        self.phase = Phase::DenyOnly;
        Ok(())
    }
    /// One fixed continuation of the original owner and budget. Any failed
    /// attempt seals custody; no restoration, teardown or second attempt.
    pub fn qualify_cold_topology(&mut self, lease:&Lease, floor:u64)->Result<u64,Error>{
        self.authorize(lease)?;
        let result=(||{
            if self.phase!=Phase::DenyOnly { return Err(Error::AccessDenied); }
            let (last,deadline)=self.cold.ok_or(Error::AccessDenied)?;
            let context=ColdContext{owner:lease.owner,epoch:lease.epoch,deadline,
                routes:self.state.as_ref().and_then(|s|s.baseline.as_ref()).ok_or(Error::AccessDenied)?.routes};
            let mut a=Access{io:&mut self.backend,lease,last:last.max(floor),until:deadline,
                closing_ok:false,cold_only:true,held:None,trace:&mut self.trace};
            a.cold_live()?;
            let geometry=self.profile.geometry()?;
            let baseline=self.state.as_ref().and_then(|s|s.baseline.as_ref()).ok_or(Error::AccessDenied)?;
            let before=Snapshot::read(&mut a,self.profile,geometry)?;
            if !before.denied(baseline) { return Err(Error::Busy); }
            let (evidence,watermark)=a.io.cold_topology(&context,a.last)?;
            // Retain the observed inventory even when the return clock fails.
            self.cold_topology=Some(evidence);
            a.cold_merge_watermark(watermark)?;
            a.cold_live()?;
            let after=Snapshot::read(&mut a,self.profile,geometry)?;
            if !after.denied(baseline) { return Err(Error::Busy); }
            self.cold=Some((a.last,deadline));
            Ok(a.last)
        })();
        if result.is_err() || !lease.live() || self.backend.cold_blocked(){
            self.seal(lease);
            return result.and(Err(Error::AccessDenied));
        }
        self.phase=Phase::TopologyQualified;
        result
    }
    /// Endpoint-local core sequence only, under the original owner/deadline.
    /// Architectural premise: these core operations do not bypass the retained
    /// upstream isolation. This is not an all-requester or physical-stop proof.
    pub fn qualify_cold_passive1(&mut self,lease:&Lease,floor:u64)->Result<u64,Error>{
        self.authorize(lease)?;
        let result=(||{
            if self.phase!=Phase::TopologyQualified { return Err(Error::AccessDenied); }
            let (last,deadline)=self.cold.ok_or(Error::AccessDenied)?;
            let baseline=self.state.as_ref().and_then(|s|s.baseline.as_ref()).ok_or(Error::AccessDenied)?;
            let context=ColdContext{owner:lease.owner,epoch:lease.epoch,deadline,routes:baseline.routes};
            let mut a=Access{io:&mut self.backend,lease,last:last.max(floor),until:deadline,
                closing_ok:false,cold_only:true,held:None,trace:&mut self.trace};
            a.cold_live()?;
            let geometry=self.profile.geometry()?;
            let before=Snapshot::read(&mut a,self.profile,geometry)?;
            if !before.denied(baseline) {return Err(Error::Busy)}
            let (evidence,watermark)=a.io.cold_passive1(&context,a.last)?;
            self.cold_passive1=Some(evidence);
            a.cold_merge_watermark(watermark)?;
            a.cold_live()?;
            let after=Snapshot::read(&mut a,self.profile,geometry)?;
            if !after.denied(baseline){return Err(Error::Busy)}
            self.cold=Some((a.last,deadline));
            Ok(a.last)
        })();
        if result.is_err()||!lease.live()||self.backend.cold_blocked(){
            self.seal(lease);
            return result.and(Err(Error::AccessDenied));
        }
        self.phase=Phase::Passive1;
        result
    }
    pub fn cold_passive_word(&self,index:u64)->Result<u64,Error>{
        self.cold_passive1.as_ref().ok_or(Error::NotFound)?.word(index)
    }
    pub fn cold_topology_word(&self,index:u64)->Result<u64,Error>{
        self.cold_topology.as_ref().ok_or(Error::NotFound)?.word(index)
    }
    /// Cached evidence only: no clock, MMIO, arming or validity promotion.
    pub fn cold_info(&self,index:u64)->Result<u64,Error>{
        use dross_abi::pcie_cold_deny as abi;
        match index {
            0=>Ok(abi::VERSION),1=>Ok(abi::SCOPE),2=>Ok(self.epoch),
            3=>Ok(self.cold.map_or(0,|v|v.1)),
            4=>Ok(match self.phase{Phase::Fresh=>abi::PHASE_FRESH,Phase::Preparing=>abi::PHASE_PREPARING,Phase::DenyOnly=>abi::PHASE_DENY_ONLY,Phase::TopologyQualified=>abi::PHASE_TOPOLOGY_QUALIFIED,Phase::Passive1=>abi::PHASE_PASSIVE1,_=>abi::PHASE_CLOSED}),
            5=>Ok(self.trace.attempts as u64),
            8=>Ok(self.cold.map_or(0,|v|v.0)),
            6|7=>Ok(self.cold_snapshot(index-6).map_or(0,|s|s.config.words.len()+12+64+s.enables.len()+s.tcr.len()+s.ttbr.len())as u64),
            _=>Err(Error::InvalidArgs),
        }
    }
    fn cold_snapshot(&self,which:u64)->Option<&Snapshot>{match which{0=>self.state.as_ref()?.baseline.as_ref(),1=>self.cold_after.as_ref(),_=>None}}
    pub fn cold_word(&self,which:u64,index:u64)->Result<u64,Error>{
        let s=self.cold_snapshot(which).ok_or(Error::NotFound)?;
        let mut i=usize::try_from(index).map_err(|_|Error::OutOfRange)?;
        let (key,value)=if let Some(w)=s.config.words.get(i){(0x10000000|((w.rid as u32)<<12)|w.offset as u32,w.value)}else{
            i=i.checked_sub(s.config.words.len()).ok_or(Error::OutOfRange)?;
            if i<12 { (if i<9{0x20000000|SNAPSHOT_DART[i]as u32}else{0x30000000|[0x124,0x128,0x168][i-9]},s.fixed[i]) }else if i<76 {(0x30000000|0x828+(i-12)as u32*4,s.routes[i-12])}else{
                i-=76;
                let mut found=None;
                for (base,values) in [(0xc00,&s.enables),(0x1000,&s.tcr),(0x1400,&s.ttbr)]{
                    if let Some(v)=values.get(i){found=Some((0x20000000|base+i as u32*4,*v));break}
                    i=i.checked_sub(values.len()).ok_or(Error::OutOfRange)?;
                }
                found.ok_or(Error::OutOfRange)?
            }
        };
        Ok(((key as u64)<<32)|value as u64)
    }
    /// A software validity check, never a reset/drain or physical-stop receipt.
    pub fn check_cold_deny_only_v1(&mut self, lease: &Lease) -> Result<(), Error> {
        self.authorize(lease)?;
        if !matches!(self.phase,Phase::DenyOnly|Phase::TopologyQualified|Phase::Passive1) { return Err(Error::AccessDenied); }
        let (last,deadline) = self.cold.ok_or(Error::AccessDenied)?;
        let now = self.backend.now();
        if now < last || now >= deadline || self.backend.cold_blocked() {
            self.seal(lease);
            return Err(Error::TimedOut);
        }
        self.cold = Some((now,deadline));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cold_closed_store_whitelist_refuses_addresses_values_and_stream_selectors() {
        let (_,device,account,lease)=crate::tests::make();
        let mut cpu=crate::tests::cpu_for(device.clone(),account);
        let mut trace=Trace::new();
        let mut a=Access::new(&mut cpu,&lease,false,&mut trace).unwrap();
        let context=ColdContext{owner:lease.owner,epoch:lease.epoch,deadline:a.until,routes:[0;64]};
        for (offset,value) in [(0xc20,1),(0x1400,1),(0x104,0),(0x1000,1),(0x1004,2),(0x103c,0x80),(0x1040,0),(0xc00,1),(0xc00,u32::MAX),(0x80,0),(0x80,0x110),(0x81,0x100),(0x1001,0)] {
            assert_eq!(a.cold_store(&context,offset,value),Err(Error::AccessDenied));
        }
        assert_eq!(a.cold_flush(&context,16),Err(Error::AccessDenied));
        assert_eq!(crate::tests::io_counts(&device),(0,0));
    }
}
