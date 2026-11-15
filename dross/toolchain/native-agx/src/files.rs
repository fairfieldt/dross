//! Private DRM open-file lifetime over one already admitted renderer channel.
//! No implicit VM sharing is used. A new owner connection is made only when the
//! owner restarted (apple-agxd RESTART.md) and the program holds a factory.
use crate::{
    Error, Result,
    client::{Connection, Transport},
    descriptors::Descriptors,
};
use apple_agx_service::wire::{self, Bind, Hello, Reply, Request};
use std::{
    sync::{Arc, Condvar, Mutex},
    time::{Duration, Instant},
};

/// How long a file's final close may take, its destroy requests included. Retiring a queue serializes firmware
/// round trips in agxd and took up to about 0.9 s at a session end on hallow, where 1 s for the whole close ran
/// out mid-QueueDestroy and windowd kept custody instead of exiting
/// (results/apple-m2/session/run-274-6834bded/kmsg-follow-boot4.log, 379.8-380.3 s).
const CLOSE_NS: u64 = 8_000_000_000;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Kind {
    Queue,
    Object,
    Vm,
    Sync,
    Bo,
}
impl Kind {
    fn order(self) -> u8 {
        match self {
            Self::Queue => 0,
            Self::Object => 1,
            Self::Vm => 2,
            Self::Sync => 3,
            Self::Bo => 4,
        }
    }
    fn destroy(self, id: u32) -> Request {
        match self {
            Self::Queue => Request::QueueDestroy { queue: id },
            Self::Object => Request::ObjectUnbind { object: id },
            Self::Vm => Request::VmDestroy { vm: id },
            Self::Sync => Request::SyncDestroy { sync: id },
            Self::Bo => Request::BoClose { bo: id },
        }
    }
    fn created(self, reply: &Reply) -> Result<u32> {
        let id = match (self, reply) {
            (Self::Queue, Reply::QueueCreated(id))
            | (Self::Object, Reply::ObjectBound(id))
            | (Self::Vm, Reply::VmCreated(id))
            | (Self::Sync, Reply::SyncCreated(id)) => *id,
            (Self::Bo, Reply::BoCreated { bo, .. }) => *bo,
            _ => return Err(Error::PROTOCOL),
        };
        if id == 0 {
            Err(Error::PROTOCOL)
        } else {
            Ok(id)
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Phase {
    Open,
    Closing,
    Closed,
    Retained,
}
#[derive(Clone, Copy)]
struct Resource {
    ticket: u64,
    kind: Kind,
    // Reserved before a create RPC. Only a correlated successful owner reply
    // supplies an ID. Lost replies must never invent a name to destroy.
    id: Option<u32>,
}
struct State {
    phase: Phase,
    in_flight: usize,
    next: u64,
    resources: Vec<Resource>,
    held: Held,
}
/// Unbind-only VmBinds, and the BO closes that come with them, held to go to the owner together before this
/// file's next other call (`Operation::flush`). Each VmBind change costs the owner a pass over the whole VM, so a
/// program freeing its buffers one by one (Quake's vid_recreate frees about 1,100) paid that once per buffer.
#[derive(Default)]
struct Held {
    unbinds: Vec<(u32, Bind)>,
    closes: Vec<u32>,
}
#[derive(Clone, Copy)]
enum Effect {
    None,
    Create { ticket: u64, kind: Kind },
    Destroy { kind: Kind, id: u32 },
}
impl State {
    fn owns(&self, kind: Kind, id: u32) -> Result<()> {
        if self
            .resources
            .iter()
            .any(|r| r.kind == kind && r.id == Some(id))
        {
            Ok(())
        } else {
            Err(Error::BAD_FD)
        }
    }
    fn prepare(&mut self, request: &Request, anchor: bool) -> Result<Effect> {
        if !matches!(self.phase, Phase::Open | Phase::Closing) {
            return Err(Error::NO_DEVICE);
        }
        let create = match request {
            Request::GetCap { .. } | Request::GetParams { .. } | Request::GetTime => {
                return Ok(Effect::None);
            }
            _ if anchor => return Err(Error::ACCESS),
            Request::Hello | Request::BoMap { .. } => return Err(Error::INVALID),
            Request::VmCreate { .. } => Some(Kind::Vm),
            Request::BoCreate { vm, .. } | Request::BoImport { vm, .. } => {
                if *vm != 0 {
                    self.owns(Kind::Vm, *vm)?;
                }
                Some(Kind::Bo)
            }
            Request::QueueCreate { vm, .. } => {
                self.owns(Kind::Vm, *vm)?;
                Some(Kind::Queue)
            }
            Request::ObjectBind { bo, .. } => {
                self.owns(Kind::Bo, *bo)?;
                Some(Kind::Object)
            }
            Request::SyncCreate { .. } => Some(Kind::Sync),
            Request::VmDestroy { vm } => return self.destroy(Kind::Vm, *vm),
            Request::BoClose { bo } => return self.destroy(Kind::Bo, *bo),
            Request::QueueDestroy { queue } => return self.destroy(Kind::Queue, *queue),
            Request::ObjectUnbind { object } => return self.destroy(Kind::Object, *object),
            Request::SyncDestroy { sync } => return self.destroy(Kind::Sync, *sync),
            Request::VmBind { vm, binds } => {
                self.owns(Kind::Vm, *vm)?;
                for bind in binds {
                    if bind.bo != 0 {
                        self.owns(Kind::Bo, bind.bo)?;
                    }
                }
                None
            }
            Request::Submit { queue, syncs, .. } => {
                self.owns(Kind::Queue, *queue)?;
                for sync in syncs {
                    self.owns(Kind::Sync, sync.point.handle)?;
                }
                // Flat command bytes remain validated by the actual owner. A
                // local File is a cleanup scope, not a new security boundary
                // inside this already-authorized renderer connection.
                None
            }
            Request::SyncSignal { points, .. } | Request::SyncWait { points, .. } => {
                for point in points {
                    self.owns(Kind::Sync, point.handle)?;
                }
                None
            }
            Request::SyncTransfer {
                source,
                destination,
            } => {
                self.owns(Kind::Sync, source.handle)?;
                self.owns(Kind::Sync, destination.handle)?;
                None
            }
            Request::SyncReset { handles } | Request::SyncQuery { handles, .. } => {
                for handle in handles {
                    self.owns(Kind::Sync, *handle)?;
                }
                None
            }
        };
        if let Some(kind) = create {
            self.resources
                .try_reserve(1)
                .map_err(|_| Error::NO_MEMORY)?;
            let ticket = self.next;
            self.next = ticket.checked_add(1).ok_or(Error::OVERFLOW)?;
            self.resources.push(Resource {
                ticket,
                kind,
                id: None,
            });
            Ok(Effect::Create { ticket, kind })
        } else {
            Ok(Effect::None)
        }
    }
    fn destroy(&self, kind: Kind, id: u32) -> Result<Effect> {
        self.owns(kind, id)?;
        Ok(Effect::Destroy { kind, id })
    }
    fn finish(&mut self, effect: Effect, reply: &Result<Reply>, lost: bool) -> Result<()> {
        match effect {
            Effect::None => {}
            Effect::Create { ticket, kind } => {
                let index = self
                    .resources
                    .iter()
                    .position(|r| r.ticket == ticket)
                    .ok_or(Error::PROTOCOL)?;
                match reply {
                    Ok(reply) => {
                        let id = kind.created(reply)?;
                        if self.resources.iter().any(|r| r.id == Some(id)) {
                            return Err(Error::PROTOCOL);
                        }
                        self.resources[index].id = Some(id);
                    }
                    Err(_) if !lost => {
                        self.resources.swap_remove(index);
                    }
                    Err(_) => {}
                }
            }
            Effect::Destroy { kind, id } if reply.is_ok() => {
                if reply != &Ok(Reply::Empty) {
                    return Err(Error::PROTOCOL);
                }
                let index = self
                    .resources
                    .iter()
                    .position(|r| r.kind == kind && r.id == Some(id))
                    .ok_or(Error::PROTOCOL)?;
                self.resources.swap_remove(index);
            }
            Effect::Destroy { .. } => {}
        }
        Ok(())
    }
}

pub(crate) struct File<T: Transport> {
    connection: Arc<Connection<T>>,
    anchor: bool,
    state: Mutex<State>,
    changed: Condvar,
}
impl<T: Transport> File<T> {
    fn new(connection: Arc<Connection<T>>, anchor: bool) -> Self {
        Self {
            connection,
            anchor,
            state: Mutex::new(State {
                phase: Phase::Open,
                in_flight: 0,
                next: 1,
                resources: Vec::new(),
                held: Held::default(),
            }),
            changed: Condvar::new(),
        }
    }
    fn available(&self) -> Result<()> {
        self.connection.live()?;
        if self.state.lock().unwrap().phase == Phase::Open {
            Ok(())
        } else {
            Err(Error::NO_DEVICE)
        }
    }
    fn acquire(self: Arc<Self>) -> Result<Operation<T>> {
        self.connection.live()?;
        {
            let mut state = self.state.lock().unwrap();
            if state.phase != Phase::Open {
                return Err(Error::NO_DEVICE);
            }
            state.in_flight = state.in_flight.checked_add(1).ok_or(Error::OVERFLOW)?;
        }
        Ok(Operation { file: self })
    }
    fn begin_close(&self) {
        let mut state = self.state.lock().unwrap();
        if state.phase == Phase::Open {
            state.phase = Phase::Closing;
        }
    }
    /// Whether this file's owner has closed its end (`Connection::owner_gone`).
    pub fn owner_gone(&self) -> bool {
        self.connection.owner_gone()
    }
    /// Ends a close the owner can no longer answer, once the caller knows the realm retired (see
    /// `Files::reach_owner`): nothing is sent, and what the file recorded of the owner's objects is let go, as the
    /// owner has let go of them. Other files' calls on the dead connection fail on their own.
    pub fn abandon(&self) {
        let mut state = self.state.lock().unwrap();
        state.phase = Phase::Closed;
        state.resources.clear();
        state.held = Held::default();
        self.changed.notify_all();
    }
    fn retain(&self, error: Error) -> Error {
        self.connection.poison();
        self.state.lock().unwrap().phase = Phase::Retained;
        self.changed.notify_all();
        error
    }
    /// Called outside the descriptor-table mutex. No local lock is held while
    /// an admitted operation or an actual owner retirement reply is awaited.
    pub fn finish_close(&self) -> Result<()> {
        let result = (|| {
            let started = Instant::now();
            let deadline = self
                .connection
                .clock()
                .checked_add(CLOSE_NS)
                .ok_or(Error::OVERFLOW)?;
            let mut state = self.state.lock().unwrap();
            loop {
                self.connection.live()?;
                match state.phase {
                    Phase::Closed => return Ok(()),
                    Phase::Closing => {}
                    _ => return Err(Error::NO_DEVICE),
                }
                if state.in_flight == 0 {
                    break;
                }
                let remaining = Duration::from_nanos(CLOSE_NS).saturating_sub(started.elapsed());
                if remaining.is_zero() {
                    return Err(Error::NO_DEVICE);
                }
                let (next, _) = self.changed.wait_timeout(state, remaining).unwrap();
                state = next;
            }
            // Held unbinds need not go: destroying their VM removes every binding. Held closes are still
            // recorded resources, destroyed below with the rest.
            state.held = Held::default();
            drop(state);
            loop {
                self.connection.live()?;
                if started.elapsed() >= Duration::from_nanos(CLOSE_NS) {
                    return Err(Error::NO_DEVICE);
                }
                let next = {
                    let mut state = self.state.lock().unwrap();
                    if state.phase != Phase::Closing {
                        return Err(Error::NO_DEVICE);
                    }
                    if state.resources.iter().any(|r| r.id.is_none()) {
                        return Err(Error::PROTOCOL);
                    }
                    let next = state
                        .resources
                        .iter()
                        .min_by_key(|r| r.kind.order())
                        .copied();
                    if next.is_none() {
                        state.phase = Phase::Closed;
                    }
                    next
                };
                let Some(resource) = next else {
                    return Ok(());
                };
                let id = resource.id.ok_or(Error::PROTOCOL)?;
                let reply = self
                    .connection
                    .request_before(resource.kind.destroy(id), deadline)?;
                if reply != Reply::Empty {
                    return Err(Error::PROTOCOL);
                }
                let mut state = self.state.lock().unwrap();
                let index = state
                    .resources
                    .iter()
                    .position(|r| r.ticket == resource.ticket)
                    .ok_or(Error::PROTOCOL)?;
                state.resources.swap_remove(index);
            }
        })();
        result.map_err(|error| self.retain(error))
    }
}

/// An operation admitted atomically with descriptor lookup. In-flight leases
/// count separately from descriptor aliases and keep partial-create custody.
pub(crate) struct Operation<T: Transport> {
    file: Arc<File<T>>,
}
impl<T: Transport> Operation<T> {
    pub fn identity(&self) -> &Hello {
        &self.file.connection.identity
    }
    pub fn request(&self, request: Request) -> Result<Reply> {
        self.file.connection.live()?;
        if self.hold(&request)? {
            return Ok(Reply::Empty);
        }
        self.flush()?;
        self.send(request)
    }
    /// Holds an unbind-only VmBind, or a BO close while unbinds are held, once checked as `State::prepare` would.
    /// It goes to the owner with the rest before this file's next other call or its close.
    fn hold(&self, request: &Request) -> Result<bool> {
        let mut state = self.file.state.lock().unwrap();
        if self.file.anchor || state.phase != Phase::Open {
            return Ok(false);
        }
        match request {
            Request::VmBind { vm, binds }
                if !binds.is_empty() && binds.iter().all(|bind| bind.flags & 1 != 0) =>
            {
                state.owns(Kind::Vm, *vm)?;
                for bind in binds {
                    if bind.bo != 0 {
                        state.owns(Kind::Bo, bind.bo)?;
                    }
                }
                if state.held.unbinds.len() + binds.len() > wire::MAX_ARRAY {
                    return Ok(false);
                }
                state
                    .held
                    .unbinds
                    .try_reserve(binds.len())
                    .map_err(|_| Error::NO_MEMORY)?;
                state
                    .held
                    .unbinds
                    .extend(binds.iter().map(|bind| (*vm, bind.clone())));
                Ok(true)
            }
            Request::BoClose { bo }
                if !state.held.unbinds.is_empty() && state.held.closes.len() < wire::MAX_ARRAY =>
            {
                state.owns(Kind::Bo, *bo)?;
                if state.held.closes.contains(bo) {
                    return Err(Error::BAD_FD);
                }
                state
                    .held
                    .closes
                    .try_reserve(1)
                    .map_err(|_| Error::NO_MEMORY)?;
                state.held.closes.push(*bo);
                Ok(true)
            }
            _ => Ok(false),
        }
    }
    /// Sends what `hold` kept: one VmBind per VM with every held unbind, then the closes. If the owner refuses a
    /// batch, its unbinds go one by one, as the program asked for them, and their errors are dropped as a held
    /// call's would be. A lost connection is this caller's error.
    fn flush(&self) -> Result<()> {
        let held = core::mem::take(&mut self.file.state.lock().unwrap().held);
        let mut vms: Vec<u32> = Vec::new();
        for &(vm, _) in &held.unbinds {
            if !vms.contains(&vm) {
                vms.push(vm);
            }
        }
        for vm in vms {
            let binds: Vec<Bind> = held
                .unbinds
                .iter()
                .filter(|(held_vm, _)| *held_vm == vm)
                .map(|(_, bind)| bind.clone())
                .collect();
            for chunk in binds.chunks(wire::MAX_ARRAY) {
                if self
                    .send(Request::VmBind {
                        vm,
                        binds: chunk.to_vec(),
                    })
                    .is_err()
                {
                    self.file.connection.live()?;
                    for bind in chunk {
                        let _ = self.send(Request::VmBind {
                            vm,
                            binds: vec![bind.clone()],
                        });
                        self.file.connection.live()?;
                    }
                }
            }
        }
        for bo in held.closes {
            let _ = self.send(Request::BoClose { bo });
            self.file.connection.live()?;
        }
        Ok(())
    }
    fn send(&self, request: Request) -> Result<Reply> {
        let effect = self
            .file
            .state
            .lock()
            .unwrap()
            .prepare(&request, self.file.anchor)?;
        let reply = self.file.connection.request(request);
        let lost = self.file.connection.live().is_err();
        let recorded = self.file.state.lock().unwrap().finish(effect, &reply, lost);
        if let Err(error) = recorded {
            return Err(self.file.retain(error));
        }
        if lost {
            self.file.retain(Error::NO_DEVICE);
            return Err(Error::NO_DEVICE);
        }
        reply
    }
    /// A BO over the caller's Memory, recorded in this file like a created BO.
    pub fn import(&self, memory: u32, offset: u64, size: u64, flags: u32, vm: u32) -> Result<u32> {
        self.file.connection.live()?;
        self.flush()?;
        let request = Request::BoImport {
            offset,
            size,
            flags,
            vm,
        };
        let effect = self
            .file
            .state
            .lock()
            .unwrap()
            .prepare(&request, self.file.anchor)?;
        let reply = self
            .file
            .connection
            .import(memory, offset, size, flags, vm)
            .map(|bo| Reply::BoCreated { bo, size });
        let lost = self.file.connection.live().is_err();
        let recorded = self.file.state.lock().unwrap().finish(effect, &reply, lost);
        if let Err(error) = recorded {
            return Err(self.file.retain(error));
        }
        if lost {
            self.file.retain(Error::NO_DEVICE);
            return Err(Error::NO_DEVICE);
        }
        match reply? {
            Reply::BoCreated { bo, .. } => Ok(bo),
            _ => Err(Error::PROTOCOL),
        }
    }
    fn owns_bo(&self, bo: u32) -> Result<()> {
        self.file.connection.live()?;
        self.file.state.lock().unwrap().owns(Kind::Bo, bo)
    }
    pub fn map_cookie(&self, bo: u32) -> Result<u64> {
        self.owns_bo(bo)?;
        self.flush()?;
        self.file.connection.map_cookie(bo)
    }
    pub fn memory(&self, cookie: u64, bytes: u64) -> Result<(Arc<T::Memory>, u64)> {
        let (bo, memory, offset) = self
            .file
            .connection
            .buffers
            .lock()
            .unwrap()
            .lookup(cookie, bytes)?;
        self.owns_bo(bo)?;
        Ok((memory, offset))
    }
}
impl<T: Transport> Drop for Operation<T> {
    fn drop(&mut self) {
        let mut state = self.file.state.lock().unwrap();
        state.in_flight -= 1;
        if state.in_flight == 0 {
            self.file.changed.notify_all();
        }
    }
}

/// The caller serializes only these short table operations. Final retirement
/// always runs after releasing that mutex, through the returned File token.
/// A fresh connection to a restarted owner, through the factory the program was given.
pub(crate) type Reconnect<T> = Box<dyn FnMut() -> Result<Connection<T>> + Send>;

pub(crate) struct Files<T: Transport> {
    descriptors: Descriptors<File<T>>,
    anchor: Option<i32>,
    reconnect: Option<Reconnect<T>>,
}
impl<T: Transport> Default for Files<T> {
    fn default() -> Self {
        Self {
            descriptors: Descriptors::default(),
            anchor: None,
            reconnect: None,
        }
    }
}
impl<T: Transport> Files<T> {
    pub fn initialize(&mut self, connection: Connection<T>) -> Result<i32> {
        if self.anchor.is_some() {
            return Err(Error::BUSY);
        }
        let fd = self
            .descriptors
            .insert(Arc::new(File::new(Arc::new(connection), true)), 0)?;
        self.anchor = Some(fd);
        Ok(fd)
    }
    /// Without this, the anchor's connection is the program's for life.
    pub fn set_reconnect(&mut self, reconnect: Reconnect<T>) {
        self.reconnect = Some(reconnect);
    }
    /// The anchor stands for the device. Once its owner is gone, whatever asks about it first gets it a fresh
    /// connection through the factory: an open, or the driver's device enumeration, which checks the anchor's
    /// validity, stat and ioctls before it opens anything (results/apple-m2/m2-gpu/agxd-isolation/
    /// slot-20261114-1449: windowd's renderer found no device after an owner restart, and never reached an open).
    /// Other files of the old connection stay lost. Without a factory, nothing changes.
    pub fn revive(&mut self, fd: i32) -> Result<()> {
        if self.anchor != Some(fd) {
            return Ok(());
        }
        let file = self.descriptors.get(fd)?;
        if file.available().is_ok() || file.connection.live().is_ok() {
            return Ok(());
        }
        let Some(reconnect) = self.reconnect.as_mut() else {
            return Ok(());
        };
        // The owner is gone, and every object of the old connection with it: files opened on it fail as a
        // lost device. The anchor, as for a new device, gets a fresh connection.
        let fresh = Arc::new(File::new(Arc::new(reconnect()?), true));
        #[cfg(target_os = "dross")]
        dross_rt::sys::log("native-agx: reconnected to a restarted GPU owner");
        self.descriptors.replace(fd, fresh)?;
        Ok(())
    }
    /// Whether a GPU owner answers now: the anchor's connection, if its owner's end is open, or else a fresh one
    /// through the factory, which then becomes the anchor's (as `revive`). False without a factory. A lost file whose
    /// owner's end is closed, closed after this is true, held nothing the GPU still uses: either the owner closed the
    /// end once the realm had retired, or the owner exited and an owner answers again, which is a later run (it takes
    /// over only once every realm retired, and otherwise starts a new firmware epoch) or refuses (an error here).
    pub fn reach_owner(&mut self) -> Result<bool> {
        let (Some(fd), true) = (self.anchor, self.reconnect.is_some()) else { return Ok(false) };
        let file = self.descriptors.get(fd)?;
        if file.connection.live().is_ok() && !file.connection.owner_gone() {
            return Ok(true);
        }
        file.connection.poison();
        self.revive(fd)?;
        Ok(true)
    }
    pub fn open(&mut self, source: i32) -> Result<i32> {
        self.revive(source)?;
        let file = self.descriptors.get(source)?;
        file.available()?;
        self.descriptors
            .insert(Arc::new(File::new(file.connection.clone(), false)), 0)
    }
    pub fn duplicate(&mut self, fd: i32, minimum: i32) -> Result<i32> {
        self.revive(fd)?;
        self.descriptors.get(fd)?.available()?;
        self.descriptors.duplicate(fd, minimum)
    }
    pub fn acquire(&self, fd: i32) -> Result<Operation<T>> {
        self.descriptors.get(fd)?.acquire()
    }
    pub fn close(&mut self, fd: i32) -> Result<Option<Arc<File<T>>>> {
        if self.anchor == Some(fd) {
            return Err(Error::ACCESS);
        }
        let closed = self.descriptors.close(fd)?;
        if closed.last_alias {
            closed.value.begin_close();
            Ok(Some(closed.value))
        } else {
            Ok(None)
        }
    }
}

#[cfg(test)]
#[path = "files_tests.rs"]
mod tests;
