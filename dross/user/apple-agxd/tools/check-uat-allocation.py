#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-or-later
"""Test production UAT allocation/index custody with exact Rust source bodies.

Only the DMA/syscall boundary, allocator failure injection and acquire counter
are mocked. This is a serial host CPU fixture, not native hardware or GPU proof.
Generated source/binaries are deleted after the test; logs/hashes stay in evidence.
"""
import argparse
import hashlib
import json
from pathlib import Path
import re
import shutil
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[4]


def sha(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def block(source, needle):
    start = source.index(needle)
    brace = source.index('{', start)
    depth = 0
    for index in range(brace, len(source)):
        if source[index] == '{':
            depth += 1
        elif source[index] == '}':
            depth -= 1
            if depth == 0:
                return source[start:index + 1]
    raise ValueError('unbalanced selected source: ' + needle)


PREAMBLE = r'''#![allow(dead_code)]
extern crate alloc;
use alloc::vec::Vec;
use std::{alloc::{GlobalAlloc,Layout,System},cell::Cell,sync::{Mutex,atomic::{AtomicUsize,Ordering}}};
#[derive(Clone,Copy,Debug,PartialEq,Eq)]struct Handle(u32);
#[derive(Clone,Copy,Debug,PartialEq,Eq)]enum Error{NoMemory,InvalidArgs,OutOfRange,AccessDenied,NotFound}
const PAGE:u64=16384;const PHYSICAL_LIMIT:u64=1<<40;
mod dma{pub mod private{pub const MAX_ALLOCATION:u64=__ABI_MAX_ALLOCATION__;}}
mod vm{pub const READ:u64=1;pub const WRITE:u64=2;}
thread_local!{static FAIL_ALLOCATION:Cell<usize>=const{Cell::new(0)};}
struct FailAllocator;
unsafe impl GlobalAlloc for FailAllocator{
 unsafe fn alloc(&self,l:Layout)->*mut u8{
  if FAIL_ALLOCATION.try_with(|c|{let n=c.get();if n==0{false}else{c.set(n-1);n==1}}).unwrap_or(false){return std::ptr::null_mut()}
  unsafe{System.alloc(l)}
 }
 unsafe fn dealloc(&self,p:*mut u8,l:Layout){unsafe{System.dealloc(p,l)}}
}
#[global_allocator]static ALLOCATOR:FailAllocator=FailAllocator;
mod io{
 use super::*;
 pub static ACQUIRES:AtomicUsize=AtomicUsize::new(0);
 pub fn dma_acquire(){ACQUIRES.fetch_add(1,Ordering::SeqCst);}
}
#[derive(Clone,Copy,Debug,PartialEq,Eq)]enum Fault{None,Allocate,Size,Map,MapZero,MapUnaligned,Nonzero}
struct Allocation{cpu:usize,bytes:u64}
impl Drop for Allocation{fn drop(&mut self){unsafe{std::alloc::dealloc(self.cpu as *mut u8,Layout::from_size_align(self.bytes as usize,4096).unwrap())}}}
struct State{fault:Fault,next:u64,allocations:Vec<Allocation>,calls:usize}
static STATE:Mutex<State>=Mutex::new(State{fault:Fault::None,next:1<<35,allocations:Vec::new(),calls:0});
mod sys{
 use super::*;
 pub fn dma_private_buffer_create(_:Handle,bytes:u64)->Result<(Handle,u64),Error>{
  let mut s=STATE.lock().unwrap();s.calls+=1;if s.fault==Fault::Allocate{return Err(Error::NoMemory)}
  let cpu=unsafe{std::alloc::alloc_zeroed(Layout::from_size_align(bytes as usize,4096).unwrap())};assert!(!cpu.is_null());
  if s.fault==Fault::Nonzero{unsafe{cpu.write(1)}}
  let physical=s.next;s.next=s.next.wrapping_add(bytes+PAGE);s.allocations.push(Allocation{cpu:cpu as usize,bytes});
  Ok((Handle(s.allocations.len() as u32),physical))
 }
 pub fn mem_size(h:Handle)->Result<u64,Error>{let s=STATE.lock().unwrap();let b=s.allocations.get(h.0 as usize-1).ok_or(Error::NotFound)?;Ok(b.bytes+if s.fault==Fault::Size{PAGE}else{0})}
 // A view placed exactly at the address asked for, as the kernel places one, holding the allocation's bytes.
 unsafe extern "C"{fn mmap(at:*mut u8,len:usize,prot:i32,flags:i32,fd:i32,offset:i64)->*mut u8;pub fn munmap(at:*mut u8,len:usize)->i32;}
 #[cfg(target_os="macos")]const FIXED_ANONYMOUS:i32=0x10|0x1000|0x2;
 #[cfg(not(target_os="macos"))]const FIXED_ANONYMOUS:i32=0x10|0x20|0x2;
 pub fn vm_map(h:Handle,_:u64,len:u64,at:u64,_:u64)->Result<u64,Error>{
  let s=STATE.lock().unwrap();let a=s.allocations.get(h.0 as usize-1).ok_or(Error::NotFound)?;
  match s.fault{Fault::Map=>return Err(Error::NoMemory),Fault::MapZero=>return Ok(0),Fault::MapUnaligned=>return Ok(at+1),_=>{}}
  assert!(at!=0&&len==a.bytes);
  let view=unsafe{mmap(at as *mut u8,len as usize,3,FIXED_ANONYMOUS,-1,0)};assert_eq!(view as u64,at);
  unsafe{std::ptr::copy_nonoverlapping(a.cpu as *const u8,view,len as usize)};Ok(at)
 }
}
'''

TESTS = r'''
#[test]fn export_then_adopt_maps_every_block_at_its_address_with_the_same_lookups(){
 reset();let mut m=memory();
 for n in 0..5u64{m.allocate((n%3+1)*PAGE).unwrap();}
 STATE.lock().unwrap().fault=Fault::Nonzero;assert_eq!(m.allocate(PAGE),Err(Error::InvalidArgs));STATE.lock().unwrap().fault=Fault::None;
 let kept=m.allocate(2*PAGE).unwrap();
 let mut out=service::Writer::default();m.export(&mut out);
 // The next process has none of the old views.
 for b in &m.blocks{if b.cpu!=0{assert_eq!(unsafe{sys::munmap(b.cpu as *mut u8,b.bytes as usize)},0);}}
 let handoff=service::Handoff{bytes:out.bytes.clone(),handles:out.handles.clone()};
 let mut from=service::Reader::new(&handoff);let n=NativeMemory::adopt(Handle(9),64,&mut from).unwrap();
 assert!(from.done());assert_eq!(n.blocks,m.blocks);assert_eq!(n.block_index.entries,m.block_index.entries);assert_eq!(n.window,m.window);
 assert_eq!(n.block_index.entries.len(),6);assert_eq!(n.block(kept.physical,0,PAGE),Ok(kept));
 let failed=m.blocks[5];assert!(failed.cpu!=0);assert_eq!(n.block(failed.physical,0,PAGE),Err(Error::AccessDenied));
}
#[test]fn adopt_refuses_a_short_or_changed_handoff(){
 reset();let mut m=memory();m.allocate(PAGE).unwrap();m.allocate(PAGE).unwrap();
 let mut out=service::Writer::default();m.export(&mut out);
 let short=service::Handoff{bytes:out.bytes[..out.bytes.len()-8].to_vec(),handles:out.handles.clone()};
 assert!(NativeMemory::adopt(Handle(9),64,&mut service::Reader::new(&short)).is_err());
 let base=if out.bytes.starts_with(b"handoff3"){16}else{0};let mut bytes=out.bytes.clone();bytes[base+16+16..base+16+24].copy_from_slice(&(2*PAGE).to_le_bytes());
 let resized=service::Handoff{bytes,handles:out.handles.clone()};
 assert_eq!(NativeMemory::adopt(Handle(9),64,&mut service::Reader::new(&resized)).err(),Some(Error::InvalidArgs));
 let mut bytes=out.bytes.clone();bytes[base+16..base+24].copy_from_slice(&0x1000u64.to_le_bytes());
 let outside=service::Handoff{bytes,handles:out.handles.clone()};
 assert_eq!(NativeMemory::adopt(Handle(9),64,&mut service::Reader::new(&outside)).err(),Some(Error::InvalidArgs));
}
#[test]fn blocks_take_consecutive_fixed_addresses_in_the_window(){
 reset();let mut m=memory();let a=m.allocate(PAGE).unwrap();let b=m.allocate(3*PAGE).unwrap();let c=m.allocate(PAGE).unwrap();
 assert_eq!((a.cpu,b.cpu,c.cpu),(CPU_WINDOW,CPU_WINDOW+2*PAGE,CPU_WINDOW+6*PAGE));
 assert_eq!(m.window,CPU_WINDOW+8*PAGE);
}
#[test]fn page_allocation_churn_stops_at_epoch_limit_without_releasing_or_reusing_custody(){
 reset();let mut m=memory();let pages=(MAX_RETAINED_BYTES/PAGE) as usize;
 for _ in 0..pages{let b=m.allocate(PAGE).unwrap();assert_eq!(m.block(b.physical,0,PAGE),Ok(b));}
 assert_eq!(m.allocate(PAGE),Err(Error::NoMemory));assert_eq!(m.blocks.len(),pages);assert_eq!(m.block_index.entries.len(),pages);assert_eq!(STATE.lock().unwrap().calls,pages);
 let first=m.blocks[0];assert_eq!(m.block(first.physical,0,PAGE),Ok(first));
}

fn seed_custody(m:&mut NativeMemory,bytes:u64){m.blocks.push(Block{memory:Handle(999),cpu:0,physical:1<<37,bytes});}
#[test]fn retained_limit_allows_exact_boundary_then_refuses_before_metadata_or_dma(){
 reset();let mut m=memory();seed_custody(&mut m,MAX_RETAINED_BYTES-PAGE);
 assert!(m.allocate(PAGE-1).is_ok());let capacity=m.blocks.capacity();let indexed=m.block_index.entries.len();
 // Even forced metadata allocation failure stays pending: budget refusal comes first.
 FAIL_ALLOCATION.with(|f|f.set(1));assert_eq!(m.allocate(1),Err(Error::NoMemory));
 assert_eq!(FAIL_ALLOCATION.with(|f|f.get()),1);FAIL_ALLOCATION.with(|f|f.set(0));
 assert_eq!(m.blocks.capacity(),capacity);assert_eq!(m.blocks.len(),2);assert_eq!(m.block_index.entries.len(),indexed);assert_eq!(STATE.lock().unwrap().calls,1);
}
#[test]fn failed_custody_consumes_budget_but_failed_acquisition_does_not(){
 for fault in [Fault::Size,Fault::Map,Fault::MapZero,Fault::MapUnaligned,Fault::Nonzero]{
  reset();let mut m=memory();seed_custody(&mut m,MAX_RETAINED_BYTES-PAGE);STATE.lock().unwrap().fault=fault;
  assert!(m.allocate(PAGE).is_err());assert_eq!(m.blocks.len(),2);
  STATE.lock().unwrap().fault=Fault::None;assert_eq!(m.allocate(PAGE),Err(Error::NoMemory));assert_eq!(STATE.lock().unwrap().calls,1);
 }
 reset();let mut m=memory();seed_custody(&mut m,MAX_RETAINED_BYTES-PAGE);STATE.lock().unwrap().fault=Fault::Allocate;
 assert_eq!(m.allocate(PAGE),Err(Error::NoMemory));assert_eq!(m.blocks.len(),1);
 STATE.lock().unwrap().fault=Fault::None;assert!(m.allocate(PAGE).is_ok());assert_eq!(STATE.lock().unwrap().calls,2);
}
#[test]fn retained_sum_overflow_and_oversized_request_cannot_bypass_limit(){
 for retained in [MAX_RETAINED_BYTES-PAGE,MAX_RETAINED_BYTES,u64::MAX]{reset();let mut m=memory();seed_custody(&mut m,retained);assert_eq!(m.allocate(2*PAGE),Err(Error::NoMemory));assert_eq!(STATE.lock().unwrap().calls,0);assert_eq!(m.blocks.len(),1);assert!(m.block_index.entries.is_empty());}
}

fn reset(){FAIL_ALLOCATION.with(|f|f.set(0));let mut s=STATE.lock().unwrap();*s=State{fault:Fault::None,next:1<<35,allocations:Vec::new(),calls:0};io::ACQUIRES.store(0,Ordering::SeqCst);}
impl NativeMemory{fn new(resource:Handle,minimum:u64)->Result<Self,Error>{let mut m=memory();m.resource=resource;m.line=minimum;Ok(m)}}
fn memory()->NativeMemory{NativeMemory{resource:Handle(9),blocks:Vec::new(),block_index:PhysicalIndex::default(),source_views:Vec::new(),line:64,window:CPU_WINDOW}}
#[test]fn exact_abi_allocation_size_limits_are_rejected_before_metadata_or_dma(){reset();let mut m=memory();for bytes in [0,(dma::private::MAX_ALLOCATION)+1,u64::MAX]{assert_eq!(m.allocate(bytes),Err(Error::OutOfRange));}assert_eq!(rounded(dma::private::MAX_ALLOCATION),Ok(dma::private::MAX_ALLOCATION));assert_eq!(rounded((dma::private::MAX_ALLOCATION)-1),Ok(dma::private::MAX_ALLOCATION));assert_eq!(STATE.lock().unwrap().calls,0);assert!(m.blocks.is_empty());}
#[test]fn both_metadata_reservation_failures_precede_any_private_dma(){
 for allocation in [1,2]{reset();let mut m=memory();FAIL_ALLOCATION.with(|f|f.set(allocation));assert_eq!(m.allocate(PAGE),Err(Error::NoMemory));FAIL_ALLOCATION.with(|f|f.set(0));assert_eq!(STATE.lock().unwrap().calls,0);assert!(m.blocks.is_empty());assert!(m.block_index.entries.is_empty());}
}
#[test]fn allocation_failure_publishes_no_custody_or_index(){reset();let mut m=memory();STATE.lock().unwrap().fault=Fault::Allocate;assert_eq!(m.allocate(PAGE),Err(Error::NoMemory));assert!(m.blocks.is_empty());assert!(m.block_index.entries.is_empty());assert_eq!(STATE.lock().unwrap().calls,1);}
#[test]fn every_acquired_invalid_allocation_stays_in_custody_without_lookup_authority(){
 for fault in [Fault::Size,Fault::Map,Fault::MapZero,Fault::MapUnaligned,Fault::Nonzero]{reset();let mut m=memory();let first=m.allocate(PAGE).unwrap();STATE.lock().unwrap().fault=fault;assert!(m.allocate(PAGE).is_err());assert_eq!(m.blocks.len(),2);assert_eq!(STATE.lock().unwrap().allocations.len(),2);assert_eq!(m.block_index.entries.len(),1);assert_eq!(m.block(first.physical,0,PAGE),Ok(first));assert_eq!(m.block(m.blocks[1].physical,0,PAGE),Err(Error::AccessDenied));}
}
#[test]fn malformed_physical_duplicate_overlap_and_overflow_returns_keep_acquired_blocks(){
 for physical in [0,1<<31,(1<<35)+1,1<<40,u64::MAX&!(PAGE-1),1<<35,(1<<35)+PAGE]{reset();let mut m=memory();let first=m.allocate(2*PAGE).unwrap();STATE.lock().unwrap().next=physical;assert_eq!(m.allocate(PAGE),Err(Error::InvalidArgs));assert_eq!(m.blocks.len(),2);assert_eq!(m.block_index.entries.len(),1);assert_eq!(m.block(first.physical,0,2*PAGE),Ok(first));assert_eq!(STATE.lock().unwrap().allocations.len(),2);}
}
#[test]fn actual_allocate_accepts_nonmonotonic_adjacent_and_upper_boundary_physical_bases(){
 reset();let mut m=memory();for physical in [1<<36,1<<33,(1<<36)+PAGE,(1<<40)-PAGE]{STATE.lock().unwrap().next=physical;let b=m.allocate(PAGE).unwrap();assert_eq!(m.block(physical,0,PAGE),Ok(b));assert_eq!(m.block(physical,PAGE-8,8),Ok(b));assert_eq!(m.block(physical,PAGE,1),Err(Error::OutOfRange));assert_eq!(m.block(physical,u64::MAX,8),Err(Error::OutOfRange));assert_eq!(m.block(physical+1,0,8),Err(Error::AccessDenied));}assert_eq!(m.blocks.len(),4);assert_eq!(m.block_index.entries.len(),4);
}
#[test]fn all2048_zero_check_reads_and_acquire_guards_still_execute(){reset();let mut m=memory();let b=m.allocate(PAGE).unwrap();for offset in (0..PAGE).step_by(8){assert_eq!(m.read64(b.physical,offset),Ok(0));}assert_eq!(io::ACQUIRES.load(Ordering::SeqCst),2048);assert_eq!(m.read64(b.physical,1),Err(Error::InvalidArgs));}
'''


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--work', type=Path, required=True)
    parser.add_argument('--evidence', type=Path, required=True)
    args = parser.parse_args()
    work, evidence = args.work.resolve(), args.evidence.resolve()
    if not work.is_relative_to(ROOT / 'target') or work.exists():
        parser.error('--work must be a NEW directory under this checkout target/')
    if evidence.exists() or 'results' not in evidence.parts or 'target' in evidence.parts:
        parser.error('--evidence must be a NEW persistent results directory')
    uat = ROOT / 'dross/user/apple-agxd/src/uat.rs'
    abi = ROOT / 'dross/abi/src/lib.rs'
    runtime = ROOT / 'dross/user/rt/src/sys.rs'
    service = ROOT / 'dross/user/rt/src/service.rs'
    source = uat.read_text()
    private = block(abi.read_text(), 'pub mod private {')
    maximum = re.search(r'MAX_ALLOCATION:\s*u64\s*=\s*(\d+)\s*<<\s*(\d+)', private)
    if maximum is None or int(maximum[1]) << int(maximum[2]) != 16 << 20:
        raise SystemExit('unsupported private DMA allocation limit; expected actual ABI 16 MiB')
    if re.search(r'pub struct Handle\(pub u32\)', runtime.read_text()) is None:
        raise SystemExit('unsupported runtime Handle width')
    maximum = int(maximum[1]) << int(maximum[2])
    fragments = {
        'rounded': block(source, 'fn rounded('),
        'retained_limit': re.search(r'const MAX_RETAINED_BYTES: u64 = [^;]+;', source).group(),
        'window': re.search(r'const CPU_WINDOW: u64 = [^;]+;', source).group(),
        'PhysicalIndex': source[source.index('/// Exact physical-base lookup only.'):source.index('struct Tables<M: Memory>')],
        'Block': block(source, 'pub(crate) struct Block'),
        'NativeMemory': block(source, 'struct NativeMemory'),
        'block': block(source, '    fn block(&self,'),
        'allocate': block(source, '    fn allocate(&mut self, bytes: u64) -> Result<Block, Error> {'),
        'read64': block(source, '    fn read64(&self, physical: u64, offset: u64) -> Result<u64, Error> {'),
        'export': block(source, '    fn export(&self, out: &mut Writer) {'),
        'adopt': block(source, '    fn adopt(resource: Handle, minimum: u64, from: &mut Reader) -> Result<Self, Error> {'),
        'Handoff': block(service.read_text(), 'pub struct Handoff {'),
        'Writer': block(service.read_text(), 'pub struct Writer {') + '\n' + block(service.read_text(), 'impl Writer {'),
        # A typed handoff (m2/driver-restart f5b614b31) starts with a header and records each handle's kind and
        # rights; its Default writes the header. An older one derives Default.
        'typed': ''.join(line + '\n' for line in service.read_text().splitlines()
                         if line.startswith(('const TYPED:', 'const HEADER:'))),
        'default': block(service.read_text(), 'impl Default for Writer {')
                   if 'impl Default for Writer {' in service.read_text() else '',
        'Reader': block(service.read_text(), "pub struct Reader<'a> {") + '\n' + block(service.read_text(), "impl<'a> Reader<'a> {"),
    }
    projection = (PREAMBLE.replace('__ABI_MAX_ALLOCATION__', str(maximum))
                  + '\n#[derive(Clone,Copy,Debug,PartialEq,Eq)]\n' + fragments['Block']
                  + '\n' + fragments['retained_limit'] + '\n' + fragments['window'] + '\n' + fragments['rounded'] + '\n' + fragments['PhysicalIndex']
                  + '\n' + fragments['NativeMemory'] + '\nimpl NativeMemory{\n'
                  + fragments['block'] + '\n' + fragments['allocate'] + '\n'
                  + fragments['read64'] + '\n' + fragments['export'] + '\n' + fragments['adopt'] + '\n}\n'
                  + 'mod service{use super::*;\n' + fragments['Handoff'] + '\n' + fragments['typed']
                  # The handle's kind and rights come from the kernel; the fixture's handles are all private DMA memory.
                  + ('fn info(_: Handle) -> Option<(u64, u32)> { Some((7, 0xff)) }\n' + fragments['default'] + '\n'
                     if fragments['default'] else '#[derive(Default)]\n') + fragments['Writer']
                  + '\n' + fragments['Reader'] + '\n}\nuse service::{Reader,Writer};\n' + TESTS)
    paths = [uat, abi, runtime, service, Path(__file__).resolve()]
    before = {str(p.relative_to(ROOT)): sha(p) for p in paths}
    manifest = {
        'scope': 'Exact production UAT allocation/index source projection, mocked boundary; no native hardware/GPU claim',
        'sources_before': before,
        'fragments': {name: hashlib.sha256(value.encode()).hexdigest() for name, value in fragments.items()},
        'abi_private_max_allocation': maximum,
        'projection_sha256': hashlib.sha256(projection.encode()).hexdigest(),
        'rustc': subprocess.check_output(['rustc', '-vV'], text=True),
        'commands': [], 'hardware_operations': 0, 'kernel_builds': 0,
        'mocks': ['DMA allocation/map/size', 'global allocator failure injection', 'acquire counter', 'Handle/Error boundary types'],
    }
    evidence.mkdir(parents=True)
    work.mkdir(parents=True)
    passed = False
    try:
        (work / 'projection.rs').write_text(projection)
        commands = [
            ('build', ['rustc', '--edition', '2024', '--test', '-O', str(work / 'projection.rs'), '-o', str(work / 'projection')]),
            ('test', [str(work / 'projection'), '--test-threads=1', '--nocapture']),
        ]
        for name, command in commands:
            with (evidence / (name + '.log')).open('w') as log:
                result = subprocess.run(command, stdout=log, stderr=subprocess.STDOUT, timeout=60)
            manifest['commands'].append({'name': name, 'command': command, 'returncode': result.returncode})
            if result.returncode:
                raise RuntimeError(name + ' exited ' + str(result.returncode))
        text = (evidence / 'test.log').read_text()
        passed = '14 passed; 0 failed' in text
    except Exception as error:
        manifest['error'] = str(error)
    finally:
        manifest['sources_after'] = {str(p.relative_to(ROOT)): sha(p) for p in paths}
        manifest['source_changes'] = [name for name, value in before.items() if manifest['sources_after'][name] != value]
        manifest['passed'] = passed and not manifest['source_changes']
        files = [p for p in work.rglob('*') if p.is_file()]
        manifest['cleanup'] = {'path': str(work), 'files': len(files), 'bytes': sum(p.stat().st_size for p in files), 'removed': True}
        shutil.rmtree(work)
        (evidence / 'manifest.json').write_text(json.dumps(manifest, indent=2) + '\n')
    print(json.dumps({'passed': manifest['passed'], 'host_tests': 14 if manifest['passed'] else 0, 'evidence': str(evidence)}))
    return 0 if manifest['passed'] else 1


if __name__ == '__main__':
    sys.exit(main())
