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
    capsule, guard,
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
struct Host {
    pages: Vec<Page>,
    guard: OwnedHandle,
}
impl guard::Source for Host {
    fn snapshot(
        &mut self,
        binding: guard::Binding,
        sequence: u64,
        deadline_ms: u64,
    ) -> Result<guard::Snapshot, guard::Error> {
        let until = deadline_ms
            .checked_mul(1_000_000)
            .ok_or(guard::Error::Deadline)?;
        let step = sys::clock()
            .checked_add(2_000_000)
            .ok_or(guard::Error::Deadline)?
            .min(until);
        let request = guard::request(binding, sequence, deadline_ms);
        sys::channel_write(self.guard.as_handle().as_raw(), &request, &[])
            .map_err(|_| guard::Error::Transport)?;
        let mut response = [0; guard::REPLY_BYTES];
        let (nb, nh) = sys::channel_read(
            self.guard.as_handle().as_raw(),
            &mut response,
            &mut [],
            step,
        )
        .map_err(|_| guard::Error::Transport)?;
        if nb != response.len() || nh != 0 {
            return Err(guard::Error::Transport);
        }
        guard::Snapshot::decode(&response)
    }
}
impl ReadHost for Host {
    fn now(&mut self) -> u64 {
        sys::clock() / 1_000_000
    }
    fn read32(&mut self, r: Register) -> Result<u32, inherited::Error> {
        if !inherited::allowed(r) {
            return Err(inherited::Error::Read);
        }
        io::device_fence();
        let value = io::read32(self.pages[r.page].map.address() + r.offset as u64);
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
    let binding = capsule::decode(&meta).map_err(|_| Error::InvalidArgs)?;
    let mut gs = meta
        .handles
        .iter()
        .enumerate()
        .filter(|(_, h)| h.0 == "guard");
    let (gi, _) = gs.next().ok_or(Error::InvalidArgs)?;
    if gs.next().is_some() {
        return Err(Error::InvalidArgs);
    }
    let guard = seed.take_handle(gi).ok_or(Error::BadHandle)?;
    let ginfo = info(guard.as_handle().as_raw())?;
    if ginfo[0] != 2 || ginfo[1] != 0x93 {
        return Err(Error::AccessDenied);
    }
    let mut host = Host {
        pages: Vec::new(),
        guard,
    };
    let mut pre = guard::Gate::new(binding, host.now(), 100).map_err(|_| Error::AccessDenied)?;
    let observed = pre.fetch(&mut host).map_err(|_| Error::AccessDenied)?;
    pre.check(observed, host.now())
        .map_err(|_| Error::AccessDenied)?;
    let mut handles = Vec::new();
    let mut infos = [[0u64; 6]; 4];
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

    for (h, w) in handles.into_iter().zip(layout::WINDOWS) {
        let observed = pre.fetch(&mut host).map_err(|_| Error::AccessDenied)?;
        pre.check(observed, host.now())
            .map_err(|_| Error::AccessDenied)?;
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
        host.pages.push(Page {
            map: memory.map(0, layout::PAGE, vm::READ)?,
            _memory: memory,
        });
    }
    let observation = match inherited::observe(&mut host, admission, pre, 100) {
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
