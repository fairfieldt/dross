//! System calls (`dross-abi` describes the interface).

use core::sync::atomic::AtomicU32;
use dross_abi::{sys as n, Error};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
#[repr(transparent)]
pub struct Handle(pub u32);

pub type Result<T> = core::result::Result<T, Error>;

#[cfg(not(any(target_arch = "x86_64", target_arch = "x86", target_arch = "riscv64", target_arch = "m68k", all(target_arch = "aarch64", not(target_vendor = "apple")))))]
fn syscall(_: u64, _: [u64; 6]) -> Result<u64> {
    // Host builds of crates that use this (gpud-platform's dross backend) never run on dross.
    Err(Error::BadSyscall)
}

#[cfg(target_arch = "x86_64")]
#[inline(always)]
fn syscall(nr: u64, a: [u64; 6]) -> Result<u64> {
    let (status, value): (i64, u64);
    // SAFETY: the kernel's system call ABI; it preserves everything but rax, rdx, rcx and r11.
    unsafe {
        core::arch::asm!(
            "syscall",
            // NATIVE: so the call also works from a Linux program (gpud-platform's backend in gpud, tbd, ethd).
            inlateout("rax") (nr | dross_abi::NATIVE) as i64 => status,
            in("rdi") a[0], in("rsi") a[1], inlateout("rdx") a[2] => value, in("r10") a[3], in("r8") a[4], in("r9") a[5],
            out("rcx") _, out("r11") _,
            options(nostack),
        );
    }
    if status == 0 { Ok(value) } else { Err(Error::from_status(status).unwrap_or(Error::BadSyscall)) }
}

/// 32-bit x86 has six 64-bit arguments and seven registers: the number goes in EAX and the address of the six
/// words in EDX. The status comes back in EAX and the value in EDX:ECX.
#[cfg(target_arch = "x86")]
#[inline(always)]
fn syscall(nr: u64, a: [u64; 6]) -> Result<u64> {
    let (status, low, high): (i32, u32, u32);
    // SAFETY: the kernel's system call ABI; it reads the six words and preserves every other register.
    unsafe {
        core::arch::asm!(
            "int 0x80",
            inlateout("eax") (nr | dross_abi::NATIVE) as u32 => status,
            inlateout("edx") a.as_ptr() => high,
            lateout("ecx") low,
            options(nostack),
        );
    }
    if status == 0 {
        Ok((high as u64) << 32 | low as u64)
    } else {
        Err(Error::from_status(status as i64).unwrap_or(Error::BadSyscall))
    }
}

#[cfg(target_arch = "m68k")]
fn syscall(nr: u64, a: [u64; 6]) -> Result<u64> {
    unsafe extern "C" {
        fn dross_m68k_syscall(number: u32, args: *const u64, result: *mut u64) -> i32;
    }
    let mut result = 0;
    let status = unsafe { dross_m68k_syscall((nr | dross_abi::NATIVE) as u32, a.as_ptr(), &mut result) };
    if status == 0 { Ok(result) } else { Err(Error::from_status(i64::from(status)).unwrap_or(Error::BadSyscall)) }
}

pub fn log(s: &str) {
    let _ = syscall(n::LOG, [s.as_ptr() as u64, s.len() as u64, 0, 0, 0, 0]);
}

/// Read one native diagnostic record through a read-only System capability.
pub fn log_read_record<'a>(
    system: Handle,
    cursor: &mut u64,
    buffer: &'a mut [u8],
) -> Result<dross_abi::log_record::Record<'a>> {
    let mut next = *cursor;
    let bytes = read_log(n::LOG_READ_RECORD, system, &mut next, buffer)?;
    let record = dross_abi::log_record::Record::decode(bytes).ok_or(Error::InvalidArgs)?;
    *cursor = next;
    Ok(record)
}

/// Legacy presentation for readers supporting kernels built before LOG_READ_RECORD.
pub fn log_read_kmsg<'a>(
    system: Handle,
    cursor: &mut u64,
    buffer: &'a mut [u8],
) -> Result<&'a [u8]> {
    read_log(n::LOG_READ, system, cursor, buffer)
}

fn read_log<'a>(number: u64, system: Handle, cursor: &mut u64, buffer: &'a mut [u8]) -> Result<&'a [u8]> {
    let length = syscall(number, [
        system.0 as u64,
        cursor as *mut u64 as u64,
        buffer.as_mut_ptr() as u64,
        buffer.len() as u64,
        0,
        0,
    ])?;
    buffer.get(..length as usize).ok_or(Error::OutOfRange)
}

/// Waits until this program's unfinished stream line (`log_stream`) and the lines logged so far, by anyone, are on
/// the console.
pub fn log_written() {
    let _ = syscall(n::LOG, [0, 0, dross_abi::log::WAIT, 0, 0, 0]);
}

/// Writes part of a byte stream to the kernel log (a program's stderr): the kernel makes lines of it at newlines.
pub fn log_stream(bytes: &[u8]) {
    for chunk in bytes.chunks(4096) {
        let _ = syscall(n::LOG, [chunk.as_ptr() as u64, chunk.len() as u64, dross_abi::log::STREAM, 0, 0, 0]);
    }
}

pub fn exit(code: i64) -> ! {
    let _ = syscall(n::PROCESS_EXIT, [code as u64, 0, 0, 0, 0, 0]);
    loop {
        let _ = syscall(n::THREAD_EXIT, [0; 6]);
    }
}

pub fn thread_exit() -> ! {
    let _ = syscall(n::THREAD_EXIT, [0; 6]);
    unreachable!()
}

/// `cpu`: `u64::MAX` lets the kernel choose.
pub fn thread_create(entry: u64, stack_top: u64, arg: u64, cpu: u64) -> Result<Handle> {
    syscall(n::THREAD_CREATE, [entry, stack_top, arg, cpu, 0, 0]).map(|h| Handle(h as u32))
}

pub fn yield_now() {
    let _ = syscall(n::YIELD, [0; 6]);
}

/// Nanoseconds since boot.
pub fn clock() -> u64 {
    syscall(n::CLOCK, [0; 6]).unwrap_or(0)
}

/// One record in the kernel's trace ring (dross_abi::trace), stamped with the kernel's clock. Never fails the caller:
/// a kernel without the ring ignores it.
#[inline]
pub fn trace_mark(stage: u32, id: u32, arg: u32, arg2: u32) {
    let _ = syscall(n::TRACE_MARK, [stage as u64, id as u64, arg as u64, arg2 as u64, 0, 0]);
}

/// Whole trace records (dross_abi::trace::RECORD_BYTES each) from record number `*cursor` on, into `buffer`;
/// `*cursor` moves past them. Empty: nothing newer. Needs the System handle.
pub fn trace_read<'a>(system: Handle, cursor: &mut u64, buffer: &'a mut [u8]) -> Result<&'a [u8]> {
    read_log(n::TRACE_READ, system, cursor, buffer)
}

pub fn cpu_count() -> u32 {
    syscall(n::CPU_COUNT, [0; 6]).unwrap_or(1) as u32
}

/// Optional user instructions safe on every admitted CPU, including after
/// migration. An unsupported architecture query returns NotSupported.
pub fn cpu_features(architecture: u64) -> Result<u64> {
    syscall(n::CPU_FEATURES, [architecture, 0, 0, 0, 0, 0])
}

/// What the CPU runs at now and the window its speed is chosen from (`dross_abi::cpu_performance`). NotSupported
/// where the kernel doesn't govern the CPU's speed through a window.
pub fn cpu_performance() -> Result<dross_abi::cpu_performance::State> {
    use dross_abi::cpu_performance::{READ, STATE_BYTES, State};
    let mut bytes = [0u8; STATE_BYTES];
    syscall(n::CPU_PERFORMANCE, [0, READ, bytes.as_mut_ptr() as u64, 0, 0, 0])?;
    State::decode(&bytes).ok_or(Error::Io)
}

/// With the cpu-performance resource: from now on the CPU's speed is chosen between `low` and `high` percent of its
/// range, leaning to `preference` (`cpu_performance::ECONOMY` or `PERFORMANCE`).
pub fn set_cpu_performance(resource: Handle, low: u8, high: u8, preference: u64) -> Result<()> {
    let operands = [resource.0 as u64, dross_abi::cpu_performance::SET, low as u64, high as u64, preference, 0];
    syscall(n::CPU_PERFORMANCE, operands).map(|_| ())
}

/// All the RAM there is, in bytes.
pub fn memory_total() -> u64 {
    syscall(n::MEMORY_TOTAL, [0; 6]).unwrap_or(0)
}

