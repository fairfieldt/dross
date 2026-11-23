use super::env::{CommandEnv, CommandEnvs, CommandResolvedEnvs};
pub use crate::ffi::OsString as EnvKey;
use crate::ffi::{OsStr, OsString};
use crate::num::NonZero;
use crate::path::Path;
use crate::process::StdioPipes;
use crate::sys::fs::File;
use crate::{fmt, io};

////////////////////////////////////////////////////////////////////////////////
// Command
////////////////////////////////////////////////////////////////////////////////

pub struct Command {
    network: NetworkGrants,
    program: OsString,
    args: Vec<OsString>,
    env: CommandEnv,

    cwd: Option<OsString>,
    stdin: Option<Stdio>,
    stdout: Option<Stdio>,
    stderr: Option<Stdio>,
}

#[derive(Debug)]
pub enum Stdio {
    Inherit,
    Null,
    MakePipe,
    ParentStdout,
    ParentStderr,
    InheritFile(File),
    Pipe(ChildPipe),
}

struct NetworkGrants([u32; 3]);
impl Drop for NetworkGrants {
    fn drop(&mut self) {
        for handle in self.0 {
            if handle != 0 {
                unsafe { dross_host_process_close(handle) };
            }
        }
    }
}

impl Command {
    pub(crate) fn set_network(&mut self, handles: [u32; 3]) {
        self.network = NetworkGrants(handles);
    }

    pub fn new(program: &OsStr) -> Command {
        Command {
            network: NetworkGrants([0; 3]),
            program: program.to_owned(),
            args: vec![program.to_owned()],
            env: Default::default(),
            cwd: None,
            stdin: None,
            stdout: None,
            stderr: None,
        }
    }

    pub fn arg(&mut self, arg: &OsStr) {
        self.args.push(arg.to_owned());
    }

    pub fn env_mut(&mut self) -> &mut CommandEnv {
        &mut self.env
    }

    pub fn cwd(&mut self, dir: &OsStr) {
        self.cwd = Some(dir.to_owned());
    }

    pub fn stdin(&mut self, stdin: Stdio) {
        self.stdin = Some(stdin);
    }

    pub fn stdout(&mut self, stdout: Stdio) {
        self.stdout = Some(stdout);
    }

    pub fn stderr(&mut self, stderr: Stdio) {
        self.stderr = Some(stderr);
    }

    pub fn get_program(&self) -> &OsStr {
        &self.program
    }

