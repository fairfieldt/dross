//! Native stopped-fault supervision without a Unix signal or loader interface.
//!
//! The constructor creates a private endpoint, gives its sender only to the
//! kernel's process constructor, and closes the local sender. The child never
//! receives it. Consequently events on this receiver come from the managed
//! process's kernel forwarding path, rather than an application-supplied peer.
//! Keep full Process authority in the trusted supervisor: it also permits
//! obtaining the kernel's endpoint through PROCESS_SUPERVISOR.
//!
//! Receiving does not ACCEPT a call. An unanswered fault retains the kernel's
//! bounded reply deadline, including when a live handler stalls. Dropping a
//! stopped fault closes its one-shot reply. Dropping the supervisor terminates
//! its managed process; it does not establish device or filesystem drain.

use crate::deadline::Deadline;
use crate::launch::{LaunchError, LaunchStage, ReturnedBootstrap, SpawnOptions};
use crate::owned::{BorrowedHandle, Channel, MemoryObject, Message, Process, ProcessObject};
use crate::{Error, Handle, sys};
use dross_abi::{personality as wire, task};

pub mod dispatch;

/// Owns one native process and the sole receiver of its kernel fault endpoint.
pub struct Supervisor {
    process: Process,
    endpoint: Channel,
}

impl Supervisor {
    /// Launch a real native ELF through the kernel's normal loader, installing
    /// this private fault endpoint before its first thread becomes runnable.
    /// Bootstrap ownership and failure recovery match `launch::spawn`.
    pub fn launch(
        image: BorrowedHandle<'_, MemoryObject>,
        name: &str,
        bootstrap: Message,
        options: SpawnOptions<'_>,
    ) -> Result<Self, LaunchError> {
        if name.is_empty() || name.len() > 64 {
            return Err(LaunchError {
                error: Error::InvalidArgs,
                stage: LaunchStage::Validate,
                bootstrap: ReturnedBootstrap::Unsent(bootstrap),
            });
        }
        let (sender, endpoint) = match Channel::pair() {
            Ok(pair) => pair,
            Err(error) => {
                return Err(LaunchError {
                    error,
                    stage: LaunchStage::CreateSupervisorChannel,
                    bootstrap: ReturnedBootstrap::Unsent(bootstrap),
                });
            }
        };
        let (writer, child) = match Channel::pair() {
            Ok(pair) => pair,
            Err(error) => {
                return Err(LaunchError {
                    error,
                    stage: LaunchStage::CreateBootstrapChannel,
                    bootstrap: ReturnedBootstrap::Unsent(bootstrap),
                });
            }
        };
        if let Err(failure) = writer.try_send(bootstrap) {
            return Err(LaunchError {
                error: failure.error,
                stage: LaunchStage::QueueBootstrap,
                bootstrap: ReturnedBootstrap::Unsent(failure.message),
            });
        }
        drop(writer);
        let result = sys::spawn_native_supervised(
            image.as_raw(),
            name,
            Some(child.as_handle().as_raw()),
            options.cpu,
            options.account.map(|account| account.as_raw()),
            sender.as_handle().as_raw(),
        );
        match result {
            Ok(raw) => {
                let _ = child.into_raw();
                drop(sender);
                // SAFETY: successful native ELF spawn returns a fresh Process.
                Ok(Self {
                    process: unsafe { Process::from_raw(raw) },
                    endpoint,
                })
            }
            Err(error) => Err(LaunchError {
                error,
                stage: LaunchStage::Spawn,
                bootstrap: ReturnedBootstrap::Queued(child),
            }),
        }
    }

    /// Create an unstarted process with its own inherited memory budget.
    /// Map its image/stack and delegate bootstrap authority before starting it.
    pub fn create(name: &str) -> Result<Self, Error> {
        if name.is_empty() || name.len() > 64 {
            return Err(Error::InvalidArgs);
        }
        let (sender, endpoint) = Channel::pair()?;
        let raw = sys::process_create(None, Some(sender.as_handle().as_raw()), name, None)?;
        // SAFETY: PROCESS_CREATE returns exclusive ownership of a Process.
        let process = unsafe { Process::from_raw(raw) };
        drop(sender);
        Ok(Self { process, endpoint })
    }