/// Supervisor collection of unreachable native queued-capability cycles.
pub fn channel_collect(system: Handle) -> Result<u64> { syscall(n::CHANNEL_COLLECT, [system.0 as u64, 0, 0, 0, 0, 0]) }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SystemMemoryInfo {
    pub physical_free: u64,
    /// The kernel heap's physical footprint: its segments and the tables mapping them. Segments come and go
    /// as allocations move between them; free memory changes by exactly as much.
    pub heap_committed: u64,
    pub heap_used: u64,
    pub stack_tables: u64,
    /// Deferred heap or stack-table reclamation is still pending.
    pub reclaim_pending: bool,
}
/// Supervisor-only global counters. Fields are sequential samples, not an atomic snapshot.
/// The kernel logs every thread that isn't running: its system call and where it waits (System READ).
pub fn system_threads(system: Handle) -> Result<()> {
    syscall(n::SYSTEM_THREADS, [system.0 as u64, 0, 0, 0, 0, 0]).map(|_| ())
}
/// The kernel logs its memory census: each process's frames and what it holds for each (System READ).
pub fn system_memory_census(system: Handle) -> Result<()> {
    syscall(n::SYSTEM_THREADS, [system.0 as u64, 1, 0, 0, 0, 0]).map(|_| ())
}

pub fn system_memory_info(system: Handle) -> Result<SystemMemoryInfo> {
    let mut values = [0u64; 5];
    syscall(n::SYSTEM_MEMORY_INFO, [system.0 as u64, values.as_mut_ptr() as u64, 0, 0, 0, 0])?;
    Ok(SystemMemoryInfo { physical_free: values[0], heap_committed: values[1], heap_used: values[2],
        stack_tables: values[3], reclaim_pending: values[4] != 0 })
}
/// Private coordinator boundary. PREFLIGHT does not authorize PCI Restore;
/// only a successful ENTER return carrying KERNEL_READY does. Drivers, PCI,
/// AML/RTC and watchdog ownership must already be prepared by the caller.
pub fn system_suspend(system: Handle, request: &dross_abi::pm::Request) -> Result<u64> {
    syscall(n::SYSTEM_SUSPEND, [system.0 as u64, request as *const _ as u64, dross_abi::pm::Request::BYTES as u64, 0, 0, 0])
}

pub fn close(h: Handle) -> Result<()> {
    syscall(n::HANDLE_CLOSE, [h.0 as u64, 0, 0, 0, 0, 0]).map(|_| ())
}

pub fn dup(h: Handle, rights: u32) -> Result<Handle> {
    syscall(n::HANDLE_DUP, [h.0 as u64, rights as u64, 0, 0, 0, 0]).map(|h| Handle(h as u32))
}

/// Creates a child of the current default budget; requires the system resource.
pub fn account_create(system: Handle, limit: u64) -> Result<Handle> {
    syscall(n::ACCOUNT_CREATE, [system.0 as u64, limit, 0, 0, 0, 0]).map(|h| Handle(h as u32))
}

/// Derive a backing budget. Parent 0 means this process's own default account.
pub fn account_child(parent: Handle, limit: u64) -> Result<Handle> {
    syscall(n::ACCOUNT_CHILD, [parent.0 as u64, limit, 0, 0, 0, 0]).map(|h| Handle(h as u32))
}

/// The account `process` is charged to: with everything below it, the process and all it started (abi PROCESS_ACCOUNT).
pub fn process_account(process: Handle) -> Result<Handle> {
    syscall(n::PROCESS_ACCOUNT, [process.0 as u64, 0, 0, 0, 0, 0]).map(|h| Handle(h as u32))
}
/// Ends every live process charged to `account` or below it; how many (abi ACCOUNT_TERMINATE).
pub fn account_terminate(account: Handle, code: i64) -> Result<u64> {
    syscall(n::ACCOUNT_TERMINATE, [account.0 as u64, code as u64, 0, 0, 0, 0])
}
/// How many live processes are charged to `account` or below it (abi ACCOUNT_PROCESSES).
pub fn account_processes(account: Handle) -> Result<u64> {
    syscall(n::ACCOUNT_PROCESSES, [account.0 as u64, 0, 0, 0, 0, 0])
}
pub fn account_info(account: Handle) -> Result<[u64; 3]> {
    let mut info = [0u64; 3];
    syscall(n::ACCOUNT_INFO, [account.0 as u64, info.as_mut_ptr() as u64, 0, 0, 0, 0])?;
    Ok(info)
}

pub fn mem_create_in(account: Handle, size: u64, flags: u64) -> Result<Handle> {
    syscall(n::MEM_CREATE_IN, [account.0 as u64, size, flags, 0, 0, 0]).map(|h| Handle(h as u32))
}

/// A thread whose user stack is allocated and reclaimed by the kernel.
pub fn thread_start(entry: u64, arg: u64, cpu: u64, stack_bytes: u64) -> Result<Handle> {
    syscall(n::THREAD_START, [entry, arg, cpu, stack_bytes, 0, 0]).map(|h| Handle(h as u32))
}
/// Restrict a thread to the nonempty intersection of `mask` and online CPUs (WRITE capability).
pub fn thread_set_affinity(thread: Handle, mask: u64) -> Result<()> {
    syscall(n::THREAD_SETTINGS, [thread.0 as u64, 3, mask, 0, 0, 0]).map(|_| ())
}
/// Read a thread's allowed CPUs (READ capability).
pub fn thread_affinity(thread: Handle) -> Result<u64> {
    syscall(n::THREAD_SETTINGS, [thread.0 as u64, 4, 0, 0, 0, 0])
}
pub fn thread_wait(thread: Handle, deadline_ns: u64) -> Result<()> {
    syscall(n::THREAD_WAIT, [thread.0 as u64, deadline_ns, 0, 0, 0, 0]).map(|_| ())
}

pub fn timer_create() -> Result<Handle> {
    syscall(n::TIMER_CREATE, [0; 6]).map(|h| Handle(h as u32))
}
/// Arm/reset a monotonic absolute deadline. FOREVER disarms and clears EXPIRED.
pub fn timer_arm(timer: Handle, deadline_ns: u64) -> Result<()> {
    syscall(n::TIMER_ARM, [timer.0 as u64, deadline_ns, 0, 0, 0, 0]).map(|_| ())
}
pub fn timer_cancel(timer: Handle) -> Result<()> {
    syscall(n::TIMER_CANCEL, [timer.0 as u64, 0, 0, 0, 0, 0]).map(|_| ())
}

pub fn event_queue_create(capacity: usize) -> Result<Handle> {
    syscall(n::EVENT_QUEUE_CREATE, [capacity as u64, 0, 0, 0, 0, 0]).map(|h| Handle(h as u32))
}
pub fn object_subscribe(queue: Handle, source: Handle, signals: u64, key: u64) -> Result<u64> {
    syscall(n::OBJECT_SUBSCRIBE, [queue.0 as u64, source.0 as u64, signals, key, 0, 0])
}
pub fn subscription_rearm(queue: Handle, subscription: u64) -> Result<()> {
    syscall(n::SUBSCRIPTION_REARM, [queue.0 as u64, subscription, 0, 0, 0, 0]).map(|_| ())
}
pub fn subscription_cancel(queue: Handle, subscription: u64) -> Result<()> {
    syscall(n::SUBSCRIPTION_CANCEL, [queue.0 as u64, subscription, 0, 0, 0, 0]).map(|_| ())
}
/// Arms `rearm` again and takes every event waiting into `out`, at least one or TimedOut. `rearm` may not be longer than `out`.
pub fn event_wait(queue: Handle, rearm: &[u64], out: &mut [dross_abi::event::Event], deadline_ns: u64) -> Result<usize> {
    syscall(n::EVENT_WAIT, [queue.0 as u64, rearm.as_ptr() as u64, rearm.len() as u64, out.as_mut_ptr() as u64, out.len() as u64, deadline_ns]).map(|count| count as usize)
}
pub fn event_post(queue: Handle, key: u64, value: u64) -> Result<()> {
    syscall(n::EVENT_POST, [queue.0 as u64, key, value, 0, 0, 0]).map(|_| ())
}
/// How many messages the other end has read, ever, wrapping, and how many of this end's wait for it.
pub fn channel_progress(channel: Handle) -> Result<(u32, u32)> {
    syscall(n::CHANNEL_PROGRESS, [channel.0 as u64, 0, 0, 0, 0, 0]).map(|v| ((v >> 32) as u32, v as u32))
}
pub fn channel_signal_peer(channel: Handle, mask: u64, bits: u64) -> Result<()> {
    syscall(n::CHANNEL_SIGNAL_PEER, [channel.0 as u64, mask, bits, 0, 0, 0]).map(|_| ())
}
pub fn event_queue_wait(queue: Handle, deadline_ns: u64) -> Result<dross_abi::event::Event> {
    let mut event = dross_abi::event::Event::default();
    syscall(n::EVENT_QUEUE_WAIT, [queue.0 as u64, &mut event as *mut _ as u64, deadline_ns, 0, 0, 0])?;
    Ok(event)
}