    pub fn get_args(&self) -> CommandArgs<'_> {
        let mut iter = self.args.iter();
        iter.next();
        CommandArgs { iter }
    }

    pub fn get_envs(&self) -> CommandEnvs<'_> {
        self.env.iter()
    }

    pub fn get_env_clear(&self) -> bool {
        self.env.does_clear()
    }

    pub fn get_resolved_envs(&self) -> CommandResolvedEnvs {
        CommandResolvedEnvs::new(self.env.capture())
    }

    pub fn get_current_dir(&self) -> Option<&Path> {
        self.cwd.as_ref().map(|cs| Path::new(cs))
    }

    pub fn spawn(
        &mut self,
        default: Stdio,
        needs_stdin: bool,
    ) -> io::Result<(Process, StdioPipes)> {
        let mut grants = crate::mem::replace(&mut self.network, NetworkGrants([0; 3]));
        let env = self.env.capture();
        let cwd = match &self.cwd {
            Some(p) => crate::sys::paths::resolve(Path::new(p))?,
            None => crate::env::current_dir()?,
        };
        if !crate::fs::metadata(&cwd)?.is_dir() {
            return Err(io::ErrorKind::NotADirectory.into());
        }
        let mut bytes = b"DRSSTD01".to_vec();
        bytes.extend_from_slice(&(self.args.len() as u32).to_le_bytes());
        bytes.extend_from_slice(&(env.len() as u32).to_le_bytes());
        bytes.extend_from_slice(&[0; 4]);
        let direct = self.program.as_encoded_bytes().contains(&b'/');
        if self.program.is_empty() {
            return Err(io::ErrorKind::NotFound.into());
        }
        let search = env.get(OsStr::new("PATH")).filter(|_| !direct);
        let dirs = search.map(|path| crate::env::split_paths(path));
        let candidates = dirs
            .into_iter()
            .flatten()
            .map(|dir| dir.join(&self.program))
            .chain(
                search
                    .is_none()
                    .then(|| Path::new(&self.program).to_owned()),
            );
        let mut chosen = None;
        let mut missing = io::ErrorKind::NotFound;
        for candidate in candidates {
            let candidate = crate::sys::paths::resolve(&cwd.join(candidate))
                .and_then(|path| crate::fs::metadata(&path).map(|info| (path, info)));
            match candidate {
                Ok((path, info)) if info.is_file() => {
                    chosen = Some(path);
                    break;
                }
                Ok(_) => missing = io::ErrorKind::PermissionDenied,
                Err(e) if search.is_some() && e.kind() == io::ErrorKind::PermissionDenied => {
                    missing = io::ErrorKind::PermissionDenied;
                }
                Err(e) if search.is_some() && e.kind() == io::ErrorKind::NotADirectory => {}
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => return Err(e),
            }
        }
        let exe = chosen.ok_or(missing)?;
        fn field(out: &mut Vec<u8>, s: &OsStr) -> io::Result<()> {
            let s = s.as_encoded_bytes();
            if s.contains(&0) || out.len().saturating_add(s.len()).saturating_add(4) > (1 << 20) - 4
            {
                return Err(io::ErrorKind::InvalidInput.into());
            }
            out.extend_from_slice(&(s.len() as u32).to_le_bytes());
            out.extend_from_slice(s);
            Ok(())
        }
        field(&mut bytes, exe.as_os_str())?;
        field(&mut bytes, cwd.as_os_str())?;
        for a in &self.args {
            field(&mut bytes, a)?;
        }
        for (k, v) in &env {
            if k.is_empty() || k.as_encoded_bytes().contains(&b'=') {
                return Err(io::ErrorKind::InvalidInput.into());
            }
            field(&mut bytes, k)?;
            field(&mut bytes, v)?;
        }
        let stdin_default = if needs_stdin {
            Stdio::Inherit
        } else {
            Stdio::Null
        };
        let streams = [
            self.stdin.as_ref().unwrap_or(&stdin_default),
            self.stdout.as_ref().unwrap_or(&default),
            self.stderr.as_ref().unwrap_or(&default),
        ];
        let mut io = [0usize; 6];
        let mut parent: [Option<ChildPipe>; 3] = [None, None, None];
        let mut children = Vec::new();
        for (i, stream) in streams.into_iter().enumerate() {
            let (kind, id) = match stream {
                Stdio::Null => (0, 0),
                Stdio::Inherit => (1, 0),
                Stdio::Pipe(p) => (2, p.0),
                Stdio::MakePipe => {
                    let (r, w) = crate::sys::pipe::pipe()?;
                    let (ours, theirs) = if i == 0 { (w, r) } else { (r, w) };
                    let id = theirs.0;
                    parent[i] = Some(ours);
                    children.push(theirs);
                    (2, id)
                }
                Stdio::ParentStdout => (3, 1),
                Stdio::ParentStderr => (3, 2),
                Stdio::InheritFile(file) => (4, file.description_id()),
            };
            io[i * 2] = kind;
            io[i * 2 + 1] = id;
        }
        let (mut handle, mut pid) = (0, 0);
        let status = unsafe {
            let [connect, resolver, services] = crate::mem::take(&mut grants.0);
            dross_host_spawn_network(
                connect,
                resolver,
                services,
                bytes.as_ptr(),
                bytes.len(),
                io.as_ptr(),
                &mut handle,
                &mut pid,
            )
        };
        if status != 0 {
            return Err(crate::sys::pipe::error(status));
        }
        Ok((
            Process {
                handle,
                pid,
                status: None,
            },
            StdioPipes {
                stdin: parent[0].take(),
                stdout: parent[1].take(),
                stderr: parent[2].take(),
            },
        ))
    }
}
unsafe extern "C" {
    fn dross_host_spawn_network(
        connect: u32,
        resolver: u32,
        services: u32,
        bytes: *const u8,
        length: usize,
        io: *const usize,
        handle: *mut u32,
        pid: *mut u32,
    ) -> i32;
    fn dross_host_process_wait(process: u32, block: bool, code: *mut i64) -> i32;
    fn dross_host_process_kill(process: u32) -> i32;
    fn dross_host_process_close(process: u32);
    fn dross_host_process_id() -> u32;
}
pub fn output(cmd: &mut Command) -> io::Result<(ExitStatus, Vec<u8>, Vec<u8>)> {
    let (mut process, mut pipes) = cmd.spawn(Stdio::MakePipe, false)?;
    drop(pipes.stdin.take());
    let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
    match (pipes.stdout.take(), pipes.stderr.take()) {
        (Some(out), Some(err)) => read_output(out, &mut stdout, err, &mut stderr)?,
        (Some(out), None) => {
            out.read_to_end(&mut stdout)?;
        }
        (None, Some(err)) => {
            err.read_to_end(&mut stderr)?;
        }
        _ => {}
    }
    Ok((process.wait()?, stdout, stderr))
}

