//! Unix ABI argument decoding and compatibility adapters.

use super::{R, copy_in, copy_out};
use crate::ipc::Message;
use crate::object::{Entry, Object, get_obj};
use crate::process::Process;
use crate::resource::Kind;
use crate::sched;
use crate::supervisor::{reply_status, unix as personality};
use alloc::{sync::Arc, vec::Vec};
use dross_abi::{Error, rights, sys};

pub(super) fn register(p: &Process, a: [u64; 6]) -> R {
    let t = p.handles.lock();
    let resource = get_obj!(
        t,
        u32::try_from(a[0]).map_err(|_| Error::BadHandle)?,
        Resource,
        rights::WRITE
    )?;
    resource.check(Kind::System, 0, 1)?;
    let endpoint = get_obj!(
        t,
        u32::try_from(a[1]).map_err(|_| Error::BadHandle)?,
        Channel,
        rights::READ | rights::WRITE
    )?;
    let admin = if a[2] == 0 {
        None
    } else {
        Some(get_obj!(
            t,
            u32::try_from(a[2]).map_err(|_| Error::BadHandle)?,
            Channel,
            rights::WRITE
        )?)
    };
    drop(t);
    personality::register(endpoint, admin, resource).map(|_| 0)
}

pub(super) fn admin(p: &Process, n: u64, a: [u64; 6]) -> Result<Message, Error> {
    let control = personality::control().ok_or(Error::BadSyscall)?;
    // Before the table's lock: a copy can wait for a pager.
    let path = match n {
        sys::UNIX_IMAGE => copy_in(p, a[1], a[2])?,
        sys::UNIX_MOUNT => copy_in(p, a[2], a[3])?,
        _ => Vec::new(),
    };
    let t = p.handles.lock();
    let resource = get_obj!(
        t,
        u32::try_from(a[0]).map_err(|_| Error::BadHandle)?,
        Resource,
        rights::WRITE
    )?;
    resource.check(Kind::System, 0, 1)?;
    let mut handles = Vec::new();
    let number = if n == sys::UNIX_IMAGE {
        dross_abi::personality::IMAGE
    } else {
        let entry = t
            .get(u32::try_from(a[1]).map_err(|_| Error::BadHandle)?)?
            .clone();
        if entry.rights & (rights::READ | rights::WRITE | rights::TRANSFER)
            != (rights::READ | rights::WRITE | rights::TRANSFER)
        {
            return Err(Error::AccessDenied);
        }
        if !matches!(entry.object, Object::Channel(_)) {
            return Err(Error::WrongType);
        }
        handles.push(entry);
        if n == sys::UNIX_MOUNT {
            dross_abi::personality::MOUNT
        } else {
            dross_abi::personality::NET_REGISTER
        }
    };
    drop(t);
    let reply = control.call(
        number,
        [path.len() as u64, 0, 0, 0, 0, 0],
        &path,
        handles,
    )?;
    let status = reply_status(&reply)?;
    if status != 0 {
        return Err(Error::from_status(status).unwrap_or(Error::NoResources));
    }
    Ok(reply)
}

pub(super) fn image(p: &Process, a: [u64; 6]) -> Result<Entry, Error> {
    let mut reply = admin(p, sys::UNIX_IMAGE, a)?;
    let entry = reply.handles.pop().ok_or(Error::InvalidArgs)?;
    if !matches!(entry.object, Object::Memory(_)) {
        return Err(Error::WrongType);
    }
    // a[3], if set: where the file's exact length goes (the memory is whole pages); u64::MAX when the
    // Unix server does not say.
    if a[3] != 0 {
        let length = reply.bytes.get(8..16).map_or(u64::MAX, |b| u64::from_le_bytes(b.try_into().unwrap()));
        copy_out(p, a[3], &length.to_le_bytes())?;
    }
    Ok(entry)
}

