//! Concurrent native dispatch for one Unix environment. Kernel requests provide
//! identities and capabilities; this process owns all Unix interpretation.
use crate::{
    Environment,
    account::Account,
    linux,
    loader::Owned,
    object::{Entry, Object},
    process::Process,
    sched::{self, Thread},
};
use alloc::{boxed::Box, collections::VecDeque, sync::Arc, vec::Vec};
use dross_abi::{Error, personality as wire, rights};
use dross_rt::{Handle, sys};
use spin::Mutex;

static ADOPTION: Mutex<()> = Mutex::new(());

struct Envelope {
    bytes: Vec<u8>,
    handles: Vec<Owned>,
    request: wire::Request,
}
struct Work {
    jobs: VecDeque<Envelope>,
    idle: usize,
    stopping: bool,
}
struct Queue {
    work: Mutex<Work>,
    wake: Owned,
    _environment: Arc<Environment>,
}
impl Queue {
    fn enqueue(self: &Arc<Self>, envelope: Envelope) -> Result<(), Error> {
        let mut work = self.work.lock();
        work.jobs.try_reserve(1).map_err(|_| Error::NoMemory)?;
        if work.jobs.len() + 1 > work.idle {
            let queue = self.clone();
            let worker = dross_rt::thread::spawn(u64::MAX, move || queue.worker())?;
            let _ = sys::close(worker);
        }
        work.jobs.push_back(envelope);
        drop(work);
        sys::notify_signal(self.wake.handle(), 1)
    }
    fn worker(&self) {
        loop {
            let envelope = {
                let mut work = self.work.lock();
                if let Some(envelope) = work.jobs.pop_front() {
                    if !work.jobs.is_empty() {
                        let _ = sys::notify_signal(self.wake.handle(), 1);
                    }
                    Some(envelope)
                } else {
                    if work.stopping {
                        let _ = sys::notify_signal(self.wake.handle(), 1);
                        return;
                    }
                    work.idle += 1;
                    None
                }
            };
            if let Some(envelope) = envelope {
                self.dispatch(envelope);
            } else {
                let _ = sys::notify_wait(self.wake.handle(), u64::MAX);
                self.work.lock().idle -= 1;
            }
        }
    }
    fn dispatch(&self, mut envelope: Envelope) {
        let request = envelope.request;
        let result = match request.number {
            wire::SPAWN => self.spawn(&mut envelope),
            wire::NET_REGISTER | wire::MOUNT | wire::IMAGE | wire::PUBLISH => {
                self.control(&mut envelope)
            }
            wire::HANDLE_FD => self.import(&mut envelope),
            _ => self.syscall(envelope),
        };
        if let Err(error) = result {
            dross_rt::sys::log(&alloc::format!(
                "unixd: request {} failed {:?}",
                request.number,
                error
            ));
        }
    }
    fn spawn(&self, envelope: &mut Envelope) -> Result<(), Error> {
        if !(4..=6).contains(&envelope.handles.len()) {
            return Err(Error::InvalidArgs);
        }
        let reply = envelope.handles.remove(0);
        let result = (|| {
            let request = envelope.request;
            let count = request.args[0]
                .checked_add(request.args[1])
                .ok_or(Error::InvalidArgs)?;
            if request.args[0] > 64 << 10 || request.args[1] > 64 << 10 {
                return Err(Error::InvalidArgs);
            }
            let image = Object::adopt(envelope.handles.remove(0).take())?;
            let Object::Memory(image) = image else {
                return Err(Error::WrongType);
            };
            let account = Account::adopt(envelope.handles.remove(0).take())?;
            let endpoint = Object::adopt(envelope.handles.remove(0).take())?;
            let Object::Channel(endpoint) = endpoint else {
                return Err(Error::WrongType);
            };
            Process::set_endpoint(endpoint.clone());
            let packed;
            let arguments = match request.args[2] {
                0 => {
                    if count != (envelope.bytes.len() - wire::REQUEST_BYTES) as u64 {
                        return Err(Error::InvalidArgs);
                    }
                    &envelope.bytes[wire::REQUEST_BYTES..]
                }
                1 => {
                    if envelope.bytes.len() != wire::REQUEST_BYTES || envelope.handles.is_empty() {
                        return Err(Error::InvalidArgs);
                    }
                    let object = Object::adopt(envelope.handles.remove(0).take())?;
                    let Object::Memory(memory) = object else {
                        return Err(Error::WrongType);
                    };
                    if count > memory.size() {
                        return Err(Error::InvalidArgs);
                    }
                    let mut bytes = Vec::new();
                    bytes
                        .try_reserve_exact(count as usize)
                        .map_err(|_| Error::NoMemory)?;
                    bytes.resize(count as usize, 0);
                    memory.read(0, &mut bytes)?;
                    packed = bytes;
                    &packed[..]
                }
                _ => return Err(Error::InvalidArgs),
            };
            if envelope.handles.len() > 1 {
                return Err(Error::InvalidArgs);
            }
            let bootstrap = envelope
                .handles
                .pop()
                .map(|owned| Object::adopt(owned.take()).map(Entry::new))
                .transpose()?;
            let argv = &arguments[..request.args[0] as usize];
            let envp = &arguments[request.args[0] as usize..];
            let process = linux::exec::spawn_served(
                &image,
                argv,
                envp,
                bootstrap,
                Some(account),
                Some(endpoint),
            )?;
            let handle = Owned::new(sys::dup(process.handle(), rights::ALL)?);
            if let Err(error) =
                sys::channel_write(reply.handle(), &0i64.to_le_bytes(), &[handle.handle()])
            {
                process.kill(-1);
                return Err(error);
            }
            let _ = handle.take();
            Ok(())
        })();
        if let Err(error) = result {
            let _ = sys::channel_write(reply.handle(), &(error as i64).to_le_bytes(), &[]);
        }
        result
    }
    fn control(&self, envelope: &mut Envelope) -> Result<(), Error> {
        if envelope.handles.is_empty() {
            return Err(Error::InvalidArgs);
        }
        let reply = envelope.handles.remove(0);
        let result = (|| -> Result<Option<Handle>, Error> {
            let request = envelope.request;
            let proof = envelope.handles.pop().ok_or(Error::AccessDenied)?;
            let info = crate::object::Cap::query(proof.handle())?;
            if info.kind != 8
                || info.flags != 1
                || info.rights & rights::WRITE == 0
                || info.aux1 != 0
                || info.size < 1
            {
                return Err(Error::AccessDenied);
            }
            let body = &envelope.bytes[wire::REQUEST_BYTES..];
            if request.number != wire::NET_REGISTER && request.args[0] != body.len() as u64 {
                return Err(Error::InvalidArgs);
            }
            let path = core::str::from_utf8(body).map_err(|_| Error::InvalidArgs)?;
            match request.number {
                wire::NET_REGISTER | wire::MOUNT => {
                    if envelope.handles.len() != 1 {
                        return Err(Error::InvalidArgs);
                    }
                    let object = Object::adopt(envelope.handles.remove(0).take())?;
                    let Object::Channel(channel) = object else {
                        return Err(Error::WrongType);
                    };
                    if request.number == wire::NET_REGISTER {
                        linux::unix::net::register(channel)?;
                    } else {
                        linux::unix::vfs::mount(path, linux::unix::mount::Mount::new(channel))
                            .map_err(|_| Error::InvalidArgs)?;
                    }
                    Ok(None)
                }
                wire::IMAGE => {
                    if !envelope.handles.is_empty() {
                        return Err(Error::InvalidArgs);
                    }
                    let memory = linux::unix::vfs::program(path).map_err(|_| Error::NotFound)?;
                    Ok(Some(memory.cap().take(
                        rights::READ | rights::MAP | rights::TRANSFER | rights::DUPLICATE,
                    )?))
                }
                wire::PUBLISH => {
                    if envelope.handles.len() != 1 {
                        return Err(Error::InvalidArgs);
                    }
                    let object = Object::adopt(envelope.handles.remove(0).take())?;
                    let Object::Memory(memory) = object else {
                        return Err(Error::WrongType);
                    };
                    let size = if request.args[1] == 0 {
                        memory.size()
                    } else {
                        request.args[1]
                    };
                    if size > memory.size() {
                        return Err(Error::InvalidArgs);
                    }
                    let size = usize::try_from(size).map_err(|_| Error::InvalidArgs)?;
                    let mut data = Vec::new();
                    data.try_reserve_exact(size).map_err(|_| Error::NoMemory)?;
                    data.resize(size, 0);
                    memory.read(0, &mut data)?;
                    let data = Box::leak(data.into_boxed_slice());
                    if let Some(signature) = path.strip_prefix("/sys/firmware/acpi/tables/") {
                        linux::publish_table(signature, data);
                    } else {
                        linux::unix::vfs::import(path, 0o100444, data);
                    }
                    Ok(None)
                }
                _ => Err(Error::InvalidArgs),
            }
        })();
        match result {
            Ok(Some(handle)) => {
                let owned = Owned::new(handle);
                sys::channel_write(reply.handle(), &0i64.to_le_bytes(), &[owned.handle()])?;
                let _ = owned.take();
                Ok(())
            }
            Ok(None) => sys::channel_write(reply.handle(), &0i64.to_le_bytes(), &[]),
            Err(error) => {
                let _ = sys::channel_write(reply.handle(), &(error as i64).to_le_bytes(), &[]);
                Err(error)
            }
        }
    }
    fn import(&self, envelope: &mut Envelope) -> Result<(), Error> {
        if envelope.handles.len() != 5 {
            return Err(Error::InvalidArgs);
        }
        let reply = envelope.handles.remove(0);
        let object = Object::adopt(envelope.handles.remove(0).take())?;
        let process = self.adopt_identities(
            envelope.request,
            envelope.handles.remove(0),
            envelope.handles.remove(0),
            envelope.handles.remove(0),
        )?;
        let thread = process
            .thread_with_tid(envelope.request.tid as u32)
            .ok_or(Error::NotFound)?;
        thread.await_ready();
        let call = Arc::new(linux::call::Call::new(
            sys::dup(reply.handle(), rights::ALL)?,
            envelope.request,
        ));
        let _context = sched::enter_context(thread, call);
        let held = envelope.request.args[0] as u32;
        let result = match object {
            Object::Memory(memory) if held & rights::MAP != 0 => {
                linux::memory_fd(&process, memory, held)
            }
            Object::Notification(notification) if held & rights::WAIT != 0 => {
                linux::notification_fd(&process, notification)
            }
            Object::Channel(channel)
                if held & (rights::READ | rights::WRITE) == rights::READ | rights::WRITE =>
            {
                linux::unix::channel::fd(&process, channel)
            }
            _ => Err(linux::EINVAL),
        };
        let value = match result {
            Ok(value) => value as i64,
            Err(errno) => -errno,
        };
        sys::channel_write(reply.handle(), &value.to_le_bytes(), &[])
    }
    fn adopt_identities(
        &self,
        request: wire::Request,
        process_cap: Owned,
        thread_cap: Owned,
        account_cap: Owned,
    ) -> Result<Arc<Process>, Error> {
        let process_info = sys::process_info(process_cap.handle())?;
        let mut thread_info = [0u64; 6];
        sys::raw(
            87,
            [
                thread_cap.handle().0 as u64,
                thread_info.as_mut_ptr() as u64,
                0,
                0,
                0,
                0,
            ],
        )?;
        if process_info.pid != request.pid
            || thread_info[0] != request.tid
            || thread_info[5] != request.pid
        {
            return Err(Error::AccessDenied);
        }
        if crate::object::Cap::query(process_cap.handle())?.rights != rights::ALL
            || crate::object::Cap::query(thread_cap.handle())?.rights != rights::ALL
        {
            return Err(Error::AccessDenied);
        }
        let _adoption = ADOPTION.lock();
        let process = if let Some(process) = crate::process::find(request.pid as u32) {
            process
        } else {
            let account = Account::adopt(account_cap.take())?;
            let endpoint = match crate::process::default_endpoint() {
                Some(endpoint) => endpoint,
                None => {
                    let raw = sys::raw(
                        dross_abi::sys::PROCESS_SUPERVISOR,
                        [process_cap.handle().0 as u64, 0, 0, 0, 0, 0],
                    )?;
                    let object = Object::adopt(Handle(raw as u32))?;
                    let Object::Channel(endpoint) = object else {
                        return Err(Error::WrongType);
                    };
                    Process::set_endpoint(endpoint.clone());
                    endpoint
                }
            };
            Process::adopt(process_cap.take(), account, endpoint, "linux")?
        };
        if process.thread_with_tid(request.tid as u32).is_none() {
            let thread = Thread::adopt(thread_cap.take(), process.clone())?;
            process.threads.lock().push(thread.clone());
            sched::publish(&thread);
            process.watch();
        }
        Ok(process)
    }
    fn syscall(&self, mut envelope: Envelope) -> Result<(), Error> {
        if envelope.handles.len() != 1 || envelope.bytes.len() != wire::REQUEST_BYTES {
            return Err(Error::InvalidArgs);
        }
        let request = envelope.request;
        let call = Arc::new(linux::call::Call::new(
            envelope.handles.remove(0).take(),
            request,
        ));
        let (process_cap, thread_cap, account_cap) =
            call.identities().map_err(|_| Error::PeerClosed)?;
        let process = self.adopt_identities(
            request,
            Owned::new(sys::dup(process_cap, rights::ALL)?),
            Owned::new(sys::dup(thread_cap, rights::ALL)?),
            Owned::new(sys::dup(account_cap, rights::ALL)?),
        )?;
        let thread = process
            .thread_with_tid(request.tid as u32)
            .ok_or(Error::NotFound)?;
        thread.await_ready();
        let _context = sched::enter_context(thread.clone(), call.clone());
        let mut frame = call.frame().map_err(|_| Error::PeerClosed)?;
        thread.fs_base.store(
            call.tls().map_err(|_| Error::PeerClosed)?,
            core::sync::atomic::Ordering::Release,
        );
        if request.number == wire::FAULT {
            let signal = fault_signal(
                request.args[0],
                process
                    .aspace
                    .lookup(request.args[2])
                    .is_some_and(|(memory, _)| memory.is_paged()),
            );
            linux::unix::signals::send_thread(&process, &thread, signal);
        } else if request.number != wire::UPCALL {
            frame.set_syscall_number(request.number);
            frame.set_syscall_args(request.args);
            let value = linux::syscall(&mut frame);
            frame.set_return_value(value);
        }
        let replacing = call.replacing();
        if !call.completed() && !thread.killed() && !replacing {
            linux::unix::user_return(&mut frame);
        }
        if !call.completed() && !thread.killed() {
            if replacing {
                // Pending signals must observe the committed image, and a vfork
                // parent may resume as soon as replacement is acknowledged.
                if let Err(error) = sys::thread_interrupt(thread.handle()) {
                    process.kill(-1);
                    return Err(error);
                }
            }
            if call
                .finalize(
                    &frame,
                    thread.fs_base.load(core::sync::atomic::Ordering::Acquire),
                )
                .is_err()
            {
                if replacing {
                    process.kill(-1);
                }
                return Err(Error::PeerClosed);
            }
        }
        if call.replaced() {
            if let Some(gate) = linux::unix::state(&process).vfork.lock().take() {
                gate.update(|ready| *ready = true);
            }
        }
        Ok(())
    }
}

