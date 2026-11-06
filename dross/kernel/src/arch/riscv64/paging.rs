//! Sv39 native address spaces. Kernel mappings are supervisor-only and shared.
use crate::{mem, memory::Memory};
use alloc::{collections::BTreeMap, sync::Arc, vec::Vec};
use core::sync::atomic::{AtomicU64, Ordering};
use dross_abi::{Error, USER_TOP, vm};
use spin::Mutex;
const V: u64 = 1;
const R: u64 = 2;
const W: u64 = 4;
const X: u64 = 8;
const U: u64 = 16;
const A: u64 = 64;
const D: u64 = 128;
static ROOT: AtomicU64 = AtomicU64::new(0);
static STACK_TABLE_BYTES: AtomicU64 = AtomicU64::new(0);
pub fn stack_table_bytes() -> u64 {
    STACK_TABLE_BYTES.load(Ordering::Acquire)
}
fn stack_address(va: u64) -> bool {
    (0xffff_fff0_0000_0000..0xffff_fff0_2000_0000).contains(&va)
}
fn table(p: u64) -> &'static mut [u64; 512] {
    unsafe { &mut *(mem::virt(p) as *mut [u64; 512]) }
}
pub fn kernel_pml4() -> u64 {
    ROOT.load(Ordering::Acquire)
}
pub fn init(root: u64) {
    ROOT.store(root, Ordering::Release);
    // One shared subtree for guarded kernel stacks, allocated before any process.
    let index = (0xffff_fff0_0000_0000u64 >> 30 & 511) as usize;
    table(root)[index] = (mem::alloc_phys_zeroed(1) >> 12) << 10 | V;
}
fn child(entry: u64) -> u64 {
    (entry >> 10) << 12
}
fn leaf_slot(
    root: u64,
    va: u64,
    mut allocate: impl FnMut() -> Result<u64, Error>,
) -> Result<*mut u64, Error> {
    let mut p = root;
    for shift in [30, 21] {
        let e = &mut table(p)[(va >> shift & 511) as usize];
        if *e & V == 0 {
            *e = (allocate()? >> 12) << 10 | V;
        }
        if *e & (R | W | X) != 0 {
            return Err(Error::AccessDenied);
        }
        p = child(*e);
    }
    Ok(&mut table(p)[(va >> 12 & 511) as usize])
}
pub fn kernel_map(va: u64, pa: u64) -> Result<(), Error> {
    let slot = leaf_slot(kernel_pml4(), va, || {
        let frame = mem::try_alloc_phys_zeroed(1)?;
        if stack_address(va) {
            STACK_TABLE_BYTES.fetch_add(4096, Ordering::Release);
        }
        Ok(frame)
    })?;
    unsafe {
        assert_eq!(*slot, 0);
        *slot = (pa >> 12) << 10 | V | R | W | A | D;
    }
    shootdown(0);
    Ok(())
}
pub fn kernel_unmap(va: u64) -> u64 {
    let slot = leaf_slot(kernel_pml4(), va, || Err(Error::NotFound)).unwrap();
    let p = unsafe {
        let p = child(*slot);
        *slot = 0;
        p
    };
    shootdown(0);
    // Retain the preallocated root child; reclaim an empty lowest-level table.
    let middle = child(table(kernel_pml4())[(va >> 30 & 511) as usize]);
    let e = &mut table(middle)[(va >> 21 & 511) as usize];
    let low = child(*e);
    if table(low).iter().all(|&e| e == 0) {
        *e = 0;
        shootdown(0);
        mem::free_phys(low, 1);
        if stack_address(va) {
            STACK_TABLE_BYTES.fetch_sub(4096, Ordering::Release);
        }
    }
    p
}
struct Mapping {
    len: u64,
    mem: Arc<Memory>,
    offset: u64,
    flags: u64,
}
struct Tables {
    frames: Vec<(u64, crate::account::Charge)>,
}
struct Inner {
    mappings: BTreeMap<u64, Mapping>,
    tables: Tables,
}
pub struct AddressSpace {
    root: u64,
    account: Arc<crate::account::Account>,
    _charge: crate::account::Charge,
    inner: Mutex<Inner>,
}
impl AddressSpace {
    pub fn new() -> Result<Self, Error> {
        Self::new_in(crate::account::current())
    }
    pub fn new_in(account: Arc<crate::account::Account>) -> Result<Self, Error> {
        let charge = account.reserve(4096)?;
        let root = mem::try_alloc_phys_zeroed(1)?;
        table(root)[2..].copy_from_slice(&table(kernel_pml4())[2..]);
        Ok(Self {
            root,
            account,
            _charge: charge,
            inner: Mutex::new(Inner {
                mappings: BTreeMap::new(),
                tables: Tables { frames: Vec::new() },
            }),
        })
    }
    pub fn pml4(&self) -> u64 {
        self.root
    }
    pub fn loaded_on(&self, _: u32) {}
    pub fn clear(&self) {
        let mut g = self.inner.lock();
        table(self.root)[..2].fill(0);
        shootdown(0);
        g.mappings.clear();
        for (p, _) in g.tables.frames.drain(..) {
            mem::free_phys(p, 1);
        }
    }
    pub fn map(
        &self,
        m: Arc<Memory>,
        off: u64,
        len: u64,
        addr: u64,
        flags: u64,
    ) -> Result<u64, Error> {
        self.map_restricted(m, off, len, addr, flags, flags)
    }
    pub fn map_restricted(
        &self,
        m: Arc<Memory>,
        off: u64,
        len: u64,
        addr: u64,
        flags: u64,
        max: u64,
    ) -> Result<u64, Error> {
        if len == 0
            || len % 4096 != 0
            || off % 4096 != 0
            || addr % 4096 != 0
            || flags & !7 != 0
            || flags & !max != 0
            || flags & vm::READ == 0
            || (flags & vm::WRITE != 0 && !m.writable())
            || off.checked_add(len).is_none_or(|e| e > m.size())
        {
            return Err(Error::InvalidArgs);
        }
        // Sv39 has no standard per-page uncached attribute on FU740. Platform
        // MMIO may be mapped only once an explicit PMA-aware mapping exists.
        if m.uncached()
            && (flags & vm::EXECUTE != 0
                || !crate::rv64::device_memory_allowed(m.page_phys((off / 4096) as usize), len))
        {
            return Err(Error::AccessDenied);
        }
        let mut g = self.inner.lock();
        let at = if addr == 0 {
            let mut candidate = dross_abi::layout::AUTO_BASE;
            for (&s, m) in &g.mappings {
                if s + m.len <= candidate {
                    continue;
                }
                if candidate.checked_add(len).is_some_and(|e| e <= s) {
                    break;
                }
                candidate = (s + m.len).next_multiple_of(4096);
            }
            candidate
        } else {
            addr
        };
        let end = at
            .checked_add(len)
            .filter(|&e| e <= USER_TOP)
            .ok_or(Error::OutOfRange)?;
        if at < 4096 || g.mappings.iter().any(|(&s, m)| s < end && s + m.len > at) {
            return Err(Error::InvalidArgs);
        }
        let before = g.tables.frames.len();
        let mut installed = 0;
        let result = (|| {
            for i in 0..len / 4096 {
                let slot = leaf_slot(self.root, at + i * 4096, || {
                    g.tables
                        .frames
                        .try_reserve(1)
                        .map_err(|_| Error::NoMemory)?;
                    let c = self.account.reserve(4096)?;
                    let p = mem::try_alloc_phys_zeroed(1)?;
                    g.tables.frames.push((p, c));
                    Ok(p)
                })?;
                let f = V
                    | U
                    | A
                    | D
                    | R
                    | if flags & vm::WRITE != 0 { W } else { 0 }
                    | if flags & vm::EXECUTE != 0 { X } else { 0 };
                unsafe {
                    *slot = (m.page_phys(((off + i * 4096) / 4096) as usize) >> 12) << 10 | f;
                }
                installed += 1;
            }
            Ok(())
        })();
        if let Err(e) = result {
            for i in 0..installed {
                if let Ok(p) = leaf_slot(self.root, at + i * 4096, || Err(Error::NotFound)) {
                    unsafe {
                        *p = 0;
                    }
                }
            }
            // Remove references to newly allocated tables before freeing them.
            self.prune(&mut g);
            assert!(g.tables.frames.len() <= before);
            return Err(e);
        }
        g.mappings.insert(
            at,
            Mapping {
                len,
                mem: m,
                offset: off,
                flags,
            },
        );
        shootdown(0);
        if flags & vm::EXECUTE != 0 {
            unsafe {
                core::arch::asm!("fence.i");
            }
            if crate::smp::online() > 1 {
                let r = crate::rv64::sbi(0x52464e43, 0, [0, u64::MAX, 0, 0, 0, 0]);
                assert_eq!(r.0, 0, "SBI remote instruction fence");
            }
        }
        Ok(at)
    }
    fn prune(&self, g: &mut Inner) {
        // Native user mappings occupy only roots 0 and 1.
        for ri in 0..2 {
            let e = table(self.root)[ri];
            if e & V == 0 {
                continue;
            }
            let middle = child(e);
            for mi in 0..512 {
                let e = table(middle)[mi];
                if e & V == 0 {
                    continue;
                }
                let low = child(e);
                if table(low).iter().all(|&e| e == 0) {
                    table(middle)[mi] = 0;
                }
            }
            if table(middle).iter().all(|&e| e == 0) {
                table(self.root)[ri] = 0;
            }
        }
        shootdown(0);
        let mut i = 0;
        while i < g.tables.frames.len() {
            let p = g.tables.frames[i].0;
            let referenced = (0..2).any(|ri| {
                let e = table(self.root)[ri];
                e & V != 0
                    && (child(e) == p
                        || table(child(e)).iter().any(|&e| e & V != 0 && child(e) == p))
            });
            if !referenced {
                let (p, _) = g.tables.frames.swap_remove(i);
                mem::free_phys(p, 1);
            } else {
                i += 1;
            }
        }
    }
    pub fn unmap(&self, addr: u64, len: u64) -> Result<(), Error> {
        let mut g = self.inner.lock();
        self.unmap_locked(&mut g, addr, len)
    }
    fn unmap_locked(&self, g: &mut Inner, addr: u64, len: u64) -> Result<(), Error> {
        let m = g.mappings.get(&addr).ok_or(Error::NotFound)?;
        if m.len != len {
            return Err(Error::InvalidArgs);
        }
        for i in 0..len / 4096 {
            let slot = leaf_slot(self.root, addr + i * 4096, || Err(Error::NotFound))?;
            unsafe {
                *slot = 0;
            }
        }
        self.prune(g);
        g.mappings.remove(&addr);
        Ok(())
    }
    pub fn release_stack(&self, base: u64, len: u64, m: &Arc<Memory>) {
        let mut g = self.inner.lock();
        if g.mappings
            .get(&base)
            .is_some_and(|held| held.len == len && Arc::ptr_eq(&held.mem, m))
        {
            let _ = self.unmap_locked(&mut g, base, len);
        }
    }
    pub fn lookup_mapping(&self, addr: u64) -> Option<(Arc<Memory>, u64, u64, u64)> {
        let g = self.inner.lock();
        let (&s, m) = g.mappings.range(..=addr).next_back()?;
        (addr < s + m.len).then(|| {
            (
                m.mem.clone(),
                m.offset + addr - s,
                m.flags,
                s + m.len - addr,
            )
        })
    }
    pub fn lookup(&self, addr: u64) -> Option<(Arc<Memory>, u64)> {
        self.lookup_mapping(addr).map(|(m, o, _, _)| (m, o))
    }
    pub fn with_user<T>(
        &self,
        ptr: u64,
        len: u64,
        write: bool,
        f: impl FnOnce(*mut u8) -> T,
    ) -> Result<T, Error> {
        let g = self.inner.lock();
        let end = ptr
            .checked_add(len)
            .filter(|&e| e <= USER_TOP)
            .ok_or(Error::InvalidArgs)?;
        let mut at = ptr;
        while at < end {
            let (&s, m) = g
                .mappings
                .range(..=at)
                .next_back()
                .ok_or(Error::InvalidArgs)?;
            if at >= s + m.len
                || m.mem.uncached()
                || m.flags & if write { vm::WRITE } else { vm::READ } == 0
            {
                return Err(Error::InvalidArgs);
            }
            at = (s + m.len).min(end);
        }
        // User pages are accessed under SUM, with mapping lifetime held by g.
        unsafe {
            core::arch::asm!("csrs sstatus, {}",in(reg) 1u64<<18);
        }
        let out = f(ptr as *mut u8);
        unsafe {
            core::arch::asm!("csrc sstatus, {}",in(reg) 1u64<<18);
        }
        Ok(out)
    }
}
impl Drop for AddressSpace {
    fn drop(&mut self) {
        self.clear();
        mem::free_phys(self.root, 1);
    }
}
pub fn serve_shootdown() {
    unsafe {
        core::arch::asm!("sfence.vma");
    }
}
pub fn shootdown(_: u64) {
    serve_shootdown();
    if crate::smp::online() > 1 {
        let r = crate::rv64::sbi(0x52464e43, 1, [0, u64::MAX, 0, 0, 0, 0]);
        assert_eq!(r.0, 0, "SBI remote TLB fence");
    }
}

#[cfg(feature = "audit-test")]
pub fn audit_test() {
    let account = crate::account::Account::new(8 << 20);
    let space = AddressSpace::new_in(account.clone()).unwrap();
    let memory = Arc::new(Memory::anonymous_in(8192, false, false, account.clone()).unwrap());
    let before = mem::free_bytes();
    let charged = account.stats()[0];
    for failure in 0..3 {
        mem::fail_after(failure);
        assert!(matches!(
            space.map(memory.clone(), 0, 8192, 0x3ff000, vm::READ),
            Err(Error::NoMemory)
        ));
        mem::fail_after(-1);
        assert_eq!(account.stats()[0], charged);
        assert_eq!(mem::free_bytes(), before);
        space
            .map(memory.clone(), 0, 8192, 0x3ff000, vm::READ)
            .unwrap();
        space.unmap(0x3ff000, 8192).unwrap();
        assert_eq!(account.stats()[0], charged);
        assert_eq!(mem::free_bytes(), before);
    }
    drop(space);
    drop(memory);
    assert_eq!(account.stats()[0], 0);
    crate::println!("rv64: page-table allocation rollback and retry passed");
}
