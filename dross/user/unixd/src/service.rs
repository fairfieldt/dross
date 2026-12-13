//! Concurrent native dispatch for one Unix environment. Kernel requests provide
//! identities and capabilities; this process owns all Unix interpretation.
use crate::compat::lock::Mutex;
use crate::{
    Environment,
    account::Account,
    interrupts::Frame,
    linux,
    loader::Owned,
    object::{Entry, Object},
    process::Process,
    sched::{self, Thread},
};
use alloc::{boxed::Box, sync::Arc, vec::Vec};
use core::sync::atomic::{AtomicUsize, Ordering};
use dross_abi::{Error, personality as wire, rights};
use dross_rt::{Handle, sys};

static ADOPTION: Mutex<()> = Mutex::new(());
/// The most any request carries: SPAWN's.
const MAX_HANDLES: usize = 6;

struct Envelope<'a> {
    bytes: &'a [u8],
    handles: Vec<Owned>,
    request: wire::Request,
}
#[repr(align(64))]
struct Idle(AtomicUsize);
/// The most workers that wait on one CPU. Every call blocked in the kernel (a shell's read, a server's poll) holds a
/// worker, a 64 KiB stack and the kernel's for the thread, and the pool kept its peak for the session: the 112 MB
/// VAIO's unixd had 26 threads after its boot, 2.5 MiB of stacks. Taking the last waiting worker starts another.
/// Keep room for two overlapping calls and their spare: a log reader's read and timed futex wait otherwise keep
/// starting and retiring threads even after warmup, moving stacks and page tables under steady load
/// (results/vaio-smp4-soak-20261212). Larger bursts can still grow the pool and give the extra workers back.
const SPARE: usize = 3;
/// Workers wait on the service channel themselves, since a call runs fastest on the caller's CPU, which the caller
/// leaves to its worker when it blocks. Each CPU keeps one waiting, however many are in blocking calls, and no more
/// than `SPARE`: a worker that finishes a call when that many already wait ends.
struct Pool {
    service: Owned,
    idle: Vec<Idle>,
    stopped: Owned,
    legacy_control: bool,
    _environment: Arc<Environment>,
}
impl Pool {
    fn spawn(self: &Arc<Self>, cpu: usize) -> Result<(), Error> {
        let pool = self.clone();
        self.idle[cpu].0.fetch_add(1, Ordering::AcqRel);
        match dross_rt::thread::spawn(cpu as u64, move || pool.worker(cpu)) {
            Ok(worker) => {
                let _ = sys::close(worker);
                Ok(())
            }
            Err(error) => {
                self.idle[cpu].0.fetch_sub(1, Ordering::AcqRel);
                Err(error)
            }
        }
    }
    fn worker(self: Arc<Self>, cpu: usize) {
        let slot = sched::register_worker();
        // Room for a request: most are a call's few dozen bytes, and the rare long one (a spawn's arguments) has
        // MSG_BYTES only while it is served, rather than every worker keeping that much.
        let mut bytes = alloc::vec![0; sys::FIRST_READ_BYTES];
        let mut handles = [Handle(0); MAX_HANDLES];
        let mut finish = None;
        loop {
            let next = sys::personality_next_flags(
                self.service.handle(),
                finish.take(),
                &mut bytes,
                &mut handles,
            );
            let (n, nh, origin) = match next {
                Ok(next) => next,
                Err(Error::PeerClosed) => {
                    let _ = sys::notify_signal(self.stopped.handle(), 1);
                    return;
                }
                // A long request, still queued.
                Err(Error::BufferTooSmall) if bytes.len() < dross_abi::MSG_BYTES => {
                    if bytes.try_reserve_exact(dross_abi::MSG_BYTES - bytes.len()).is_ok() {
                        bytes.resize(dross_abi::MSG_BYTES, 0);
                    } else {
                        sys::yield_now();
                    }
                    continue;
                }
                // Out of something for now. The call above has been finished, and the next request can wait.
                Err(_) => {
                    sys::yield_now();
                    continue;
                }
            };
            // Without this another worker may never come to take the request that ends this one's wait. A call that
            // can't get one still runs, and those behind it time out as they would for a stopped service.
            if self.idle[cpu].0.fetch_sub(1, Ordering::AcqRel) == 1 {
                let _ = self.spawn(cpu);
            }
            finish = self.dispatch(&bytes[..n], &handles[..nh], origin);
            if bytes.len() > sys::FIRST_READ_BYTES {
                bytes.truncate(sys::FIRST_READ_BYTES);
                bytes.shrink_to_fit();
            }
            let wait = self.idle[cpu].0.fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| (n < SPARE).then_some(n + 1));
            if wait.is_err() {
                // Enough wait already: finish the call as PERSONALITY_NEXT would (the reply, then the channel closed)
                // and end.
                if let Some((reply, value)) = finish.take() {
                    let _ = sys::channel_write(reply, &wire::header(wire::COMPLETE, value, 0, 0), &[]);
                    let _ = sys::close(reply);
                }
                sched::unregister_worker(slot);
                return;
            }
        }
    }
    fn dispatch(&self, bytes: &[u8], handles: &[Handle], origin: u64) -> Option<(Handle, u64)> {
        let Some(request) = bytes
            .get(..wire::REQUEST_BYTES)
            .and_then(wire::Request::decode)
        else {
            for handle in handles {
                let _ = sys::close(*handle);
            }
            return None;
        };
        let mut owned = handles.iter().copied().map(Owned::new);
        let result = if origin == wire::NEXT_FORWARDED {
            let Some(reply) = owned.next() else {
                return None;
            };
            self.syscall(reply, bytes, request, true)
        } else {
            let mut envelope = Envelope {
                bytes,
                handles: owned.collect(),
                request,
            };
            if request.number != wire::BORROW
                && (request.number < wire::UNMOUNT
                    || matches!(request.number, wire::UPCALL | wire::FAULT))
            {
                if let Some(reply) = envelope.handles.first() {
                    let _ = sys::channel_write(
                        reply.handle(),
                        &wire::header(wire::ACCEPT, 0, 0, 0),
                        &[],
                    );
                }
            }
            match request.number {
                wire::SPAWN => self.spawn_process(&mut envelope).map(|_| None),
                wire::NET_REGISTER | wire::MOUNT | wire::IMAGE | wire::PUBLISH | wire::UNMOUNT => {
                    if self.legacy_control {
                        Self::control(&mut envelope, true).map(|_| None)
                    } else {
                        if let Some(reply) = envelope.handles.first() {
                            let _ = sys::channel_write(reply.handle(), &(Error::AccessDenied as i64).to_le_bytes(), &[]);
                        }
                        Err(Error::AccessDenied)
                    }
                }
                wire::BORROW | wire::HANDLE_FD => self.import(&mut envelope, origin).map(|_| None),
                _ if envelope.handles.len() == 1 && envelope.bytes.len() == wire::REQUEST_BYTES => {
                    self.syscall(envelope.handles.remove(0), bytes, request, false)
                }
                _ => Err(Error::InvalidArgs),
            }
        };
        match result {
            Ok(finish) => finish,
            // init looks for each service's shipped build every few seconds; no file is the usual answer, and
            // logging it pushed everything else out of the kernel log.
            Err(Error::NotFound) if request.number == wire::IMAGE => None,
            Err(error) => {
                dross_rt::sys::log(&alloc::format!(
                    "unixd: request {} failed {:?}",
                    request.number,
                    error
                ));
                None
            }
        }
    }
    fn spawn_process(&self, envelope: &mut Envelope) -> Result<(), Error> {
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
    fn control(envelope: &mut Envelope, legacy: bool) -> Result<(), Error> {
        if envelope.handles.is_empty() {
            return Err(Error::InvalidArgs);
        }
        let reply = envelope.handles.remove(0);
        // An image's file length, sent after the status.
        let mut length = None;
        let extended_unmount = envelope.request.number == wire::UNMOUNT && envelope.request.args[1] != 0;
        let mut filesystem_status = 0i64;
        let result = (|| -> Result<Option<Handle>, Error> {
            let request = envelope.request;
            if legacy {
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
            } else if request.pid != 0 || request.tid != 0 || request.args[2..] != [0; 4] {
                return Err(Error::InvalidArgs);
            }
            let body = &envelope.bytes[wire::REQUEST_BYTES..];
            if (!legacy || request.number != wire::NET_REGISTER) && request.args[0] != body.len() as u64 {
                return Err(Error::InvalidArgs);
            }
            let path = core::str::from_utf8(body).map_err(|_| Error::InvalidArgs)?;
            match request.number {
                wire::TERMINATE if !legacy => {
                    if !body.is_empty() || request.args[1] != 0 || envelope.handles.len() != 1 {
                        return Err(Error::InvalidArgs);
                    }
                    let attached = sys::process_info(envelope.handles[0].handle())?;
                    if attached.pid == 0 || attached.threads == 0 {
                        return Err(Error::NotFound);
                    }
                    // The kernel identifies the attached process. The registry
                    // contains only processes managed by this instance.
                    let process = crate::process::find(attached.pid as u32)
                        .filter(|process| process.linux.is_some())
                        .ok_or(Error::NotFound)?;
                    if sys::process_info(process.handle())?.started_ns != attached.started_ns {
                        return Err(Error::NotFound);
                    }
                    linux::unix::signals::send(&process, 15);
                    Ok(None)
                }
                wire::UNMOUNT => {
                    if !envelope.handles.is_empty() || request.args[2..].iter().any(|&arg| arg != 0) {
                        return Err(Error::InvalidArgs);
                    }
                    let limit = sys::clock().saturating_add(wire::UNMOUNT_NS);
                    let deadline = if extended_unmount { request.args[1].min(limit) } else { limit };
                    if let Err(error) = linux::unix::vfs::unmount_all(deadline) {
                        filesystem_status = error.filesystem_status();
                        return Err(error.status());
                    }
                    Ok(None)
                }
                wire::NET_REGISTER | wire::MOUNT => {
                    if envelope.handles.len() != 1
                        || (!legacy && (request.args[1] != 0
                            || (request.number == wire::NET_REGISTER && !body.is_empty())
                            || (request.number == wire::MOUNT && (!path.starts_with('/') || path.as_bytes().contains(&0)))))
                    {
                        return Err(Error::InvalidArgs);
                    }
                    let info = crate::object::Cap::query(envelope.handles[0].handle())?;
                    if info.rights & (rights::READ | rights::WRITE) != rights::READ | rights::WRITE {
                        return Err(Error::AccessDenied);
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
                    let (memory, bytes) = linux::unix::vfs::program(path).map_err(|_| Error::NotFound)?;
                    length = Some(bytes);
                    // EXECUTE where the image has it (a root file's own pages: the root's grant has it), so that
                    // starting it maps its read-only segments from those pages (exec.rs) rather than copying them.
                    let execute = memory.cap().info.rights & rights::EXECUTE;
                    Ok(Some(memory.cap().take(
                        rights::READ | rights::MAP | rights::TRANSFER | rights::DUPLICATE | execute,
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
        if extended_unmount {
            let status = result.as_ref().err().map_or(0, |&error| error as i64);
            let mut bytes = [0; 16];
            bytes[..8].copy_from_slice(&status.to_le_bytes());
            bytes[8..].copy_from_slice(&filesystem_status.to_le_bytes());
            sys::channel_write(reply.handle(), &bytes, &[])?;
            return result.map(|_| ());
        }
        match result {
            Ok(Some(handle)) => {
                let owned = Owned::new(handle);
                let mut answer = alloc::vec::Vec::from(0i64.to_le_bytes());
                if let Some(bytes) = length { answer.extend_from_slice(&bytes.to_le_bytes()); }
                sys::channel_write(reply.handle(), &answer, &[owned.handle()])?;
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
    fn import(&self, envelope: &mut Envelope, origin: u64) -> Result<(), Error> {
        if envelope.handles.is_empty() {
            return Err(Error::InvalidArgs);
        }
        let reply = envelope.handles.remove(0);
        let request = envelope.request;
        let borrow = request.number == wire::BORROW;
        let result = (|| {
            if borrow {
                if origin != wire::NEXT_BORROWED {
                    return Err(Error::AccessDenied);
                }
                if request.args[0] != wire::IMPORT_FD {
                    return Err(Error::NotSupported);
                }
            }
            let count = if borrow { 1 } else { 4 };
            if envelope.handles.len() != count || envelope.bytes.len() != wire::REQUEST_BYTES {
                return Err(Error::InvalidArgs);
            }
            let owned = envelope.handles.remove(0);
            // The capability itself supplies the rights ceiling.
            let held = crate::object::Cap::query(owned.handle())?.rights;
            let object = Object::adopt(owned.take())?;
            let thread = if borrow {
                // The kernel stamped both IDs and routed this to the caller's
                // enrollment. A borrow cannot enroll an unfamiliar process.
                sched::known(request.tid as u32)
                    .filter(|thread| thread.process.as_ref().is_some_and(|p| u64::from(p.pid()) == request.pid))
                    .or_else(|| {
                        // spawn_with_actions holds the thread list across the
                        // kernel start and insertion into that list. The new
                        // thread can reach us before the ready index is filled.
                        crate::process::find(request.pid as u32)?
                            .thread_with_tid(request.tid as u32)
                    })
                    .ok_or(Error::NotFound)?
            } else {
                let process = self.adopt_identities(
                    request,
                    envelope.handles.remove(0),
                    envelope.handles.remove(0),
                    envelope.handles.remove(0),
                )?;
                process.thread_with_tid(request.tid as u32).ok_or(Error::NotFound)?
            };
            let process = thread.process.clone().ok_or(Error::NotFound)?;
            thread.await_ready();
            // This import only publishes an fd in the authenticated process's table and replies
            // on the supplied channel. It does not run a syscall or access guest memory.
            let file = match object {
                Object::Memory(memory) if held & rights::MAP != 0 => {
                    linux::fs::memory_file(memory, held)
                }
                Object::Notification(notification) if held & rights::WAIT != 0 => {
                    linux::fs::notification_file(notification)
                }
                Object::Channel(channel)
                    if held & (rights::READ | rights::WRITE) == rights::READ | rights::WRITE =>
                {
                    linux::unix::channel::file(channel)
                }
                _ => return Err(Error::AccessDenied),
            };
            linux::fs::publish_import(&process, file, |fd| {
                sys::channel_write(reply.handle(), &fd.to_le_bytes(), &[]).map_err(|_| linux::EIO)
            })
            .map_err(|_| Error::NoResources)
        })();
        if let Err(error) = result {
            let value = if borrow { error as i64 } else { -linux::EINVAL };
            let _ = sys::channel_write(reply.handle(), &value.to_le_bytes(), &[]);
        }
        result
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
    /// A forwarded call from a thread already known here needs nothing from the stopped caller until it reads or
    /// writes memory or takes a signal, and leaves the caller's context alone unless it says otherwise.
    fn syscall(
        &self,
        reply: Owned,
        bytes: &[u8],
        request: wire::Request,
        forwarded: bool,
    ) -> Result<Option<(Handle, u64)>, Error> {
        let call = Arc::new(linux::call::Call::new(reply.take(), request));
        let known = if forwarded {
            sched::known(request.tid as u32).filter(|thread| {
                thread
                    .process
                    .as_ref()
                    .is_some_and(|p| p.pid() as u64 == request.pid)
            })
        } else {
            None
        };
        let thread = match known {
            Some(thread) => thread,
            None => {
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
                thread
            }
        };
        let process = thread.process.clone().ok_or(Error::NotFound)?;
        let _context = sched::enter_context(thread.clone(), call.clone());
        let context = if forwarded {
            wire::decode_context(bytes)
        } else {
            None
        };
        let mut frame = match &context {
            Some(words) => {
                Frame::from_words(words[..dross_abi::task::REGISTER_WORDS].try_into().unwrap())
            }
            None => call.frame().map_err(|_| Error::PeerClosed)?,
        };
        // RISC-V user code may change TP without making a native TLS call.
        // Refresh it even when the authenticated identity is already known.
        let entered_tls = match &context {
            Some(words) => words[dross_abi::task::REGISTER_WORDS],
            None => call.tls().map_err(|_| Error::PeerClosed)?,
        };
        thread.fs_base.store(entered_tls, Ordering::Release);
        let entered = frame;
        if request.number == wire::FAULT {
            let signal = fault_signal(
                request.args[0],
                process
                    .aspace
                    .lookup(request.args[2])
                    .is_some_and(|(memory, _)| memory.is_paged()),
            );
            thread.linux_signals.lock().fault = Some((signal, request.args[2], request.args[0]));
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
            let tls = thread.fs_base.load(Ordering::Acquire);
            if context
                .as_ref()
                .is_some_and(|words| !replacing && words[dross_abi::task::REGISTER_WORDS] == tls)
            {
                // Only the result changed: the caller goes on with its own registers and FPU state.
                let mut expected = entered;
                expected.set_return_value(frame.return_value());
                if expected.words() == frame.words() {
                    return Ok(Some((call.release(), frame.return_value())));
                }
            }
            if replacing {
                // Pending signals must observe the committed image, and a vfork
                // parent may resume as soon as replacement is acknowledged.
                if let Err(error) = sys::thread_interrupt(thread.handle()) {
                    process.kill(-1);
                    return Err(error);
                }
                linux::unix::state(&process)
                    .vfork_ending
                    .store(true, Ordering::Release);
            }
            if call.finalize(&frame, tls).is_err() {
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
        Ok(None)
    }
}

/// Control traffic has its own receiver and never enters the syscall/spawn
/// dispatcher. Closing this endpoint leaves the launch service usable.
fn serve_admin(admin: Owned) {
    let mut bytes = alloc::vec![0; dross_abi::MSG_BYTES];
    let mut handles = [Handle(0); MAX_HANDLES];
    loop {
        match sys::personality_next_flags(admin.handle(), None, &mut bytes, &mut handles) {
            Ok((n, nh, origin)) => {
                let handles = handles[..nh].iter().copied().map(Owned::new).collect::<Vec<_>>();
                let bytes = &bytes[..n];
                let request = bytes.get(..wire::REQUEST_BYTES).and_then(wire::Request::decode);
                if let Some(request) = request.filter(|_| origin == 0) {
                    let mut envelope = Envelope { bytes, handles, request };
                    // The controller can change this instance. It cannot
                    // impersonate a stopped caller or launch a process here.
                    let _ = Pool::control(&mut envelope, false);
                }
            }
            Err(Error::PeerClosed) => return,
            Err(_) => sys::yield_now(),
        }
    }
}

pub fn run(service: Handle, admin: Option<Handle>, environment: Environment) -> Result<(), Error> {
    let service = Owned::new(service);
    let admin = admin.map(Owned::new);
    linux::set_hostname(&environment.hostname);
    let idle = (0..sys::cpu_count())
        .map(|_| Idle(AtomicUsize::new(0)))
        .collect();
    let pool = Arc::new(Pool {
        service,
        idle,
        stopped: Owned::new(sys::notify_create()?),
        legacy_control: admin.is_none(),
        _environment: Arc::new(environment),
    });
    for cpu in 0..pool.idle.len() {
        pool.spawn(cpu)?;
    }
    if let Some(admin) = admin {
        let worker = dross_rt::thread::spawn(u64::MAX, move || serve_admin(admin))?;
        let _ = sys::close(worker);
    }
    sys::notify_wait(pool.stopped.handle(), u64::MAX)?;
    Err(Error::PeerClosed)
}

fn fault_signal(cause: u64, paged: bool) -> u32 {
    // ESR_EL1: exception class, then the abort's status code.
    #[cfg(target_arch = "aarch64")]
    {
        match cause >> 26 {
            // PC or SP alignment.
            0x22 | 0x26 => 7,
            // BRK.
            0x3c => 5,
            // Floating-point exception.
            0x2c => 8,
            // Instruction or data abort.
            0x20 | 0x24 if cause & 0x3f == 0x21 => 7,
            0x20 | 0x24 if paged => 7,
            0x20 | 0x24 => 11,
            _ => 4,
        }
    }
    #[cfg(target_arch = "x86_64")]
    {
        match cause {
            0 | 16 | 19 => 8,
            6 => 4,
            14 if paged => 7,
            _ => 11,
        }
    }
    // The exception's vector, as Linux sends them: divide and x87 errors, debug and breakpoint traps, invalid
    // opcode, a missing segment, stack and alignment faults, then page faults (and general protection, with
    // everything else) as on x86-64.
    #[cfg(target_arch = "x86")]
    {
        match cause {
            0 | 16 | 19 => 8,
            1 | 3 => 5,
            6 => 4,
            11 | 12 | 17 => 7,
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
