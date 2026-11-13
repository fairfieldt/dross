use crate::{Error, Result};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

/// Duplication aliases this exact connection. It never opens a second owner
/// session or copies the owner's object namespaces.
pub(crate) struct Descriptors<T> {
    next: i32,
    entries: BTreeMap<i32, Arc<T>>,
}

pub(crate) struct Closed<T> {
    pub value: Arc<T>,
    pub last_alias: bool,
}

impl<T> Default for Descriptors<T> {
    fn default() -> Self {
        Self {
            next: 1024,
            entries: BTreeMap::new(),
        }
    }
}

impl<T> Descriptors<T> {
    pub fn insert(&mut self, value: Arc<T>, minimum: i32) -> Result<i32> {
        if minimum < 0 {
            return Err(Error::INVALID);
        }
        let fd = self.next.max(minimum).max(1024);
        self.next = fd.checked_add(1).ok_or(Error::TOO_MANY_FILES)?;
        if self.entries.insert(fd, value).is_some() {
            return Err(Error::PROTOCOL);
        }
        Ok(fd)
    }

    pub fn get(&self, fd: i32) -> Result<Arc<T>> {
        self.entries.get(&fd).cloned().ok_or(Error::BAD_FD)
    }

    pub fn duplicate(&mut self, fd: i32, minimum: i32) -> Result<i32> {
        self.insert(self.get(fd)?, minimum)
    }

    /// Points `fd` at another value; aliases of the old one keep it. Returns the old one.
    pub fn replace(&mut self, fd: i32, value: Arc<T>) -> Result<Arc<T>> {
        let entry = self.entries.get_mut(&fd).ok_or(Error::BAD_FD)?;
        Ok(std::mem::replace(entry, value))
    }

    pub fn close(&mut self, fd: i32) -> Result<Closed<T>> {
        let value = self.entries.remove(&fd).ok_or(Error::BAD_FD)?;
        let last_alias = !self
            .entries
            .values()
            .any(|other| Arc::ptr_eq(other, &value));
        Ok(Closed { value, last_alias })
    }
}

const PAGE: u64 = 4096;
const FIRST_COOKIE: u64 = 1 << 32;

pub(crate) struct Bo<M> {
    pub bytes: u64,
    pub cookie: Option<u64>,
    pub memory: Option<Arc<M>>,
}

/// Cookies identify only this connection's authorized BOs. They are not
/// physical addresses, owner handles, or Linux mmap offsets.
pub(crate) struct Buffers<M> {
    next_cookie: u64,
    objects: BTreeMap<u32, Bo<M>>,
    cookies: BTreeMap<u64, u32>,
    seen: BTreeSet<u32>,
}

impl<M> Default for Buffers<M> {
    fn default() -> Self {
        Self {
            next_cookie: FIRST_COOKIE,
            objects: BTreeMap::new(),
            cookies: BTreeMap::new(),
            seen: BTreeSet::new(),
        }
    }
}

impl<M> Buffers<M> {
    pub fn publish(&mut self, handle: u32, bytes: u64) -> Result<()> {
        if handle == 0 || bytes == 0 || !bytes.is_multiple_of(16384) {
            return Err(Error::PROTOCOL);
        }
        if !self.seen.insert(handle) {
            return Err(Error::PROTOCOL);
        }
        self.objects.insert(
            handle,
            Bo {
                bytes,
                cookie: None,
                memory: None,
            },
        );
        Ok(())
    }

    pub fn size(&self, handle: u32) -> Result<u64> {
        self.objects
            .get(&handle)
            .map(|bo| bo.bytes)
            .ok_or(Error::BAD_FD)
    }

    pub fn memory(&self, handle: u32) -> Result<Option<(u64, Arc<M>)>> {
        let bo = self.objects.get(&handle).ok_or(Error::BAD_FD)?;
        Ok(bo.cookie.zip(bo.memory.clone()))
    }