pub fn mem_create(size: u64, flags: u64) -> Result<Handle> {
    syscall(n::MEM_CREATE, [size, flags, 0, 0, 0, 0]).map(|h| Handle(h as u32))
}

pub fn mem_size(h: Handle) -> Result<u64> {
    syscall(n::MEM_SIZE, [h.0 as u64, 0, 0, 0, 0, 0])
}

/// The `size` bytes of memory `h` from `offset` (both whole pages) as a memory of their own, with `h`'s rights: the
/// same pages, not a copy. A slice of a boot module is as immutable as the module, so a program started from it shares
/// its read-only segments with it (kernel/src/process.rs). Needs MAP on `h`.
pub fn mem_slice(h: Handle, offset: u64, size: u64) -> Result<Handle> {
    syscall(n::MEM_SLICE, [h.0 as u64, offset, size, 0, 0, 0]).map(|h| Handle(h as u32))
}

/// Whether memory `h` can never change: a boot module, or a slice or view of one (OBJECT_INFO's immutable bit).
pub fn mem_immutable(h: Handle) -> bool {
    let mut words = [0u64; 6];
    syscall(n::OBJECT_INFO, [h.0 as u64, words.as_mut_ptr() as u64, 0, 0, 0, 0]).is_ok() && words[0] == 1 && words[3] & 8 != 0
}

/// One ordinary RAM view over complete child Memory objects. Children remain
/// owned independently; the view retains them and intersects their handle rights.
/// This grants no physical-address query, DMA scope or hardware mapping authority.
pub fn mem_compose(parts: &[Handle]) -> Result<Handle> {
    if parts.is_empty() || parts.len() > 1024 { return Err(Error::InvalidArgs); }
    // MEM_COMPOSE's word array is u64 even though native handles are u32.
    let mut words = alloc::vec::Vec::new();
    words.try_reserve_exact(parts.len()).map_err(|_| Error::NoMemory)?;
    words.extend(parts.iter().map(|handle| handle.0 as u64));
    syscall(n::MEM_COMPOSE, [words.as_ptr() as u64, words.len() as u64, 0, 0, 0, 0])
        .map(|handle| Handle(handle as u32))
}

pub fn mem_physical(resource: Handle, phys: u64, size: u64) -> Result<Handle> {
    syscall(n::MEM_PHYSICAL, [resource.0 as u64, phys, size, 0, 0, 0]).map(|h| Handle(h as u32))
}

/// Maps the physical range `phys..phys + size` from `resource` with `flags`, leaving out any pages the kernel
/// keeps for itself (`MEM_PHYSICAL` refuses them with `AccessDenied`, such as the configuration space of a
/// kernel-owned PCI function). Returns each mapped run as (physical base, length, address), in order.
pub fn map_physical_runs(resource: Handle, phys: u64, size: u64, flags: u64) -> Result<alloc::vec::Vec<(u64, u64, u64)>> {
    fn map(resource: Handle, phys: u64, size: u64, flags: u64, runs: &mut alloc::vec::Vec<(u64, u64, u64)>) -> Result<()> {
        match mem_physical(resource, phys, size) {
            Ok(memory) => {
                let mapped = vm_map(memory, 0, size, 0, flags);
                let _ = close(memory);
                runs.push((phys, size, mapped?));
                Ok(())
            }
            Err(Error::AccessDenied) if size > 4096 => {
                let half = (size / 2).next_multiple_of(4096).min(size - 4096);
                map(resource, phys, half, flags, runs)?;
                map(resource, phys + half, size - half, flags, runs)
            }
            Err(Error::AccessDenied) => Ok(()),
            Err(e) => Err(e),
        }
    }
    let mut runs = alloc::vec::Vec::new();
    map(resource, phys, size, flags, &mut runs)?;
    Ok(runs)
}

/// Returns the address (`addr` 0: the kernel chooses).
pub fn vm_map(mem: Handle, offset: u64, len: u64, addr: u64, flags: u64) -> Result<u64> {
    syscall(n::VM_MAP, [mem.0 as u64, offset, len, addr, flags, 0])
}

pub fn vm_unmap(addr: u64, len: u64) -> Result<()> {
    syscall(n::VM_UNMAP, [addr, len, 0, 0, 0, 0]).map(|_| ())
}

/// Operate on this process's own address space, without a Process capability.
pub fn vm_control(operation: u64, address: u64, length: u64, flags: u64) -> Result<u64> {
    syscall(n::VM_CONTROL, [operation, address, length, flags, 0, 0])
}

/// Registered current stack allocation, excluding guards; high is exclusive.
pub fn thread_stack_bounds() -> Result<(u64, u64)> {
    let mut out = [0u64; 2];
    syscall(n::THREAD_STACK_BOUNDS, [out.as_mut_ptr() as u64, 0, 0, 0, 0, 0])?;
    Ok((out[0], out[1]))
}

/// The memory object mapped at `addr`, the address's offset in it, and how many bytes of the mapping follow.
pub fn vm_memory(addr: u64) -> Result<(Handle, u64, u64)> {
    let mut out = [0u64; 2];
    let h = syscall(n::VM_MEMORY, [addr, out.as_mut_ptr() as u64, 0, 0, 0, 0])?;
    Ok((Handle(h as u32), out[0], out[1]))
}

/// Starts the ELF image in `image` as a new process with `bootstrap` (moved) as its handle 1.
pub fn spawn(image: Handle, name: &str, bootstrap: Option<Handle>, cpu: u64) -> Result<Handle> {
    syscall(n::SPAWN, [image.0 as u64, name.as_ptr() as u64, name.len() as u64, bootstrap.map_or(0, |h| h.0 as u64), cpu, 0]).map(|h| Handle(h as u32))
}

/// Select an existing account as the child's shared/default funding account.
pub fn spawn_in(account: Handle, image: Handle, name: &str, bootstrap: Option<Handle>, cpu: u64) -> Result<Handle> {
    syscall(n::SPAWN, [image.0 as u64, name.as_ptr() as u64, name.len() as u64, bootstrap.map_or(0, |h| h.0 as u64), cpu, account.0 as u64]).map(|h| Handle(h as u32))
}

/// Native ELF launch, with the private kernel fault endpoint installed before
/// the first thread is published. Bootstrap moves only if launch succeeds.
pub fn spawn_native_supervised(image: Handle, name: &str, bootstrap: Option<Handle>, cpu: u64,
                               account: Option<Handle>, endpoint: Handle) -> Result<Handle> {
    native_spawn(n::SPAWN_NATIVE_SUPERVISED, image, name, bootstrap, cpu, account, Some(endpoint), None)
}

/// Native ELF launch lending `toolkit`, the shared toolkit the program may be linked against (its `Dross`
/// TOOLKIT_NOTE): the kernel maps it beside the program, or refuses with NotFound when the program names another.
/// A program that names none ignores it. As `spawn`/`spawn_in` otherwise; bootstrap moves only if launch succeeds.
pub fn spawn_with_toolkit(image: Handle, name: &str, bootstrap: Option<Handle>, cpu: u64, account: Option<Handle>,
                          toolkit: Option<Handle>) -> Result<Handle> {
    native_spawn(n::SPAWN_NATIVE, image, name, bootstrap, cpu, account, None, toolkit)
}

#[allow(clippy::too_many_arguments)]
fn native_spawn(number: u64, image: Handle, name: &str, bootstrap: Option<Handle>, cpu: u64, account: Option<Handle>,
                supervisor: Option<Handle>, toolkit: Option<Handle>) -> Result<Handle> {
    let request = dross_abi::task::NativeSpawn {
        version: (dross_abi::task::NativeSpawn::VERSION).to_le(),
        bytes: (dross_abi::task::NativeSpawn::BYTES).to_le(),
        image: (image.0 as u64).to_le(),
        name: (name.as_ptr() as u64).to_le(),
        name_length: (name.len() as u64).to_le(),
        bootstrap: bootstrap.map_or(0, |h| h.0 as u64).to_le(),
        cpu: cpu.to_le(),
        account: account.map_or(0, |h| h.0 as u64).to_le(),
        supervisor: supervisor.map_or(0, |h| h.0 as u64).to_le(),
        toolkit: toolkit.map_or(0, |h| h.0 as u64).to_le(),
    };
    syscall(number, [&request as *const _ as u64, dross_abi::task::NativeSpawn::BYTES, 0, 0, 0, 0])
        .map(|h| Handle(h as u32))
}

