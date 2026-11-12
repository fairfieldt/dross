//! Dormant native read-only observer; requires a separately reviewed broker capsule.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::vec::Vec;
use dross_abi::{io, sys as number, vm};
use dross_rt::{
    Error, Handle,
    bootstrap::Bootstrap,
    deadline::{Deadline, Duration},
    owned::{self, Mapping, Memory, OwnedHandle},
    println, sys,
};
use nvmed::ans::{
    inherited::{self, ProbeAdmission, ReadHost, Register},
    layout,
};
dross_rt::main!(main);
fn info(h: Handle) -> Result<[u64; 6], Error> {
    let mut v = [0; 6];
    sys::raw(
        number::OBJECT_INFO,
        [h.0 as u64, v.as_mut_ptr() as u64, 0, 0, 0, 0],
    )?;
    Ok(v)
}
struct Page {
    map: Mapping,
    _memory: Memory,
}
struct Host(Vec<Page>);
impl ReadHost for Host {
    fn now(&mut self) -> u64 {
        sys::clock() / 1_000_000
    }
    fn read32(&mut self, r: Register) -> Result<u32, inherited::Error> {
        if r.page >= 5 || r.offset & 3 != 0 || r.offset as u64 + 4 > layout::PAGE {
            return Err(inherited::Error::Read);
        }
        io::device_fence();
        let value = io::read32(self.0[r.page].map.address() + r.offset as u64);
        io::device_fence();
        Ok(value)
    }
}
fn run(boot: Handle) -> Result<i32, Error> {
    // SAFETY: unique bootstrap handle ownership.
    let boot = unsafe { OwnedHandle::from_raw(boot) };
    let mut seed = owned::receive(boot.as_handle(), Deadline::from_now(Duration::from_secs(2)))?;
    if seed.handle_count() != 5 {
        return Err(Error::InvalidArgs);
    }
    let meta = Bootstrap::parse(seed.bytes(), &[Handle(0); 5]);
    if meta.handles.len() != 5
        || meta.values.len() != 2
        || meta.value_u64("profile") != Some(layout::PROFILE)
        || meta.value_u64("version") != Some(1)
    {
        return Err(Error::InvalidArgs);
    }
    let mut handles = Vec::new();
    let mut infos = [[0u64; 6]; 5];
    for (i, w) in layout::WINDOWS.into_iter().enumerate() {
        let mut matches = meta
            .handles
            .iter()
            .enumerate()
            .filter(|(_, h)| h.0 == w.name);
        let (index, _) = matches.next().ok_or(Error::InvalidArgs)?;
        if matches.next().is_some() {
            return Err(Error::InvalidArgs);
        }
        let h = seed.take_handle(index).ok_or(Error::BadHandle)?;
        infos[i] = info(h.as_handle().as_raw())?;
        handles.push(h);
    }
    // Qualify ALL resource capabilities before the first map/read.
    let admission =
        ProbeAdmission::new(layout::PROFILE, &infos).map_err(|_| Error::AccessDenied)?;
    let mut pages = Vec::new();
    for (h, w) in handles.into_iter().zip(layout::WINDOWS) {
        let raw = sys::mem_physical(h.as_handle().as_raw(), w.base, layout::PAGE)?;
        // SAFETY: successful syscall created a unique Memory slot.
        let memory = unsafe { Memory::from_raw(raw) };
        if !inherited::readonly_memory(&info(memory.as_handle().as_raw())?) {
            return Err(Error::AccessDenied);
        }
        match memory.map(0, layout::PAGE, vm::READ | vm::WRITE) {
            Err(Error::AccessDenied) => (),
            Err(e) => return Err(e),
            Ok(m) => {
                drop(m);
                return Err(Error::AccessDenied);
            }
        }
        pages.push(Page {
            map: memory.map(0, layout::PAGE, vm::READ)?,
            _memory: memory,
        });
    }
    let observation = match inherited::observe(&mut Host(pages), admission, 100) {
        Ok(v) => v,
        Err(e) => {
            println!("ans-inventory: unavailable {e:?}; inherited memory retained");
            return Ok(2);
        }
    };
    for (r, v) in inherited::CONTROL
        .into_iter()
        .zip(observation.snapshot.control)
    {
        println!(
            "ans-inventory: {}+{:#x}={:#010x}",
            layout::WINDOWS[r.page].name,
            r.offset,
            v
        );
    }
    for (i, e) in observation.snapshot.sart.into_iter().enumerate() {
        println!(
            "ans-inventory: sart[{i}] flags={:#x} base={:#x} bytes={:?}",
            e.flags,
            e.base(),
            e.bytes()
        );
    }
    println!("ans-inventory: retention={:?}", observation.retention);
    Ok(0)
}
fn main(boot: Handle) -> i32 {
    match run(boot) {
        Ok(n) => n,
        Err(e) => {
            println!("ans-inventory: refused {e:?}");
            2
        }
    }
}
