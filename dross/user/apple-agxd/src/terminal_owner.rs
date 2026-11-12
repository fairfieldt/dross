// SPDX-License-Identifier: GPL-2.0-or-later
//! Private init-owned endpoint. Public factory/renderer packets cannot select
//! this operation. A receipt proves admission closure and retained custody only.
use crate::{
    broker::{Broker, Native, Transport},
    service::Backend,
};
use core::mem::ManuallyDrop;
use dross_rt::{
    Error, Handle,
    bootstrap::Bootstrap,
    owned::{Channel, OwnedHandle, Untyped},
    sys,
};
use powerd::retained::{self, Reply, Route, Status};
pub(crate) struct Endpoint {
    channel: ManuallyDrop<Channel>,
    committed: bool,
}
impl Endpoint {
    pub fn from_boot(boot: &mut Bootstrap) -> Result<Option<Self>, Error> {
        let Some(index) = boot
            .handles
            .iter()
            .position(|(name, _)| name == "terminal-retained")
        else {
            return Ok(None);
        };
        let raw = boot.handles[index].1;
        if boot
            .handles
            .iter()
            .enumerate()
            .any(|(i, (name, h))| i != index && (name == "terminal-retained" || *h == raw))
        {
            return Err(Error::InvalidArgs);
        }
        let (_, raw) = boot.handles.swap_remove(index);
        let owned = unsafe { OwnedHandle::<Untyped>::from_raw(raw) };
        let channel = Native::adopt(owned).map_err(|_| Error::AccessDenied)?;
        Ok(Some(Self {
            channel: ManuallyDrop::new(channel),
            committed: false,
        }))
    }
    /// A testable actual owner boundary. Its sole owner thread serializes this
    /// check before Hardware::owner_step or any Broker receive/progress/reclaim.
    pub fn step<B: Backend, T: Transport<B::BoMemory>>(
        &mut self,
        broker: &mut Broker<B, T>,
    ) -> bool {
        if self.committed {
            return true;
        }
        let before = sys::clock();
        let mut bytes = [0; retained::BYTES];
        let mut handles = [Handle(0); dross_rt::abi::MSG_HANDLES];
        let request = match sys::channel_read(
            self.channel.as_handle().as_raw(),
            &mut bytes,
            &mut handles,
            0,
        ) {
            Err(Error::TimedOut | Error::ShouldWait) => return false,
            Ok((n, h)) => {
                // Malformed private input seals conservatively. Unexpected
                // attachments stay in the retained Process table as custody.
                retained::decode(&bytes[..n], h, Route::Agx)
            }
            Err(_) => None,
        };
        // On a lost/malformed private authority retain an unknown terminal
        // epoch. Never invent an epoch or resume after an uncertain commit.
        self.committed = true;
        let epoch = request.map(|r| r.epoch);
        let sealed = broker.terminal_seal(epoch).is_ok();
        if let Some(request) = request {
            let status = if !sealed {
                Status::Busy
            } else if {
                let now = sys::clock();
                now >= before && retained::current(request, now)
            } {
                Status::CustodySealed
            } else {
                Status::TimedOut
            };
            let _ = sys::channel_write(
                self.channel.as_handle().as_raw(),
                &Reply {
                    epoch: request.epoch,
                    status,
                }
                .encode(Route::Agx),
                &[],
            );
        }
        true
    }
}
impl Drop for Endpoint {
    fn drop(&mut self) {
        if !self.committed {
            unsafe { ManuallyDrop::drop(&mut self.channel) }
        }
    }
}