/// Waits for a process to end; returns its exit code.
pub fn process_wait(p: Handle, deadline: u64) -> Result<i64> {
    syscall(n::PROCESS_WAIT, [p.0 as u64, deadline, 0, 0, 0, 0]).map(|c| c as i64)
}

pub fn channel_create() -> Result<(Handle, Handle)> {
    syscall(n::CHANNEL_CREATE, [0; 6]).map(|v| (Handle(v as u32), Handle((v >> 32) as u32)))
}

/// Sends bytes and handles (the handles move to the reader).
pub fn channel_write(ch: Handle, bytes: &[u8], handles: &[Handle]) -> Result<()> {
    #[cfg(target_endian = "big")]
    let storage = {
        if handles.len() > dross_abi::MSG_HANDLES { return Err(Error::InvalidArgs); }
        let mut wire = [Handle(0); dross_abi::MSG_HANDLES];
        for (dst, h) in wire.iter_mut().zip(handles) { *dst = Handle(h.0.to_le()); }
        wire
    };
    #[cfg(target_endian = "big")]
    let handles = &storage[..handles.len()];
    syscall(n::CHANNEL_WRITE, [ch.0 as u64, bytes.as_ptr() as u64, bytes.len() as u64, handles.as_ptr() as u64, handles.len() as u64, 0]).map(|_| ())
}

/// Receives into the buffers; returns (bytes, handles) received.
pub fn channel_read(ch: Handle, bytes: &mut [u8], handles: &mut [Handle], deadline: u64) -> Result<(usize, usize)> {
    syscall(n::CHANNEL_READ, [ch.0 as u64, bytes.as_mut_ptr() as u64, bytes.len() as u64, handles.as_mut_ptr() as u64, handles.len() as u64, deadline])
        .map(|v| {
            let count = (v >> 32) as usize;
            #[cfg(target_endian = "big")]
            for h in handles.iter_mut().take(count) { h.0 = u32::from_le(h.0); }
            ((v & 0xffff_ffff) as usize, count)
        })
}

/// What `channel_read_sized` first offers a message's bytes. Most messages are requests of a few dozen bytes, and room
/// for MSG_BYTES (64 KiB) for every read, zeroed each time, was a quarter of a small service's memory on the 112 MB
/// VAIO: its bootstrap's and first request's buffers took a second heap arena.
pub const FIRST_READ_BYTES: usize = 4096;

/// `channel_read` into `bytes`, made FIRST_READ_BYTES long, or MSG_BYTES for a message longer than that, which stays
/// queued (BufferTooSmall) until there is room for it. `bytes` keeps that length; the bytes read are the first ones.
/// NoMemory if there is no room for the buffer, with nothing read.
pub fn channel_read_sized(
    ch: Handle,
    bytes: &mut alloc::vec::Vec<u8>,
    handles: &mut [Handle],
    deadline: u64,
) -> Result<(usize, usize)> {
    let mut room = FIRST_READ_BYTES.max(bytes.len()).min(dross_abi::MSG_BYTES);
    loop {
        bytes.try_reserve_exact(room.saturating_sub(bytes.len())).map_err(|_| Error::NoMemory)?;
        bytes.resize(room, 0);
        match channel_read(ch, bytes, handles, deadline) {
            Err(Error::BufferTooSmall) if room < dross_abi::MSG_BYTES => room = dross_abi::MSG_BYTES,
            result => return result,
        }
    }
}

/// Read a data-message prefix with a cursor shared by all endpoint readers.
/// Handle-bearing messages are rejected without consumption. Empty messages
/// return zero; PeerClosed means that all queued bytes have been consumed.
pub fn channel_read_bytes(ch: Handle, bytes: &mut [u8], deadline: u64) -> Result<usize> {
    syscall(n::CHANNEL_READ_BYTES, [ch.0 as u64, bytes.as_mut_ptr() as u64, bytes.len() as u64, deadline, 0, 0]).map(|n| n as usize)
}

pub fn channel_bind(ch: Handle, notification: Handle, bits: u64) -> Result<()> {
    syscall(n::CHANNEL_BIND, [ch.0 as u64, notification.0 as u64, bits, 0, 0, 0]).map(|_| ())
}

pub fn notify_create() -> Result<Handle> {
    syscall(n::NOTIFY_CREATE, [0; 6]).map(|h| Handle(h as u32))
}

pub fn notify_signal(h: Handle, bits: u64) -> Result<()> {
    syscall(n::NOTIFY_SIGNAL, [h.0 as u64, bits, 0, 0, 0, 0]).map(|_| ())
}

/// Waits for any bit; returns (and clears) them all.
pub fn notify_wait(h: Handle, deadline: u64) -> Result<u64> {
    syscall(n::NOTIFY_WAIT, [h.0 as u64, deadline, 0, 0, 0, 0])
}

/// Sleeps while `word` holds `expected`, until `unpark` or the deadline. ShouldWait if it doesn't hold it.
/// A wake may have no matching change, so check the word in a loop.
pub fn park(word: &AtomicU32, expected: u32, deadline: u64) -> Result<()> {
    park_address(word.as_ptr() as u64, expected, deadline)
}

/// `park` by address. The kernel checks the address.
pub fn park_address(address: u64, expected: u32, deadline: u64) -> Result<()> {
    syscall(n::PARK, [address, expected as u64, deadline, 0, 0, 0]).map(|_| ())
}

/// Wakes up to `count` threads parked on `word`, oldest first. Returns how many.
pub fn unpark(word: &AtomicU32, count: u64) -> Result<u64> {
    syscall(n::UNPARK, [word.as_ptr() as u64, count, 0, 0, 0, 0])
}

pub fn resource_sub(r: Handle, base: u64, size: u64) -> Result<Handle> {
    syscall(n::RESOURCE_SUB, [r.0 as u64, base, size, 0, 0, 0]).map(|h| Handle(h as u32))
}

pub fn ioport_enable(r: Handle, port: u16, count: u32) -> Result<()> {
    syscall(n::IOPORT_ENABLE, [r.0 as u64, port as u64, count as u64, 0, 0, 0]).map(|_| ())
}

/// An MSI vector that signals `bits` on `notification`. Returns the interrupt and the (address, data) to
/// program into the device. `requester`: the PCI function that sends it (required where the IOMMU remaps
/// interrupts; the data then works only from that function).
pub fn irq_msi(irq: Handle, notification: Handle, bits: u64, cpu: u64, requester: Option<u16>) -> Result<(Handle, u64, u32)> {
    let mut out = [0u8; 12];
    let requester = requester.map_or(0, |bdf| dross_abi::irq::REQUESTER | bdf as u64);
    let h = syscall(n::IRQ_MSI, [irq.0 as u64, notification.0 as u64, bits, cpu, out.as_mut_ptr() as u64, requester])?;
    Ok((Handle(h as u32), u64::from_le_bytes(out[..8].try_into().unwrap()), u32::from_le_bytes(out[8..].try_into().unwrap())))
}

pub fn dma_domain_create(iommu: Handle) -> Result<Handle> {
    syscall(n::DMA_DOMAIN_CREATE, [iommu.0 as u64, 0, 0, 0, 0, 0]).map(|h| Handle(h as u32))
}

pub fn dma_attach(domain: Handle, iommu: Handle, bdf: u16) -> Result<()> {
    syscall(n::DMA_ATTACH, [domain.0 as u64, iommu.0 as u64, bdf as u64, 0, 0, 0]).map(|_| ())
}

pub fn dma_map(domain: Handle, mem: Handle, offset: u64, len: u64, iova: u64, flags: u64) -> Result<()> {
    syscall(n::DMA_MAP, [domain.0 as u64, mem.0 as u64, offset, len, iova, flags]).map(|_| ())
}

pub fn dma_unmap(domain: Handle, iova: u64, len: u64) -> Result<()> {
    syscall(n::DMA_UNMAP, [domain.0 as u64, iova, len, 0, 0, 0]).map(|_| ())
}

