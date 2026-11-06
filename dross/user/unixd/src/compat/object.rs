//! Typed ownership for native capabilities crossing service channels.
use alloc::sync::Arc;
use dross_abi::{Error, rights};
use dross_rt::{Handle, sys};
use crate::compat::lock::Mutex;
#[derive(Clone, Copy, Debug)]
pub struct Info {
    pub kind: u64,
    pub rights: u32,
    pub size: u64,
    pub flags: u64,
    pub aux0: u64,
    pub aux1: u64,
}
pub struct Cap {
    handle: Mutex<Option<Handle>>,
    pub info: Info,
}
impl Cap {
    pub fn adopt(handle: Handle) -> Result<Arc<Self>, Error> {
        let info = match Self::query(handle) {
            Ok(info) => info,
            Err(error) => {
                let _ = sys::close(handle);
                return Err(error);
            }
        };
        Ok(Arc::new(Self {
            handle: Mutex::new(Some(handle)),
            info,
        }))
    }
    pub fn query(handle: Handle) -> Result<Info, Error> {
        let mut words = [0u64; 6];
        sys::raw(77, [handle.0 as u64, words.as_mut_ptr() as u64, 0, 0, 0, 0])?;
        Ok(Info {
            kind: words[0],
            rights: words[1] as u32,
            size: words[2],
            flags: words[3],
            aux0: words[4],
            aux1: words[5],
        })
    }
    pub fn handle(&self) -> Result<Handle, Error> {
        self.handle.lock().ok_or(Error::BadHandle)
    }
    pub fn restore(&self, handle: Handle) {
        let mut held = self.handle.lock();
        assert!(held.is_none());
        *held = Some(handle);
    }
    pub fn take(&self, mask: u32) -> Result<Handle, Error> {
        if mask & !self.info.rights != 0 {
            return Err(Error::AccessDenied);
        }
        let mut h = self.handle.lock();
        let raw = h.ok_or(Error::BadHandle)?;
        if self.info.rights & rights::DUPLICATE != 0 {
            return sys::dup(raw, mask);
        }
        if mask != self.info.rights {
            return Err(Error::AccessDenied);
        }
        *h = None;
        Ok(raw)
    }
}
impl Drop for Cap {
    fn drop(&mut self) {
        if let Some(h) = self.handle.get_mut().take() {
            let _ = sys::close(h);
        }
    }
}
#[derive(Clone)]
pub enum Object {
    Memory(Arc<crate::memory::Memory>),
    Channel(Arc<crate::ipc::ChannelEnd>),
    Notification(Arc<crate::ipc::Notification>),
    Other(Arc<Cap>),
}
impl Object {
    pub fn unique(&self) -> bool {
        match self {
            Self::Memory(m) => Arc::strong_count(m) == 1,
            Self::Channel(c) => Arc::strong_count(c) == 1,
            Self::Notification(n) => Arc::strong_count(n) == 1,
            Self::Other(c) => Arc::strong_count(c) == 1,
        }
    }

    pub fn cap(&self) -> Arc<Cap> {
        match self {
            Self::Memory(m) => m.cap(),
            Self::Channel(c) => c.cap(),
            Self::Notification(n) => n.cap(),
            Self::Other(c) => c.clone(),
        }
    }
    pub fn adopt(h: Handle) -> Result<Self, Error> {
        let cap = Cap::adopt(h)?;
        Ok(match cap.info.kind {
            1 => Self::Memory(Arc::new(crate::memory::Memory::from_cap(cap))),
            2 => Self::Channel(crate::ipc::ChannelEnd::from_cap(cap)),
            3 => Self::Notification(crate::ipc::Notification::from_cap(cap)),
            _ => Self::Other(cap),
        })
    }
}
#[derive(Clone)]
pub struct Entry {
    pub object: Object,
    pub rights: u32,
}
impl Entry {
    pub fn new(object: Object) -> Self {
        let rights = object.cap().info.rights;
        Self { object, rights }
    }
    pub fn with_rights(object: Object, rights: u32) -> Self {
        Self { object, rights }
    }
}
