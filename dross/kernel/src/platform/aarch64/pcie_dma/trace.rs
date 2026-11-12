// SPDX-License-Identifier: GPL-2.0-or-later
//! Fixed cached refusal evidence. No reads, allocation or admission policy.
use super::{core::Register,config::Manifest};
#[derive(Clone,Copy,Debug,PartialEq,Eq)]pub enum Stage{None,Owner,Claim,Map,Discovery,ConfigFirst,Parameters,Protection,Routes,Streams,ConfigRepeat,Inactive,Install,Owned,Seal}
#[derive(Clone,Copy,Debug,PartialEq,Eq)]pub enum Rule{Equal,Masked,NotAllOnes,Manifest,Length,Clock,Read,Write,Returned,Unavailable,Phase}
#[derive(Clone,Copy,Debug,PartialEq,Eq)]pub struct Refusal{pub stage:Stage,pub snapshot:u16,pub rule:Rule,pub register:Option<Register>,pub expected:u64,pub mask:u64,pub observed:u64,pub values:bool,pub stores:u32}
#[derive(Clone,Copy,Debug)]pub struct Trace{pub stage:Stage,pub snapshots:u16,pub attempts:u32,pub first:Option<Refusal>,last:Option<(Register,u32)>}
impl Trace{
 pub const fn new()->Self{Self{stage:Stage::None,snapshots:0,attempts:0,first:None,last:None}}
 pub fn begin(&mut self,stage:Stage){if self.first.is_none(){*self=Self::new();self.stage=stage}}
 pub fn stage(&mut self,stage:Stage){if self.first.is_none(){self.stage=stage}}
 pub fn snapshot(&mut self){self.snapshots=self.snapshots.saturating_add(1)}
 pub fn observe(&mut self,r:Register,v:u32){if self.first.is_none(){self.last=Some((r,v))}}
 pub fn fail(&mut self,rule:Rule,r:Option<Register>,expected:u64,mask:u64,observed:u64,values:bool){
  if self.first.is_none(){self.first=Some(Refusal{stage:self.stage,snapshot:self.snapshots,rule,register:r,expected,mask,observed,values,stores:self.attempts})}
 }
 pub fn returned(&mut self){let r=self.last.map(|p|p.0);self.fail(Rule::Returned,r,0,0,0,false)}
 pub fn attempted(&mut self){self.attempts=self.attempts.saturating_add(1)}
 pub fn manifests(&mut self,a:&Manifest,b:&Manifest){
  for (old,new)in a.words.iter().zip(&b.words){if old!=new{
   if old.rid==new.rid&&old.offset==new.offset{self.fail(Rule::Manifest,Some(Register::Config(old.rid,old.offset)),old.value as u64,u32::MAX as u64,new.value as u64,true)}else{self.fail(Rule::Manifest,None,((old.rid as u64)<<16)|old.offset as u64,u32::MAX as u64,((new.rid as u64)<<16)|new.offset as u64,true)}return;
  }}
  self.fail(Rule::Length,None,a.words.len()as u64,u64::MAX,b.words.len()as u64,true)
 }
 pub fn unavailable()->Self{let mut t=Self::new();t.stage(Stage::Owner);t.fail(Rule::Unavailable,None,0,0,0,false);t}
 pub fn owner()->Self{let mut t=Self::new();t.stage(Stage::Owner);t.returned();t}
}