/// Authenticate the board's fixed GPU ZAP image. The trusted power owner must
/// remain held throughout authentication and subsequent GPU startup.
pub fn authenticate_zap(authority: Handle, immutable_elf: Handle) -> Result<()> {
    syscall(n::AUTHENTICATE_ZAP, [authority.0 as u64, immutable_elf.0 as u64, 0, 0, 0, 0]).map(|_| ())
}

/// Acquire this process's fixed platform profile; no user-supplied power-ready flag or raw operation.
/// One USB session step (`USB_SESSION_STEP`): Ok((live, DSTS)).
pub fn usb_session_step() -> Result<(bool, u32)> {
    syscall(n::USB_SESSION_STEP, [0; 6]).map(|v| (v & 1 != 0, (v >> 32) as u32))
}

pub fn platform_power_acquire(authority: Handle) -> Result<Handle> {
    syscall(n::PLATFORM_POWER_ACQUIRE, [authority.0 as u64,0,0,0,0,0]).map(|h| Handle(h as u32))
}

/// Ensure GX retention under the actual process-bound kernel GPU power lease.
/// The sole operation is fixed; this cannot turn GX off/on or select a value.
pub fn gpu_gx_control(lease:Handle)->Result<()>{
    syscall(n::GPU_GX_CONTROL,[lease.0 as u64,0,0,0,0,0]).map(|_|())
}


/// Copy `length` bytes of `source` into a never-writable Memory, kept only if it is a
/// pinned modem firmware file (abi MEM_SEAL_FIRMWARE). `authority` is the modem-start
/// authority (`resource/qcom-mss-start`).
pub fn mem_seal_firmware(authority: Handle, source: Handle, length: u64) -> Result<Handle> {
    syscall(n::MEM_SEAL_FIRMWARE, [authority.0 as u64, source.0 as u64, length, 0, 0, 0]).map(|h| Handle(h as u32))
}
/// One fixed readonly CMDDB/APPS-ADSP SMEM metadata copy. No hardware mapping,
/// power/PAS, shared-memory write, payload or caller-selected range returns.
pub fn adsp_inventory(authority: Handle) -> Result<Handle> {
    syscall(n::ADSP_INVENTORY, [authority.0 as u64,0,0,0,0,0]).map(|h| Handle(h as u32))
}
/// One bounded step of the finite Qualcomm key qualification guard.
pub fn qcom_key_wait(authority: Handle) -> Result<()> {
    syscall(n::QCOM_KEY_WAIT, [authority.0 as u64, 0, 0, 0, 0, 0]).map(|_| ())
}
/// One `SECURE_FIRMWARE` operation (`dross_abi::secure_firmware`) on a SecureFirmware resource (OPEN) or a session.
/// Operations that hand out a handle return it as the value.
pub fn secure_firmware(handle: Handle, op: u64, a: u64, b: u64, c: u64, d: u64) -> Result<u64> {
    syscall(n::SECURE_FIRMWARE, [handle.0 as u64, op, a, b, c, d])
}
/// One `QCOM_IPC` operation (`dross_abi::secure_firmware::ipc`) on a QcomIpc resource.
pub fn qcom_ipc(authority: Handle, op: u64, a: u64) -> Result<u64> {
    syscall(n::QCOM_IPC, [authority.0 as u64, op, a, 0, 0, 0])
}
/// Fixed cold PAS1 InitImage/MemSetup under the actual profile6 owner.
/// Exact immutable OEM MDT only; initialized state grants no DSP mapping/start.
pub fn adsp_prepare(authority:Handle,power:Handle,metadata:Handle)->Result<Handle>{
    syscall(n::ADSP_PREPARE,[authority.0 as u64,power.0 as u64,metadata.0 as u64,0,0,0]).map(|h|Handle(h as u32))
}

/// Exact OEM LOAD/Auth and fresh LPASS ready under the original initialization lifecycle.
pub fn adsp_start(authority:Handle,initialized:Handle,bundle:Handle)->Result<Handle>{
    syscall(n::ADSP_START,[authority.0 as u64,initialized.0 as u64,bundle.0 as u64,0,0,0]).map(|h|Handle(h as u32))
}

/// One read-only AVCS GET_STATE over the running ADSP's APR channel: the raw state.
pub fn adsp_core_state(running:Handle)->Result<u32>{
    syscall(n::ADSP_CORE_STATE,[running.0 as u64,0,0,0,0,0]).map(|v|v as u32)
}
/// A scoped SDM845 ADSP FIFO/PCM operation (see `dross_abi::adsp_playback`).
pub fn adsp_playback(handle: Handle, op: u64, a: u64, b: u64, c: u64) -> Result<u64> {
    syscall(n::ADSP_PLAYBACK, [handle.0 as u64, op, a, b, c, 0])
}

/// The fixed speaker test tone on a Running ADSP after adsp_core_state.
pub fn adsp_speaker_tone(running:Handle)->Result<u64>{
    syscall(n::ADSP_SPEAKER_TONE,[running.0 as u64,0,0,0,0,0])
}

/// Bluetooth UART (GENI engine 6) under this process's held Bluetooth lease
/// (from `resource/qcom-bt-power`): the kernel's inventory, pin routing and
/// engine attach, once. Returns the result word (dross_abi UART_ATTACH).
pub fn uart_attach(lease: Handle) -> Result<u64> {
    syscall(n::UART_ATTACH, [lease.0 as u64, 0, 0, 0, 0, 0])
}
pub fn bt_uart_control(resource: Handle, lease: Handle, operation: u64) -> Result<u64> {
    syscall(n::BT_UART_CONTROL, [resource.0 as u64, lease.0 as u64, operation, 0, 0, 0])
}
/// One fixed line state (0-3); returns the divider.
pub fn uart_line(lease: Handle, state: u64) -> Result<u64> {
    syscall(n::UART_LINE, [lease.0 as u64, state, 0, 0, 0, 0])
}
/// Queue up to one TX FIFO of bytes; returns the state word (bits 31:0 taken,
/// 32 transmitter idle, 33 FIFO empty, 34 RX level, 35 CTS level, 39:36 pad
/// levels of CTS, RTS, TX and RX).
pub fn uart_send(lease: Handle, bytes: &[u8]) -> Result<u64> {
    syscall(n::UART_SEND, [lease.0 as u64, bytes.as_ptr() as u64, bytes.len() as u64, 0, 0, 0])
}
/// End an unfinished transmit (Linux's write flush); returns the UART_SEND
/// state word.
pub fn uart_flush(lease: Handle) -> Result<u64> {
    syscall(n::UART_SEND, [lease.0 as u64, 0, 0, 1, 0, 0])
}
/// Drain received bytes into `out`; returns how many (0 when none).
pub fn uart_recv(lease: Handle, out: &mut [u8]) -> Result<usize> {
    if out.is_empty() {
        return Ok(0);
    }
    syscall(n::UART_RECV, [lease.0 as u64, out.as_mut_ptr() as u64, out.len() as u64, 0, 0, 0]).map(|n| n as usize)
}
/// The UART error counters word (dross_abi UART_RECV with no buffer).
pub fn uart_counters(lease: Handle) -> Result<u64> {
    syscall(n::UART_RECV, [lease.0 as u64, 0, 0, 0, 0, 0])
}


/// Kernel-owned Normal-NC backing for shared device control structures. No cacheable fallback.
pub fn dma_memory_nc_create(domain: Handle, bytes: u64) -> Result<Handle> {
    syscall(n::DMA_MEMORY_NC_CREATE, [domain.0 as u64, bytes, 0, 0, 0, 0]).map(|h| Handle(h as u32))
}

/// Cache ownership transfer for isolated, pinned, mutable DMA RAM. The caller
/// must stop CPU writes before INVALIDATE and hold the device until CLEAN ends.
pub fn dma_cache_sync(memory: Handle, offset: u64, len: u64, operation: u64) -> Result<()> {
    syscall(n::DMA_CACHE_SYNC, [memory.0 as u64, offset, len, operation, 0, 0]).map(|_| ())
}

/// Starts a static Linux executable with `argv` and `envp`; `bootstrap` (moved) becomes its native handle 1.
pub fn spawn_linux(image: Handle, argv: &[&str], envp: &[&str], bootstrap: Option<Handle>) -> Result<Handle> {
    let join = |v: &[&str]| v.iter().flat_map(|s| s.bytes().chain(core::iter::once(0))).collect::<alloc::vec::Vec<u8>>();
    let (a, e) = (join(argv), join(envp));
    syscall(n::SPAWN_LINUX, [image.0 as u64, a.as_ptr() as u64, a.len() as u64, e.as_ptr() as u64, e.len() as u64, bootstrap.map_or(0, |h| h.0 as u64)])
        .map(|h| Handle(h as u32))
}