pub(super) fn handle_fd(p: &Arc<Process>, a: [u64; 6]) -> R {
    let endpoint = p.supervisor_endpoint().ok_or(Error::WrongType)?;
    let t = p.handles.lock();
    let entry = t
        .get(u32::try_from(a[0]).map_err(|_| Error::BadHandle)?)?
        .clone();
    let held = entry.rights;
    drop(t);
    // The object is delegated through this typed adapter; the receiver
    // gets exactly the held rights, never a widened copy.
    let reply = personality::adapter(
        &endpoint,
        dross_abi::personality::HANDLE_FD,
        [
            held as u64,
            p.pid() as u64,
            sched::current().tid as u64,
            0,
            0,
            0,
        ],
        &[],
        alloc::vec![
            entry,
            Entry::new(Object::Process(p.clone())),
            Entry::new(Object::Thread(sched::current())),
            // The adapter funds the caller's work from it and keeps a copy (unixd duplicates it); never ends a job with it.
            Entry::with_rights(Object::Account(p.account.clone()), rights::READ | rights::WRITE | rights::TRANSFER | rights::DUPLICATE)
        ],
    )?;
    let status = reply_status(&reply)?;
    if status < 0 {
        Err(Error::NoResources)
    } else {
        Ok(status as u64)
    }
}

pub(super) fn spawn(p: &Process, n: u64, a: [u64; 6]) -> Result<Entry, Error> {
    let (endpoint, a, served_account) = if n == sys::SPAWN_LINUX_SERVED {
        let t = p.handles.lock();
        let endpoint = get_obj!(
            t,
            u32::try_from(a[0]).map_err(|_| Error::BadHandle)?,
            Channel,
            rights::READ | rights::WRITE | rights::TRANSFER
        )?;
        let account = if a[2] == 0 {
            None
        } else {
            Some(get_obj!(
                t,
                u32::try_from(a[2]).map_err(|_| Error::BadHandle)?,
                Account,
                rights::WRITE | rights::TRANSFER
            )?)
        };
        drop(t);
        let bytes = copy_in(p, a[1], 48)?;
        let mut args = [0; 6];
        for (arg, bytes) in args.iter_mut().zip(bytes.chunks_exact(8)) {
            *arg = u64::from_le_bytes(bytes.try_into().unwrap());
        }
        (Some(endpoint), args, account)
    } else {
        (personality::service(), a, None)
    };
    let (a, selected) = if n == sys::SPAWN_LINUX_IN {
        let account = get_obj!(
            p.handles.lock(),
            u32::try_from(a[0]).map_err(|_| Error::BadHandle)?,
            Account,
            rights::WRITE
        )?;
        let bytes = copy_in(p, a[1], 48)?;
        let mut args = [0u64; 6];
        for (arg, bytes) in args.iter_mut().zip(bytes.chunks_exact(8)) {
            *arg = u64::from_le_bytes(bytes.try_into().unwrap());
        }
        (args, Some(account))
    } else {
        (a, served_account)
    };
    let argv = copy_in(p, a[1], a[2].min(64 << 10))?;
    let envp = copy_in(p, a[3], a[4].min(64 << 10))?;
    let (image, execute, boot) = {
        let mut t = p.handles.lock();
        let image = get_obj!(
            t,
            a[0] as u32,
            Memory,
            if n == sys::SPAWN_LINUX_SERVED {
                rights::READ | rights::MAP | rights::TRANSFER
            } else {
                rights::READ
            }
        )?;
        // The supervisor may map the image executable only if the caller could.
        let execute = t.get(a[0] as u32)?.rights & rights::EXECUTE != 0;
        let boot = if a[5] != 0 {
            Some(t.reserve_transfer(a[5] as u32)?)
        } else {
            None
        };
        (image, execute, boot)
    };
    let child = if let Some(endpoint) = endpoint {
        personality::spawn_remote(
            image,
            execute,
            &argv,
            &envp,
            boot.as_ref().map(|(entry, _)| entry.clone()),
            selected,
            endpoint,
        )
    } else {
        Err(Error::NotFound)
    };
    if let Some((boot, token)) = boot {
        let restore = if child.is_err() {
            Some(boot)
        } else {
            drop(boot);
            None
        };
        let left = p
            .handles
            .lock()
            .finish_transfer(a[5] as u32, token, restore);
        drop(left);
    }
    child
}
