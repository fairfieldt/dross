//! Native mandatory file provider: actual sealed claim and bounded RAM algorithm.
//! Intended child of qcom_wlfw; no caller packet/backend selector exists.
use super::super::super::qcom_rmtfs::attachment::Claim;
use alloc::sync::Arc;
use core::mem::ManuallyDrop;
use dross_abi::Error;
use qcom_rmtfs::service::Service;
use wcn3990::{file_service::{self as f,Memory,Services},qrtr::Address,Result};
pub(super) struct Files{claim:Arc<Claim>,service:ManuallyDrop<Service>}
impl Files{pub(super) fn new(claim:Arc<Claim>)->core::result::Result<Self,Error>{Ok(Self{service:ManuallyDrop::new(claim.take()?),claim})}}
// Service CPU buffers and Claim account owner remain pinned after any failure.
// There is deliberately no Drop release or successful unbind operation.
impl Services for Files{
 fn bind(&mut self,node:u32)->Result<()>{let r=self.service.bind(node);if r.is_err(){self.claim.poison()}r}
 fn receive(&mut self,local:u32,peer:Address,b:&[u8])->Result<()>{let r=self.service.receive(local,peer,b);if r.is_err(){self.claim.poison()}r}
 fn poll(&mut self,m:&mut impl Memory)->Result<Option<f::Reply>>{let r=self.service.poll(m);if r.is_err(){self.claim.poison()}r}
 fn sent(&mut self,t:f::Ticket)->Result<()>{let r=self.service.sent(t);if r.is_err(){self.claim.poison()}r}
 fn drained(&self)->bool{self.service.drained()}
 fn diagnostic(&self)->f::Diagnostic{self.service.diagnostic()}
 fn quarantine(&mut self){self.service.quarantine();self.claim.poison()}
}