pub fn spawn_linux_in(account: Handle, image: Handle, argv: &[&str], envp: &[&str], bootstrap: Option<Handle>) -> Result<Handle> {
    let join = |v: &[&str]| v.iter().flat_map(|s| s.bytes().chain(core::iter::once(0))).collect::<alloc::vec::Vec<u8>>();
    let (argv, envp) = (join(argv), join(envp));
    let args = dross_abi::LinuxSpawnArgs { image: image.0 as u64, argv: argv.as_ptr() as u64, argv_bytes: argv.len() as u64,
        envp: envp.as_ptr() as u64, envp_bytes: envp.len() as u64, bootstrap: bootstrap.map_or(0, |h| h.0 as u64) };
    syscall(n::SPAWN_LINUX_IN, [account.0 as u64, &args as *const _ as u64, 0, 0, 0, 0]).map(|h| Handle(h as u32))
}

/// From a Linux program: an fd for a notification (polls readable while bits are pending) or a memory object
/// (mappable).
pub fn handle_fd(h: Handle) -> Result<i32> {
    syscall(n::HANDLE_FD, [h.0 as u64, 0, 0, 0, 0, 0]).map(|fd| fd as i32)
}

/// Borrow a capability to the calling process's supervisor. The original
/// handle remains owned by the caller, including when the request fails.
pub fn supervisor_borrow(operation: u64, handle: Handle) -> Result<u64> {
    syscall(n::SUPERVISOR_BORROW, [operation, handle.0 as u64, 0, 0, 0, 0])
}

/// Import a native handle into this hosted process's fd table without moving it.
/// Kernels predating SUPERVISOR_BORROW use the old adapter.
pub fn import_unix_fd(handle: Handle) -> Result<i32> {
    let fd = match supervisor_borrow(dross_abi::personality::IMPORT_FD, handle) {
        Err(Error::BadSyscall) => return handle_fd(handle),
        result => result?,
    };
    i32::try_from(fd).map_err(|_| Error::OutOfRange)
}

/// Legacy Unix disk prepare. Bound instances use their userspace admin endpoint.
pub fn system_prepare_exit(system: Handle) -> Result<()> {
    syscall(n::SYSTEM_EXIT, [system.0 as u64, 0, 1, 0, 0, 0]).map(|_| ())
}

/// Legacy prepare with an expected participant, an absolute deadline, and the filesystem status on failure.
pub fn system_prepare_exit_until(
    system: Handle,
    expect_unix: bool,
    deadline: u64,
) -> core::result::Result<(), dross_abi::personality::UnmountError> {
    let mut filesystem_status = 0i64;
    syscall(n::SYSTEM_EXIT, [system.0 as u64, 0, 1, deadline, expect_unix.into(), &mut filesystem_status as *mut i64 as u64])
        .map(|_| ())
        .map_err(|error| dross_abi::personality::UnmountError::from_status(error, filesystem_status))
}

/// Restarts the machine; `reason` (`dross_abi::restart`) says what the firmware does next. Returns only if the
/// kernel refused, as for a reason this machine can't carry.
pub fn system_reset(system: Handle, reason: u64) -> Result<()> {
    syscall(n::SYSTEM_RESET, [system.0 as u64, reason, 0, 0, 0, 0]).map(|_| ())
}

pub fn system_exit(system: Handle, code: u64) -> ! {
    let _ = syscall(n::SYSTEM_EXIT, [system.0 as u64, code, 0, 0, 0, 0]);
    exit(code as i64)
}

/// End the run immediately after a drain attempt, or at the emergency deadline.
pub fn system_exit_now(system: Handle, code: u64) -> ! {
    let _ = syscall(n::SYSTEM_EXIT, [system.0 as u64, code, 0, 1, 0, 0]);
    exit(code as i64)
}

/// Powers the machine off, once the disks are finished: ACPI S5 on a PC; where the platform has no power-off of its
/// own (or under the restart qualification build), the same end as `system_exit` with code 0.
pub fn system_power_off(system: Handle) -> ! {
    let _ = syscall(n::SYSTEM_EXIT, [system.0 as u64, 0, 2, 0, 0, 0]);
    system_exit(system, 0)
}

/// Powers the machine off after the caller's own drain attempt. `drained` is that drain's result: an incomplete
/// drain is reported to the kernel as a failed run (code 1), so no platform can certify a clean power-off.
pub fn system_power_off_now(system: Handle, drained: bool) -> ! {
    let code = u64::from(!drained);
    let _ = syscall(n::SYSTEM_EXIT, [system.0 as u64, code, 2, 1, 0, 0]);
    system_exit_now(system, code)
}
/// Deadline `ms` milliseconds from now.
pub fn after_ms(ms: u64) -> u64 {
    clock().saturating_add(ms.saturating_mul(1_000_000))
}

/// Secure kernel entropy; ShouldWait until fresh boot entropy is available.
/// No fallback to a clock, counter or fixed seed.
pub fn random(bytes: &mut [u8]) -> Result<()> {
    for chunk in bytes.chunks_mut(dross_abi::MSG_BYTES) {
        syscall(n::RANDOM, [chunk.as_mut_ptr() as u64, chunk.len() as u64, 0, 0, 0, 0])?;
    }
    Ok(())
}

/// Registers `service` as the kernel's network service (netd's end gets the sockets of Linux programs). Needs the
/// system resource; kernels built with the Unix feature only.
pub fn unix_mount(system: Handle, service: Handle, path: &str) -> Result<()> {
    syscall(n::UNIX_MOUNT, [system.0 as u64, service.0 as u64, path.as_ptr() as u64, path.len() as u64, 0, 0]).map(|_| ())
}

/// The memory of a file in the Unix tree, to start as a program. Needs the system resource; Unix kernels only.
pub fn unix_image(system: Handle, path: &str) -> Result<Handle> {
    syscall(n::UNIX_IMAGE, [system.0 as u64, path.as_ptr() as u64, path.len() as u64, 0, 0, 0]).map(|h| Handle(h as u32))
}
/// `unix_image` and the file's exact length (the memory is whole pages). None: the Unix server did not say.
pub fn unix_image_len(system: Handle, path: &str) -> Result<(Handle, Option<u64>)> {
    let mut length = 0u64;
    let handle = syscall(n::UNIX_IMAGE, [system.0 as u64, path.as_ptr() as u64, path.len() as u64,
        &mut length as *mut u64 as u64, 0, 0]).map(|h| Handle(h as u32))?;
    Ok((handle, (length != u64::MAX).then_some(length)))
}

/// Memory with no frames yet: a fault on it asks on `pager` (`u64 id, u64 cluster`), for `mem_supply` to answer.
pub fn mem_create_paged(size: u64, pager: Handle, id: u64) -> Result<Handle> {
    syscall(n::MEM_CREATE_PAGED, [size, pager.0 as u64, id, 0, 0, 0]).map(|h| Handle(h as u32))
}

/// As `mem_create_paged`, with MEM_CREATE_PAGED's `flags` (dross_abi::PAGED_PAGE_REQUESTS: a fault asks with
/// `u64 id, u64 cluster, u64 offset`, the faulting page's, and may be answered with part of the cluster).
pub fn mem_create_paged_flags(size: u64, pager: Handle, id: u64, flags: u64) -> Result<Handle> {
    syscall(n::MEM_CREATE_PAGED, [size, pager.0 as u64, id, flags, 0, 0]).map(|h| Handle(h as u32))
}

/// Gives paged memory its pages at `offset`, from `source`.
pub fn mem_supply(memory: Handle, offset: u64, source: &[u8]) -> Result<()> {
    syscall(n::MEM_SUPPLY, [memory.0 as u64, offset, source.as_ptr() as u64, source.len() as u64, 0, 0]).map(|_| ())
}

/// Tells those waiting on the cluster at `offset` that it can't be had.
pub fn mem_supply_failed(memory: Handle, offset: u64) -> Result<()> {
    syscall(n::MEM_SUPPLY, [memory.0 as u64, offset, 0, 0, 0, 0]).map(|_| ())
}

pub fn unix_net_register(system: Handle, service: Handle) -> Result<()> {
    syscall(n::UNIX_NET_REGISTER, [system.0 as u64, service.0 as u64, 0, 0, 0, 0]).map(|_| ())
}

