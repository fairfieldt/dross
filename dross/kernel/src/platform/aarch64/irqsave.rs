// SPDX-License-Identifier: GPL-2.0-or-later
//! Short kernel-only locks. Restore the exact caller DAIF after unlocking.
use core::ops::{Deref,DerefMut};
#[cfg(all(target_arch="aarch64",target_os="none"))]
struct Saved(u64);
#[cfg(all(target_arch="aarch64",target_os="none"))]
impl Saved{fn new()->Self{let old;unsafe{core::arch::asm!("mrs {old}, daif","msr daifset, #3",old=out(reg)old,options(nostack,preserves_flags))}Self(old)}}
#[cfg(all(target_arch="aarch64",target_os="none"))]
impl Drop for Saved{fn drop(&mut self){unsafe{core::arch::asm!("msr daif, {old}",old=in(reg)self.0,options(nostack,preserves_flags))}}}
#[cfg(not(all(target_arch="aarch64",target_os="none")))]
std::thread_local!{static FLAGS:core::cell::Cell<u64>=const{core::cell::Cell::new(0)};}
#[cfg(not(all(target_arch="aarch64",target_os="none")))]
struct Saved(u64);
#[cfg(not(all(target_arch="aarch64",target_os="none")))]
impl Saved{fn new()->Self{FLAGS.with(|f|{let old=f.get();f.set(old|0xc0);Self(old)})}}
#[cfg(not(all(target_arch="aarch64",target_os="none")))]
impl Drop for Saved{fn drop(&mut self){FLAGS.with(|f|f.set(self.0))}}
#[cfg(not(all(target_arch="aarch64",target_os="none")))]
pub fn test_flags()->u64{FLAGS.with(|f|f.get())}
#[cfg(not(all(target_arch="aarch64",target_os="none")))]
pub fn test_set_flags(value:u64){FLAGS.with(|f|f.set(value))}
pub struct IrqMutex<T>(spin::Mutex<T>);
impl<T>IrqMutex<T>{pub const fn new(value:T)->Self{Self(spin::Mutex::new(value))}pub fn lock(&self)->Guard<'_,T>{let saved=Saved::new();let guard=self.0.lock();Guard{guard,_local:core::marker::PhantomData,_saved:saved}}}
// Rust drops fields in declaration order: unlock before restoring caller DAIF.
pub struct Guard<'a,T>{guard:spin::MutexGuard<'a,T>,_local:core::marker::PhantomData<*mut()>,_saved:Saved}
impl<T>Deref for Guard<'_,T>{type Target=T;fn deref(&self)->&T{&self.guard}}
impl<T>DerefMut for Guard<'_,T>{fn deref_mut(&mut self)->&mut T{&mut self.guard}}
