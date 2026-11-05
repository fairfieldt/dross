//! Successful bootstrap sends MOVE their attachments; successful spawn MOVEs
//! the bootstrap. Commit each owner before the next syscall can reuse its slot.
extern crate alloc;
use alloc::vec::Vec;
pub trait Moved {
    fn commit(self);
}
pub trait Launch {
    type Handle: Moved;
    type Error;
    fn send(&mut self) -> Result<Self::Handle, Self::Error>;
    fn spawn(&mut self, bootstrap: &Self::Handle) -> Result<Self::Handle, Self::Error>;
}
pub fn launch<L: Launch>(ops: &mut L, attachments: Vec<L::Handle>) -> Result<L::Handle, L::Error> {
    let bootstrap = ops.send()?;
    // A failed send restores the original handles. Success consumes them;
    // dropping a stale numeric owner after spawn could close the new process.
    for owner in attachments {
        owner.commit();
    }
    let process = ops.spawn(&bootstrap)?;
    // Spawn failure restores this owner. Success consumes it, and its slot may
    // already be the returned process's slot. Disarm without another syscall.
    bootstrap.commit();
    Ok(process)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{cell::RefCell, collections::BTreeMap, rc::Rc};
    #[derive(Clone, Debug, PartialEq, Eq)]
    enum Object {
        Child,
        Bootstrap,
        Process,
        Unrelated,
    }
    #[derive(Default)]
    struct Kernel {
        handles: BTreeMap<u32, Object>,
        closed: Vec<u32>,
        transferred: usize,
        queued: usize,
        child_owned: usize,
        released: usize,
        boot: Option<u32>,
    }
    impl Kernel {
        fn add(&mut self, object: Object) -> u32 {
            let mut id = 1;
            while self.handles.contains_key(&id) {
                id += 1;
            }
            self.handles.insert(id, object);
            id
        }
    }
    struct Handle {
        id: u32,
        kernel: Rc<RefCell<Kernel>>,
        live: bool,
    }
    impl Drop for Handle {
        fn drop(&mut self) {
            if self.live {
                let mut k = self.kernel.borrow_mut();
                let object = k
                    .handles
                    .remove(&self.id)
                    .expect("stale owner closed a moved/reused slot");
                if object == Object::Bootstrap {
                    k.released += k.queued;
                    k.queued = 0;
                }
                k.closed.push(self.id);
            }
        }
    }
    impl Moved for Handle {
        fn commit(mut self) {
            self.live = false;
        }
    }
    struct Fake {
        kernel: Rc<RefCell<Kernel>>,
        attached: Vec<u32>,
        send_error: bool,
        spawn_error: bool,
    }
    impl Fake {
        fn new(children: usize) -> (Self, Vec<Handle>) {
            let kernel = Rc::new(RefCell::new(Kernel::default()));
            let mut owners = Vec::new();
            let mut attached = Vec::new();
            for _ in 0..children {
                let id = kernel.borrow_mut().add(Object::Child);
                attached.push(id);
                owners.push(Handle {
                    id,
                    kernel: kernel.clone(),
                    live: true,
                });
            }
            (
                Self {
                    kernel,
                    attached,
                    send_error: false,
                    spawn_error: false,
                },
                owners,
            )
        }
    }
    impl Launch for Fake {
        type Handle = Handle;
        type Error = &'static str;
        fn send(&mut self) -> Result<Handle, Self::Error> {
            if self.send_error {
                return Err("send");
            }
            let mut k = self.kernel.borrow_mut();
            // Allocate bootstrap before moving attachments, like Builder.send.
            let id = k.add(Object::Bootstrap);
            k.boot = Some(id);
            for h in &self.attached {
                assert_eq!(k.handles.remove(h), Some(Object::Child));
                k.transferred += 1;
                k.queued += 1;
            }
            Ok(Handle {
                id,
                kernel: self.kernel.clone(),
                live: true,
            })
        }
        fn spawn(&mut self, boot: &Handle) -> Result<Handle, Self::Error> {
            let mut k = self.kernel.borrow_mut();
            assert_eq!(k.handles.get(&boot.id), Some(&Object::Bootstrap));
            if self.spawn_error {
                // An unrelated allocation may reuse a moved child slot even
                // when spawn fails. Restored bootstrap owns the queued child.
                k.add(Object::Unrelated);
                return Err("spawn");
            }
            k.handles.remove(&boot.id);
            k.child_owned += k.queued;
            k.queued = 0;
            let id = k.add(Object::Process);
            Ok(Handle {
                id,
                kernel: self.kernel.clone(),
                live: true,
            })
        }
    }
    #[test]
    fn returned_process_can_reuse_moved_child_slot_without_being_closed() {
        let (mut ops, owners) = Fake::new(1);
        let moved = owners[0].id;
        let process = launch(&mut ops, owners).unwrap();
        assert_eq!(process.id, moved);
        assert!(ops.kernel.borrow().closed.is_empty());
        assert_eq!(ops.kernel.borrow().transferred, 1);
        assert_eq!(ops.kernel.borrow().child_owned, 1);
        assert_eq!(
            ops.kernel.borrow().handles.get(&process.id),
            Some(&Object::Process)
        );
        drop(process);
        assert_eq!(ops.kernel.borrow().closed, [moved]);
    }
    #[test]
    fn returned_process_can_reuse_consumed_bootstrap_slot() {
        let (mut ops, owners) = Fake::new(0);
        let process = launch(&mut ops, owners).unwrap();
        assert_eq!(Some(process.id), ops.kernel.borrow().boot);
        assert!(ops.kernel.borrow().closed.is_empty());
        drop(process);
        assert_eq!(ops.kernel.borrow().closed.len(), 1);
    }
    #[test]
    fn failed_send_keeps_and_closes_original_owners_once() {
        let (mut ops, owners) = Fake::new(2);
        ops.send_error = true;
        assert!(matches!(launch(&mut ops, owners), Err("send")));
        let k = ops.kernel.borrow();
        assert!(k.handles.is_empty());
        assert_eq!(k.closed, [1, 2]);
        assert_eq!(k.transferred, 0);
    }
    #[test]
    fn failed_spawn_closes_restored_bootstrap_and_never_reused_attachment_slot() {
        let (mut ops, owners) = Fake::new(1);
        ops.spawn_error = true;
        assert!(matches!(launch(&mut ops, owners), Err("spawn")));
        let k = ops.kernel.borrow();
        assert_eq!(k.handles.get(&1), Some(&Object::Unrelated));
        assert_eq!(k.closed, [2]);
        assert_eq!(k.transferred, 1);
        assert_eq!(k.queued, 0);
        assert_eq!(k.released, 1);
    }
}