/// Start a Linux process with a userspace syscall server. The endpoint is retained,
/// bootstrap is moved, and descendants inherit the server through fork and exec.
pub fn spawn_linux_served(endpoint: Handle, image: Handle, argv: &[&str], envp: &[&str], bootstrap: Option<Handle>, account: Option<Handle>) -> Result<Handle> {
    let join = |v: &[&str]| v.iter().flat_map(|s| s.bytes().chain(core::iter::once(0))).collect::<alloc::vec::Vec<u8>>();
    let (argv, envp) = (join(argv), join(envp));
    let args = dross_abi::LinuxSpawnArgs { image: image.0 as u64, argv: argv.as_ptr() as u64, argv_bytes: argv.len() as u64,
        envp: envp.as_ptr() as u64, envp_bytes: envp.len() as u64, bootstrap: bootstrap.map_or(0, |h| h.0 as u64) };
    syscall(n::SPAWN_LINUX_SERVED, [endpoint.0 as u64, &args as *const _ as u64, account.map_or(0, |h| h.0 as u64), 0, 0, 0]).map(|h| Handle(h as u32))
}

/// Use a delegated launch endpoint. Older image graphs omit the grant and
/// keep the legacy default. A failure on an explicit endpoint is terminal.
pub fn spawn_linux_on(endpoint: Option<Handle>, image: Handle, argv: &[&str], envp: &[&str], bootstrap: Option<Handle>) -> Result<Handle> {
    match endpoint {
        Some(endpoint) => spawn_linux_served(endpoint, image, argv, envp, bootstrap, None),
        None => spawn_linux(image, argv, envp, bootstrap),
    }
}

/// Construct an address space; executable loading belongs to its supervisor.
pub fn process_create(account: Option<Handle>, endpoint: Option<Handle>, name: &str, bootstrap: Option<Handle>) -> Result<Handle> {
    process_create_with_mode(account, endpoint, name, bootstrap, 0)
}

/// Construct an explicitly Linux-enrolled address space for a Linux supervisor.
pub fn process_create_linux(account: Handle, endpoint: Handle, name: &str) -> Result<Handle> {
    process_create_with_mode(Some(account), Some(endpoint), name, None, dross_abi::task::SUPERVISOR_LINUX)
}

fn process_create_with_mode(account: Option<Handle>, endpoint: Option<Handle>, name: &str, bootstrap: Option<Handle>, mode: u64) -> Result<Handle> {
    syscall(n::PROCESS_CREATE, [
        account.map_or(0, |h| h.0 as u64),
        endpoint.map_or(0, |h| h.0 as u64),
        name.as_ptr() as u64,
        name.len() as u64,
        bootstrap.map_or(0, |h| h.0 as u64),
        mode,
    ]).map(|h| Handle(h as u32))
}
pub fn process_map(process: Handle, memory: Handle, mapping: dross_abi::task::Map) -> Result<u64> {
    syscall(n::PROCESS_MAP, [process.0 as u64, memory.0 as u64, &mapping as *const _ as u64, 0, 0, 0])
}
pub fn process_start(process: Handle, entry: u64, stack: u64, tls: u64, cpu: u64) -> Result<Handle> {
    syscall(n::PROCESS_START, [process.0 as u64, entry, stack, tls, cpu, 0]).map(|h|Handle(h as u32))
}

pub fn thread_self() -> u64 { syscall(n::THREAD_SELF, [0; 6]).expect("native thread identity") }
pub fn process_terminate(process: Handle, code: i64) -> Result<()> { syscall(n::PROCESS_TERMINATE, [process.0 as u64, code as u64, 0, 0, 0, 0]).map(|_|()) }
pub fn thread_terminate(thread: Handle) -> Result<()> { syscall(n::THREAD_TERMINATE, [thread.0 as u64, 0, 0, 0, 0, 0]).map(|_|()) }
pub fn process_info(process: Handle) -> Result<dross_abi::task::Info> {
    let mut info = dross_abi::task::Info::default(); syscall(n::PROCESS_INFO, [process.0 as u64, &mut info as *mut _ as u64, 0, 0, 0, 0])?; Ok(info)
}
pub fn process_self_id() -> u32 {
    syscall(n::PROCESS_SELF_ID, [0; 6]).unwrap_or(0) as u32
}
pub fn process_vm(process: Handle, operation: u64, address: u64, length: u64, flags: u64) -> Result<u64> { syscall(n::PROCESS_VM, [process.0 as u64, operation, address, length, flags, 0]) }
pub fn process_start_context(process: Handle, context: &dross_abi::task::Context, cpu: u64) -> Result<Handle> {
    syscall(n::PROCESS_START_CONTEXT, [process.0 as u64, context as *const _ as u64, cpu, 0, 0, 0]).map(|h|Handle(h as u32))
}

pub fn process_copy_space(source: Handle, target: Handle, shared: bool) -> Result<()> { syscall(n::PROCESS_COPY_SPACE, [source.0 as u64, target.0 as u64, shared as u64, 0, 0, 0]).map(|_|()) }
pub fn process_start_snapshot(process: Handle, snapshot: Handle, context: &dross_abi::task::Context) -> Result<Handle> { syscall(n::PROCESS_START_SNAPSHOT, [process.0 as u64, snapshot.0 as u64, context as *const _ as u64, 0, 0, 0]).map(|h|Handle(h as u32)) }
pub fn thread_interrupt(thread: Handle) -> Result<()> { syscall(n::THREAD_INTERRUPT, [thread.0 as u64, 0, 0, 0, 0, 0]).map(|_|()) }

/// Low-level native escape for system services implementing typed capability protocols.
#[doc(hidden)]
pub fn raw(number: u64, arguments: [u64; 6]) -> Result<u64> { syscall(number, arguments) }
#[cfg(target_arch = "riscv64")]
#[inline(always)]
fn syscall(nr: u64, a: [u64; 6]) -> Result<u64> {
    let status: i64; let value: u64;
    unsafe { core::arch::asm!("ecall", in("a7") nr | dross_abi::NATIVE,
        inlateout("a0") a[0] => status, inlateout("a1") a[1] => value,
        in("a2") a[2], in("a3") a[3], in("a4") a[4], in("a5") a[5], options(nostack)); }
    if status == 0 { Ok(value) } else { Err(Error::from_status(status).unwrap_or(Error::BadSyscall)) }
}

#[cfg(all(target_arch = "aarch64", not(target_vendor = "apple")))]
#[inline(always)]
fn syscall(nr: u64, a: [u64; 6]) -> Result<u64> {
    let status: i64; let value: u64;
    unsafe { core::arch::asm!("svc #0", in("x8") nr | dross_abi::NATIVE,
        inlateout("x0") a[0] => status, inlateout("x1") a[1] => value,
        in("x2") a[2], in("x3") a[3], in("x4") a[4], in("x5") a[5], options(nostack)); }
    if status == 0 { Ok(value) } else { Err(Error::from_status(status).unwrap_or(Error::BadSyscall)) }
}

/// Bind a device's wired interrupt capability to a notification.
pub fn irq_bind(resource:Handle,source:u32,notification:Handle,bits:u64,cpu:u32)->Result<Handle> {
    syscall(n::IRQ_BIND,[resource.0 as u64,source as u64,notification.0 as u64,bits,cpu as u64,0]).map(|h|Handle(h as u32))
}
/// x86: GSI `source` (resource/gsi), signalling as `flags` says (dross_abi::irq::*; 0: as the firmware says).
pub fn irq_bind_flags(resource:Handle,source:u32,notification:Handle,bits:u64,cpu:u32,flags:u64)->Result<Handle> {
    syscall(n::IRQ_BIND,[resource.0 as u64,source as u64,notification.0 as u64,bits,cpu as u64,flags]).map(|h|Handle(h as u32))
}
pub fn irq_ack(irq:Handle)->Result<()> {syscall(n::IRQ_ACK,[irq.0 as u64,0,0,0,0,0]).map(|_|())}

/// Explicit coherent physical DMA for a trusted bus master without an IOMMU.
/// The kernel retains backing until dma_buffer_reclaim, even if all handles
/// close or this process exits. The driver must quiesce before reclamation.
pub fn dma_buffer_create(resource:Handle,size:u64)->Result<(Handle,u64)> {
    let mut physical=0u64;
    let memory=syscall(n::DMA_BUFFER,[resource.0 as u64,dross_abi::dma::physical::ALLOCATE,size,&mut physical as *mut _ as u64,0,0])?;
    Ok((Handle(memory as u32),physical))
}
pub fn dma_buffer_reclaim(resource:Handle,memory:Handle)->Result<()> {
    syscall(n::DMA_BUFFER,[resource.0 as u64,dross_abi::dma::physical::RECLAIM,memory.0 as u64,0,0,0]).map(|_|())
}

