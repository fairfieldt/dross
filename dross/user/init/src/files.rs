//! Init's disk paths are relative to directories delegated by the boot graph.
use alloc::{string::String, vec::Vec};
use dross_abi::{rights, vm};
use dross_rt::{
    Handle,
    deadline::Deadline,
    owned::{Memory, OwnedHandle},
    protocol::{
        directory::{self, Client},
        filesystem::{Directory, open_flags},
        schema::PROTOCOL_FILES,
    },
    sync::Mutex,
    sys,
};

struct Route {
    view: Client,
    service: String,
    prefixes: Vec<String>,
}
// SAFETY: the mutex serializes all requests and reads on each owned broker view.
unsafe impl Send for Route {}

static ROUTES: Mutex<Vec<Route>> = Mutex::new(Vec::new());

/// `files-directory CHANNEL SERVICE PATH...`: the broker view can reach the delegated
/// directory as SERVICE. Each absolute PATH names the same directory in init.conf.
pub fn add(view: Handle, service: &str, prefixes: &[&str]) -> bool {
    // SAFETY: main gives this route the sole ownership of the boot graph's view.
    let view = Client::new(unsafe { OwnedHandle::from_raw(view) });
    if prefixes.is_empty()
        || prefixes.iter().enumerate().any(|(i, p)| {
            prefixes[..i].contains(p)
                || !p.starts_with('/')
                || p[1..]
                    .split('/')
                    .any(|part| matches!(part, "" | "." | "..") || part.contains('\0'))
        })
    {
        return false;
    }
    let mut routes = ROUTES.lock();
    if routes
        .iter()
        .any(|r| r.prefixes.iter().any(|p| prefixes.contains(&p.as_str())))
    {
        return false;
    }
    routes.push(Route {
        view,
        service: service.into(),
        prefixes: prefixes.iter().copied().map(String::from).collect(),
    });
    true
}

/// One launch attempt uses the same directory connection for executable and build record.
pub enum Source<'a> {
    Native(Directory, &'a str, Deadline),
    Unix(&'a str),
    Images(&'a str),
}

impl<'a> Source<'a> {
    pub fn open(path: &'a str) -> Option<Self> {
        let mut routes = ROUTES.lock();
        let route = routes
            .iter_mut()
            .filter_map(|route| {
                let prefix = route
                    .prefixes
                    .iter()
                    .filter(|p| {
                        path.strip_prefix(p.as_str())
                            .is_some_and(|rest| rest.starts_with('/'))
                    })
                    .max_by_key(|p| p.len())?;
                Some((prefix.len(), route))
            })
            .max_by_key(|(length, _)| *length);
        let Some((length, route)) = route else {
            if crate::images::covers_path(path) {
                return Some(Self::Images(path));
            }
            return Some(Self::Unix(path));
        };
        // A missing provider is normal during boot and its own restart. Make one
        // bounded connect attempt. Do not turn absence into a Unix lookup.
        // Allow the broker to report failure within its 30 s handoff deadline.
        let deadline = Deadline::at_monotonic_ns(sys::after_ms(35_000));
        let connection = route
            .view
            .connect(
                &route.service,
                PROTOCOL_FILES,
                directory::ENDPOINT_RIGHTS,
                deadline,
            )
            .ok()?;
        Directory::new(connection.endpoint)
            .ok()
            .map(|dir| Self::Native(dir, &path[length + 1..], deadline))
    }

    pub fn image(&mut self) -> Option<Image> {
        match self {
            Self::Native(dir, path, deadline) => {
                let deadline = *deadline;
                let mut file = dir.open(path, open_flags::READ, deadline).ok()?;
                let info = file.info(deadline).ok()?;
                let len = usize::try_from(info.size).ok()?;
                let backing = info.size.max(1).checked_next_multiple_of(4096)?;
                let memory = Memory::create(backing, 0).ok()?;
                let map = memory.map(0, backing, vm::READ | vm::WRITE).ok()?;
                // SAFETY: init owns this mapping and the private, newly allocated memory.
                let out = unsafe { core::slice::from_raw_parts_mut(map.as_mut_ptr()?, len) };
                file.read_exact_at(0, out, deadline).ok()?;
                // A concurrent truncation or extension must not supply a partial image.
                let observed = file.info(deadline).ok()?;
                if observed.size != info.size || observed.modified != info.modified {
                    return None;
                }
                map.unmap().ok()?;
                let reader = memory
                    .try_duplicate(
                        rights::READ | rights::MAP | rights::TRANSFER | rights::DUPLICATE,
                    )
                    .ok()?;
                Some(Image {
                    memory: reader,
                    length: info.size,
                })
            }
            Self::Unix(path) => Image::unix(path),
            Self::Images(path) => crate::images::image(path),
        }
    }

    pub fn source_record(&mut self) -> Option<(String, u64)> {
        fn parse(bytes: &[u8]) -> Option<(String, u64)> {
            let (sha, time) = core::str::from_utf8(bytes).ok()?.trim().split_once(' ')?;
            Some((String::from(sha), time.parse().ok()?))
        }
        match self {
            Self::Native(dir, path, _) => {
                let deadline = Deadline::at_monotonic_ns(sys::after_ms(2_000));
                let mut file = dir
                    .open(&alloc::format!("{path}.source"), open_flags::READ, deadline)
                    .ok()?;
                parse(&file.read(0, 256, deadline).ok()?)
            }
            Self::Unix(path) => {
                let record = Image::unix(&alloc::format!("{path}.source"))?;
                record.with_bytes(record.len().min(256), parse)?
            }
            Self::Images(path) => crate::images::source_record(path),
        }
    }
}

pub struct Image {
    pub memory: Memory,
    length: u64,
}

impl Image {
    pub(crate) fn from_memory(memory: Memory, length: u64) -> Self {
        Self { memory, length }
    }


    fn unix(path: &str) -> Option<Self> {
        let (memory, length) =
            dross_rt::unix_admin::image(crate::unix_admin_endpoint()?, path).ok()?;
        // SAFETY: the admin client checked that the returned handle is Memory.
        Some(Self {
            memory: unsafe { Memory::from_raw(memory) },
            length,
        })
    }

    pub fn len(&self) -> u64 {
        self.length
    }

    pub fn with_bytes<T>(&self, length: u64, f: impl FnOnce(&[u8]) -> T) -> Option<T> {
        let pages = self.memory.size().ok()?;
        let map = self.memory.map(0, pages, vm::READ).ok()?;
        let len = usize::try_from(length.min(pages)).ok()?;
        // SAFETY: the mapping remains live, within bounds. This is private
        // memory for native reads and the Unix instance's image for other paths.
        Some(f(unsafe { core::slice::from_raw_parts(map.as_ptr(), len) }))
    }
}