pub fn run(service: Handle, environment: Environment) -> Result<(), Error> {
    let service = Owned::new(service);
    linux::set_hostname(&environment.hostname);
    let queue = Arc::new(Queue {
        work: Mutex::new(Work {
            jobs: VecDeque::new(),
            idle: 0,
            stopping: false,
        }),
        wake: Owned::new(sys::notify_create()?),
        _environment: Arc::new(environment),
    });
    loop {
        let mut bytes = alloc::vec![0; dross_abi::MSG_BYTES];
        let mut handles = [Handle(0); dross_abi::MSG_HANDLES];
        let (n, nh) = match sys::channel_read(service.handle(), &mut bytes, &mut handles, u64::MAX)
        {
            Ok(value) => value,
            Err(error) => {
                queue.work.lock().stopping = true;
                let _ = sys::notify_signal(queue.wake.handle(), 1);
                return Err(error);
            }
        };
        let owned = handles[..nh]
            .iter()
            .copied()
            .map(Owned::new)
            .collect::<Vec<_>>();
        bytes.truncate(n);
        let Some(request) = bytes
            .get(..wire::REQUEST_BYTES)
            .and_then(wire::Request::decode)
        else {
            continue;
        };
        if request.number < wire::PUBLISH || matches!(request.number, wire::UPCALL | wire::FAULT) {
            if let Some(reply) = owned.first() {
                let _ =
                    sys::channel_write(reply.handle(), &wire::header(wire::ACCEPT, 0, 0, 0), &[]);
            }
        }
        queue.enqueue(Envelope {
            bytes,
            handles: owned,
            request,
        })?;
    }
}

fn fault_signal(cause: u64, paged: bool) -> u32 {
    #[cfg(not(target_arch = "riscv64"))]
    {
        match cause {
            0 | 16 | 19 => 8,
            6 => 4,
            14 if paged => 7,
            _ => 11,
        }
    }
    #[cfg(target_arch = "riscv64")]
    {
        match cause {
            2 => 4,
            3 => 5,
            0 | 4 | 6 => 7,
            12 | 13 | 15 if paged => 7,
            _ => 11,
        }
    }
}