/// Whole private 16 KiB granules for an explicitly trusted coherent DMA owner.
/// The u64 physical base names only this new allocation. The resource's domain
/// is allocation custody, not an IOMMU; the owner must enforce UAT/client mappings.
/// The kernel pins backing and its account charge across handle close/owner crash.
pub fn dma_private_buffer_create(resource: Handle, size: u64) -> Result<(Handle, u64)> {
    let mut physical = 0u64;
    let memory = syscall(n::DMA_BUFFER, [resource.0 as u64,
        dross_abi::dma::private::ALLOCATE_16K, size, &mut physical as *mut _ as u64, 0, 0])?;
    Ok((Handle(memory as u32), physical))
}
/// Pin a writable RAM Memory the owner was given; `granules` receives each
/// 16 KiB granule's physical address. Returns the granule count.
pub fn dma_private_import(resource: Handle, memory: Handle, granules: &mut [u64]) -> Result<usize> {
    syscall(n::DMA_BUFFER, [resource.0 as u64, dross_abi::dma::private::IMPORT,
        memory.0 as u64, granules.as_mut_ptr() as u64, granules.len() as u64, 0]).map(|n| n as usize)
}
/// The trusted owner must prove hardware cannot reach this backing before reclaim.
pub fn dma_private_buffer_reclaim(resource: Handle, memory: Handle) -> Result<()> {
    syscall(n::DMA_BUFFER, [resource.0 as u64, dross_abi::dma::private::RECLAIM,
        memory.0 as u64, 0, 0, 0]).map(|_| ())
}
/// A trusted supervisor has stopped allocations and proved whole-scope reset/quiescence.
/// Unpins that scope even after the owner lost every handle. Other mappings and
/// handles still retain ordinary memory. Returns bytes unpinned, not RAM freed.
pub fn dma_private_domain_reclaim(resource: Handle) -> Result<u64> {
    syscall(n::DMA_BUFFER, [resource.0 as u64, dross_abi::dma::private::RECLAIM_DOMAIN, 0, 0, 0, 0])
}

/// The exact platform-issued capability permits one fixed privileged device
/// translation invalidate. This grants no allocation, mapping or arbitrary
/// instruction/sysreg authority; a PrivateDma custody grant is not sufficient.
pub fn device_translation_invalidate(resource: Handle) -> Result<()> {
    syscall(n::DEVICE_TRANSLATION_INVALIDATE, [resource.0 as u64, 0, 0, 0, 0, 0]).map(|_| ())
}

/// Read physical-counter nanoseconds through an exact platform-issued device
/// timestamp capability. Grants no register selection or counter controls.
pub fn device_timestamp(resource: Handle) -> Result<u64> {
    syscall(n::DEVICE_TIMESTAMP, [resource.0 as u64, 0, 0, 0, 0, 0])
}

/// Copy immutable target-native extended state; this does not delegate write authority.
pub fn execution_read(snapshot: Handle, offset: u64, bytes: &mut [u8]) -> Result<()> {
    syscall(n::EXECUTION_READ, [snapshot.0 as u64,offset,bytes.as_mut_ptr() as u64,bytes.len() as u64,0,0]).map(|_|())
}
pub fn process_icache(process: Handle, start: u64, end: u64) -> Result<()> {
    syscall(n::PROCESS_ICACHE, [process.0 as u64,start,end,0,0,0]).map(|_|())
}

pub fn process_barrier(process: Handle) -> Result<()> {
    syscall(n::PROCESS_BARRIER,[process.0 as u64,0,0,0,0,0]).map(|_|())
}

/// Finish a forwarded call with `value` if there is one, then wait for the next message. Bytes, handles, and
/// whether the kernel's forwarding path wrote it.
pub fn personality_next(service: Handle, finish: Option<(Handle, u64)>, bytes: &mut [u8], handles: &mut [Handle]) -> Result<(usize, usize, bool)> {
    let (bytes, handles, flags) = personality_next_flags(service, finish, bytes, handles)?;
    Ok((bytes, handles, flags & dross_abi::personality::NEXT_FORWARDED != 0))
}

/// PERSONALITY_NEXT with its kernel-stamped origin bits.
pub fn personality_next_flags(service: Handle, finish: Option<(Handle, u64)>, bytes: &mut [u8], handles: &mut [Handle]) -> Result<(usize, usize, u64)> {
    let (reply, value) = finish.map_or((0, 0), |(reply, value)| (reply.0 as u64, value));
    let result = syscall(n::PERSONALITY_NEXT, [service.0 as u64, reply, value, bytes.as_mut_ptr() as u64, bytes.len() as u64 | (handles.len() as u64) << 32, handles.as_mut_ptr() as u64])?;
    Ok((result as u32 as usize, ((result >> 32) & 0xffff) as usize, result & (dross_abi::personality::NEXT_FORWARDED | dross_abi::personality::NEXT_BORROWED)))
}


/// Claim the exact fixed actuator slot; successful claim removes TRANSFER.
/// Native bootstrap currently grants low-check authority only.
pub fn audio_cutoff_claim(h: Handle) -> Result<u64> {
    syscall(
        n::AUDIO_CUTOFF,
        [h.0 as u64, dross_abi::audio_cutoff::CLAIM, 0, 0, 0, 0],
    )
}
pub fn audio_cutoff_begin(h: Handle, epoch: u64) -> Result<u64> {
    syscall(
        n::AUDIO_CUTOFF,
        [
            h.0 as u64,
            dross_abi::audio_cutoff::BEGIN_MUTED_INIT,
            epoch,
            0,
            0,
            0,
        ],
    )
}
pub fn audio_cutoff_renew(
    h: Handle,
    epoch: u64,
    f: &dross_abi::audio_cutoff::Feedback,
) -> Result<u64> {
    syscall(
        n::AUDIO_CUTOFF,
        [
            h.0 as u64,
            dross_abi::audio_cutoff::RENEW,
            epoch,
            f as *const _ as u64,
            dross_abi::audio_cutoff::Feedback::BYTES as u64,
            0,
        ],
    )
}
pub fn audio_cutoff_revoke(h: Handle, epoch: u64) -> Result<u64> {
    syscall(
        n::AUDIO_CUTOFF,
        [h.0 as u64, dross_abi::audio_cutoff::REVOKE, epoch, 0, 0, 0],
    )
}
/// Fixed kernel100 ms same-low store/readback timing check. No high operation,
/// selectable duration or physical speaker-mute/250 ms protection claim.
pub fn audio_cutoff_low_check(h: Handle, epoch: u64) -> Result<u64> {
    syscall(
        n::AUDIO_CUTOFF,
        [
            h.0 as u64,
            dross_abi::audio_cutoff::LOW_CHECK,
            epoch,
            0,
            0,
            0,
        ],
    )
}
pub fn audio_cutoff_query(h: Handle, epoch: u64) -> Result<dross_abi::audio_cutoff::Snapshot> {
    let mut s = dross_abi::audio_cutoff::Snapshot::default();
    syscall(
        n::AUDIO_CUTOFF,
        [
            h.0 as u64,
            dross_abi::audio_cutoff::QUERY,
            epoch,
            &mut s as *mut _ as u64,
            dross_abi::audio_cutoff::Snapshot::BYTES as u64,
            0,
        ],
    )?;
    Ok(s)
}

/// One-use fixed initial-boot SID2 deny. No DMA, wake or power authority.
pub fn sio_admac_deny_claim(h:Handle)->Result<u64>{syscall(n::SIO_ADMAC_DENY,[h.0 as u64,0,0,0,0,0])}
pub fn sio_admac_deny_advance(h:Handle,epoch:u64)->Result<u64>{syscall(n::SIO_ADMAC_DENY,[h.0 as u64,1,epoch,0,0,0])}
pub fn sio_admac_deny_query(h:Handle,epoch:u64)->Result<dross_abi::sio_admac_deny::Snapshot>{
 let mut s=dross_abi::sio_admac_deny::Snapshot::default();
 syscall(n::SIO_ADMAC_DENY,[h.0 as u64,2,epoch,&mut s as*mut _ as u64,dross_abi::sio_admac_deny::Snapshot::BYTES as u64,0])?;Ok(s)
}