    /// Borrow construction/lifetime authority; the child must not receive full
    /// Process authority or a copy of its private supervisor endpoint.
    pub fn process(&self) -> BorrowedHandle<'_, ProcessObject> {
        self.process.as_handle()
    }

    /// Receive one kernel fault without making its reply deadline unbounded.
    /// A finite deadline is required so the owner can observe exit and shutdown.
    pub fn next_fault(&mut self, deadline: Deadline) -> Result<StoppedFault, Error> {
        if deadline.is_forever() {
            return Err(Error::InvalidArgs);
        }
        let mut bytes = [0; wire::CALL_BYTES];
        let mut handles = [Handle(0); 2];
        let (length, count) = sys::channel_read(
            self.endpoint.as_handle().as_raw(),
            &mut bytes,
            &mut handles,
            deadline.as_monotonic_ns(),
        )?;
        // Own every attachment before validating the frame. This endpoint has
        // no application sender; the kernel's contract is exactly one Channel.
        let mut replies: [Option<Channel>; 2] = [None, None];
        for (slot, raw) in replies.iter_mut().zip(handles).take(count) {
            // SAFETY: this sealed endpoint receives only kernel call replies.
            *slot = Some(unsafe { Channel::from_raw(raw) });
        }
        if length != wire::CALL_BYTES || count != 1 {
            return Err(Error::InvalidArgs);
        }
        let request =
            wire::Request::decode(&bytes[..wire::REQUEST_BYTES]).ok_or(Error::InvalidArgs)?;
        // The native PID is assigned when the first thread is published, not
        // when an unstarted process is constructed.
        let pid = sys::process_info(self.process.as_handle().as_raw())?.pid;
        if request.number != wire::FAULT
            || request.pid != pid
            || request.tid == 0
            || request.args[3..] != [0, 0, 0]
        {
            return Err(Error::InvalidArgs);
        }
        let words = wire::decode_context(&bytes).ok_or(Error::InvalidArgs)?;
        let context = task::Context {
            registers: words[..task::REGISTER_WORDS].try_into().unwrap(),
            tls: words[task::REGISTER_WORDS],
        };
        Ok(StoppedFault {
            info: FaultInfo {
                pid: request.pid,
                tid: request.tid,
                exception: request.args[0],
                error: request.args[1],
                address: request.args[2],
            },
            context,
            reply: replies[0].take().unwrap(),
        })
    }
}

impl Drop for Supervisor {
    fn drop(&mut self) {
        let _ = sys::process_terminate(self.process.as_handle().as_raw(), -1);
    }
}

/// Target-native exception classification. No POSIX signal numbers are invented.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FaultInfo {
    pub pid: u64,
    pub tid: u64,
    pub exception: u64,
    pub error: u64,
    pub address: u64,
}

/// Exactly one authority to resume or terminate a stopped native fault.
/// The integer context is writable only through an explicitly supplied resume;
/// the kernel validates/sanitizes privileged state and retains native FPU state.
pub struct StoppedFault {
    info: FaultInfo,
    context: task::Context,
    reply: Channel,
}

impl StoppedFault {
    pub fn info(&self) -> FaultInfo {
        self.info
    }

    pub fn context(&self) -> task::Context {
        self.context
    }

    /// Queue a terminal resume. Success means the reply was queued, not that
    /// subsequent child execution succeeded. Late replies fail after expiration.
    pub fn resume(self, context: task::Context) -> Result<(), Error> {
        let mut bytes = [0; wire::HEADER_BYTES + task::CONTEXT_BYTES];
        bytes[..wire::HEADER_BYTES].copy_from_slice(&wire::header(
            wire::RESUME,
            0,
            0,
            task::CONTEXT_BYTES as u64,
        ));
        for (slot, word) in bytes[wire::HEADER_BYTES..]
            .chunks_exact_mut(8)
            .zip(context.registers.into_iter().chain([context.tls]))
        {
            slot.copy_from_slice(&word.to_le_bytes());
        }
        sys::channel_write(self.reply.as_handle().as_raw(), &bytes, &[])
    }

    /// Terminate the managed process, including its other threads. There is no
    /// legacy retry/fallback path when a native fault is unhandled.
    pub fn terminate(self, status: i64) -> Result<(), Error> {
        sys::channel_write(
            self.reply.as_handle().as_raw(),
            &wire::header(wire::EXIT, status as u64, 1, 0),
            &[],
        )
    }
}