impl From<ChildPipe> for Stdio {
    fn from(pipe: ChildPipe) -> Stdio {
        Stdio::Pipe(pipe)
    }
}

impl From<io::Stdout> for Stdio {
    fn from(_: io::Stdout) -> Stdio {
        Stdio::ParentStdout
    }
}

impl From<io::Stderr> for Stdio {
    fn from(_: io::Stderr) -> Stdio {
        Stdio::ParentStderr
    }
}

impl From<File> for Stdio {
    fn from(file: File) -> Stdio {
        Stdio::InheritFile(file)
    }
}

impl fmt::Debug for Command {
    // show all attributes
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if f.alternate() {
            let mut debug_command = f.debug_struct("Command");
            debug_command
                .field("program", &self.program)
                .field("args", &self.args);
            if !self.env.is_unchanged() {
                debug_command.field("env", &self.env);
            }

            if self.cwd.is_some() {
                debug_command.field("cwd", &self.cwd);
            }

            if self.stdin.is_some() {
                debug_command.field("stdin", &self.stdin);
            }
            if self.stdout.is_some() {
                debug_command.field("stdout", &self.stdout);
            }
            if self.stderr.is_some() {
                debug_command.field("stderr", &self.stderr);
            }

            debug_command.finish()
        } else {
            if let Some(ref cwd) = self.cwd {
                write!(f, "cd {cwd:?} && ")?;
            }
            if self.env.does_clear() {
                write!(f, "env -i ")?;
                // Altered env vars will be printed next, that should exactly work as expected.
            } else {
                // Removed env vars need the command to be wrapped in `env`.
                let mut any_removed = false;
                for (key, value_opt) in self.get_envs() {
                    if value_opt.is_none() {
                        if !any_removed {
                            write!(f, "env ")?;
                            any_removed = true;
                        }
                        write!(f, "-u {} ", key.to_string_lossy())?;
                    }
                }
            }
            // Altered env vars can just be added in front of the program.
            for (key, value_opt) in self.get_envs() {
                if let Some(value) = value_opt {
                    write!(f, "{}={value:?} ", key.to_string_lossy())?;
                }
            }
            if self.program != self.args[0] {
                write!(f, "[{:?}] ", self.program)?;
            }
            write!(f, "{:?}", self.args[0])?;

            for arg in &self.args[1..] {
                write!(f, " {:?}", arg)?;
            }
            Ok(())
        }
    }
}