    /// The caller has verified kernel object type, rights and exact grant size.
    /// A racing duplicate BoMap retains the first grant and drops the second.
    pub fn authorize(&mut self, handle: u32, bytes: u64, memory: Arc<M>) -> Result<u64> {
        let bo = self.objects.get_mut(&handle).ok_or(Error::BAD_FD)?;
        if bytes != bo.bytes {
            return Err(Error::PROTOCOL);
        }
        if let Some(cookie) = bo.cookie {
            return Ok(cookie);
        }
        let cookie = self.next_cookie;
        self.next_cookie = cookie
            .checked_add(bytes)
            .and_then(|v| v.checked_add(PAGE))
            .filter(|&v| v <= i64::MAX as u64)
            .ok_or(Error::OVERFLOW)?;
        bo.cookie = Some(cookie);
        bo.memory = Some(memory);
        self.cookies.insert(cookie, handle);
        Ok(cookie)
    }

    pub fn lookup(&self, cookie: u64, bytes: u64) -> Result<(u32, Arc<M>, u64)> {
        if bytes == 0 || !cookie.is_multiple_of(PAGE) || !bytes.is_multiple_of(PAGE) {
            return Err(Error::INVALID);
        }
        let (&base, &handle) = self
            .cookies
            .range(..=cookie)
            .next_back()
            .ok_or(Error::INVALID)?;
        let bo = self.objects.get(&handle).ok_or(Error::BAD_FD)?;
        let offset = cookie.checked_sub(base).ok_or(Error::INVALID)?;
        if offset.checked_add(bytes).is_none_or(|end| end > bo.bytes) {
            return Err(Error::INVALID);
        }
        Ok((handle, bo.memory.clone().ok_or(Error::PROTOCOL)?, offset))
    }

    pub fn close(&mut self, handle: u32) -> Result<()> {
        let bo = self.objects.remove(&handle).ok_or(Error::BAD_FD)?;
        if let Some(cookie) = bo.cookie {
            self.cookies.remove(&cookie);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn duplicate_is_an_alias_and_handles_are_not_reused() {
        let shared = Arc::new(17);
        let mut table = Descriptors::default();
        let first = table.insert(shared.clone(), 0).unwrap();
        let second = table.duplicate(first, 4096).unwrap();
        assert!(Arc::ptr_eq(
            &table.get(first).unwrap(),
            &table.get(second).unwrap()
        ));
        table.close(first).unwrap();
        assert_eq!(*table.get(second).unwrap(), 17);
        assert!(table.get(first).is_err());
        assert!(table.insert(shared, 0).unwrap() > second);
    }

    #[test]
    fn descriptor_exhaustion_does_not_wrap_or_replace_a_connection() {
        let mut table = Descriptors::default();
        let fd = table.insert(Arc::new(1), 0).unwrap();
        assert_eq!(table.duplicate(fd, i32::MAX), Err(Error::TOO_MANY_FILES));
        assert_eq!(*table.get(fd).unwrap(), 1);
        assert_eq!(table.duplicate(fd, -1), Err(Error::INVALID));
    }

    #[test]
    fn cookie_cannot_map_another_bo_or_connection() {
        let mut a = Buffers::default();
        let mut b = Buffers::<u32>::default();
        a.publish(1, 32768).unwrap();
        b.publish(1, 32768).unwrap();
        let cookie = a.authorize(1, 32768, Arc::new(7)).unwrap();
        assert_eq!(*a.lookup(cookie + PAGE, PAGE).unwrap().1, 7);
        assert!(a.lookup(cookie + 32768, PAGE).is_err());
        assert!(b.lookup(cookie, PAGE).is_err());
        assert!(a.lookup(cookie + 1, PAGE).is_err());
        assert!(a.lookup(cookie, u64::MAX).is_err());
    }

    #[test]
    fn grant_mismatch_and_close_do_not_reuse_a_mapping_cookie() {
        let mut table = Buffers::default();
        table.publish(1, 16384).unwrap();
        assert_eq!(table.authorize(1, 32768, Arc::new(1)), Err(Error::PROTOCOL));
        let memory = Arc::new(1);
        let first = table.authorize(1, 16384, memory.clone()).unwrap();
        let held_mapping = table.lookup(first, 16384).unwrap().1;
        assert_eq!(table.authorize(1, 16384, Arc::new(2)).unwrap(), first);
        table.close(1).unwrap();
        assert_eq!(table.publish(1, 16384), Err(Error::PROTOCOL));
        assert!(table.lookup(first, PAGE).is_err());
        assert_eq!(*held_mapping, 1);
        assert!(Arc::ptr_eq(&memory, &held_mapping));
        table.publish(2, 16384).unwrap();
        assert!(table.authorize(2, 16384, Arc::new(3)).unwrap() > first);
    }
}