#[derive(PartialEq, Eq, Clone, Copy, Debug, Default)]
pub struct ExitStatus(i64);
impl ExitStatus {
    pub fn exit_ok(&self) -> Result<(), ExitStatusError> {
        if self.0 == 0 {
            Ok(())
        } else {
            Err(ExitStatusError(*self))
        }
    }
    pub fn code(&self) -> Option<i32> {
        if self.0 < 0 {
            None
        } else {
            i32::try_from(self.0).ok()
        }
    }
}
impl fmt::Display for ExitStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "native exit status: {}", self.0)
    }
}
#[derive(PartialEq, Eq, Clone, Copy, Debug)]
pub struct ExitStatusError(ExitStatus);
impl From<ExitStatusError> for ExitStatus {
    fn from(e: ExitStatusError) -> Self {
        e.0
    }
}
impl ExitStatusError {
    pub fn code(self) -> Option<NonZero<i32>> {
        self.0.code().and_then(NonZero::new)
    }
}

#[derive(PartialEq, Eq, Clone, Copy, Debug)]
pub struct ExitCode(u8);

impl ExitCode {
    pub const SUCCESS: ExitCode = ExitCode(0);
    pub const FAILURE: ExitCode = ExitCode(1);

    pub fn as_i32(&self) -> i32 {
        self.0 as i32
    }
}

impl From<u8> for ExitCode {
    fn from(code: u8) -> Self {
        Self(code)
    }
}

pub struct Process {
    handle: u32,
    pid: u32,
    status: Option<ExitStatus>,
}
impl Drop for Process {
    fn drop(&mut self) {
        unsafe { dross_host_process_close(self.handle) };
    }
}
impl Process {
    pub(crate) fn raw_handle(&self) -> u32 {
        self.handle
    }
    pub fn id(&self) -> u32 {
        self.pid
    }
    pub fn kill(&mut self) -> io::Result<()> {
        if self.status.is_some() {
            return Ok(());
        }
        let status = unsafe { dross_host_process_kill(self.handle) };
        if status == 0 {
            Ok(())
        } else {
            Err(crate::sys::pipe::error(status))
        }
    }
    fn wait_inner(&mut self, block: bool) -> io::Result<Option<ExitStatus>> {
        if let Some(status) = self.status {
            return Ok(Some(status));
        }
        let mut code = 0;
        let status = unsafe { dross_host_process_wait(self.handle, block, &mut code) };
        if !block && (status == -8 || status == -9) {
            return Ok(None);
        }
        if status != 0 {
            return Err(crate::sys::pipe::error(status));
        }
        let status = ExitStatus(code);
        self.status = Some(status);
        Ok(Some(status))
    }
    pub fn wait(&mut self) -> io::Result<ExitStatus> {
        Ok(self.wait_inner(true)?.unwrap())
    }
    pub fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
        self.wait_inner(false)
    }
}

pub struct CommandArgs<'a> {
    iter: crate::slice::Iter<'a, OsString>,
}

impl<'a> Iterator for CommandArgs<'a> {
    type Item = &'a OsStr;
    fn next(&mut self) -> Option<&'a OsStr> {
        self.iter.next().map(|os| &**os)
    }
    fn size_hint(&self) -> (usize, Option<usize>) {
        self.iter.size_hint()
    }
}

impl<'a> ExactSizeIterator for CommandArgs<'a> {
    fn len(&self) -> usize {
        self.iter.len()
    }
    fn is_empty(&self) -> bool {
        self.iter.is_empty()
    }
}

impl<'a> fmt::Debug for CommandArgs<'a> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list().entries(self.iter.clone()).finish()
    }
}

pub type ChildPipe = crate::sys::pipe::Pipe;

pub fn read_output(
    out: ChildPipe,
    stdout: &mut Vec<u8>,
    err: ChildPipe,
    stderr: &mut Vec<u8>,
) -> io::Result<()> {
    // Drain both bounded streams concurrently: a child can fill stderr while
    // stdout remains open. Thread creation failure returns an I/O error.
    crate::thread::scope(|scope| {
        let reader =
            crate::thread::Builder::new().spawn_scoped(scope, || out.read_to_end(stdout))?;
        let error_result = err.read_to_end(stderr);
        let output_result = reader
            .join()
            .map_err(|_| io::Error::from(io::ErrorKind::Other))?;
        error_result?;
        output_result?;
        Ok(())
    })
}
pub fn getpid() -> u32 {
    unsafe { dross_host_process_id() }
}
