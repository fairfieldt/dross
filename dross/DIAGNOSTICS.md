# Crash and freeze diagnostics

What the log says when a program crashes, the kernel panics or a machine stops making progress, where that log
goes, and how to turn its addresses into functions and lines. Everything here is in the kernel log, so it reaches
every reader of it: the serial console, `/dev/kmsg`, logd's files on the data disk, and a host following the log.

## What is logged

| Event | Lines | Source |
| --- | --- | --- |
| Native program dies of a fault (no supervisor, or its supervisor ends it: the desktop's app supervisor for Quake and the other apps) | `crash: pid P NAME tid T: <fault> at pc X, address A; <outcome>`, then `crash:   registers ...` (every register), `crash:   frames:` (pc, link register and the frame-pointer chain), `crash:   code on its stack (N):` (stack words that point into its code: return addresses in code built without frame pointers), `crash:   code mapped:` (its executable mappings) | `kernel/src/crash.rs`, from each architecture's fatal fault path and `supervisor::forward`'s EXIT |
| Unix program ended by a signal that dumps core (SIGSEGV, SIGBUS, SIGILL, SIGFPE, SIGTRAP, SIGABRT, SIGSYS, SIGQUIT, ...) | `unixd: crash: pid P NAME tid T: SIGSEGV ended the program at pc X(+OFF), address A (cause C)`, registers, frames, code on its stack; each code address with its offset in the memory mapped there | `user/unixd/src/compat/linux/unix/crash.rs`, from `signals::user_return`. Before this, such a program ended in silence |
| Kernel panic | `panic on cpu N: ...` as before, then `panic stack: kernel text S-E, sp X, code on the stack (N): ...` (repeats collapsed as `xN`) | `crash::kernel_stack`, AArch64 and RISC-V |
| A CPU stops reaching safe points | `lockup: cpuN has had no safe point for M ms and took no interrupt in the K ms since one was sent`, `lockup: cpuN runs pid P NAME tid T ..., in system call S; last waited at FILE:LINE`, the thread's user pc and stack code, then a dump of every blocked thread (`threads: ...`, as `initctl threads` gives). After 30 s the same goes on the screen. When the CPU comes back: `lockup: cpuN reached a safe point again after M ms` | `kernel/src/watch.rs` |
| Once a minute while the machine runs | `vitals: up S s; free memory F MiB; kernel heap U/C MiB used/committed; N threads; cpus busy a% b% ...` | `watch::vitals` |

The existing lines stay as they were (`fault: NAME esr ...`, `service NAME: exited with CODE`, agxd's `agx execution:`
and windowd's `frame late`/`GPU stalled`, `sched: cpuN rescheduled ... after its timer`). The new reports come after
them.

### How a lockup is found

The kernel takes interrupts only at its safe points: returning to user mode, the end of an interrupt, a preemption
window, the idle loop. Each records a beat for its CPU. Once a second, from a timer interrupt, some CPU looks at the
others. One that is not halted and has had no beat for 2 s gets a reschedule interrupt; a CPU running a program takes
it at once. If it still has no beat 3 s later, it has interrupts off in the kernel: it is reported, once, with what
it runs, and the blocked threads are dumped. The lowest-numbered halted CPU wakes for the check: every second while
another CPU runs, and every 4 s while all are halted, since a CPU that wakes and then sticks wakes nobody (Linux's
soft-lockup timer wakes idle CPUs every 4 s too). The check reads counters and tries each lock once, so it never waits
on the CPU it reports.

Limits:

- It cannot say where a stuck CPU is, only what thread it runs and that thread's last system call and wait site.
  That would need an NMI (x86) or a FIQ (Apple) to the stuck CPU. On Apple the FIQ path is a qualified audio-cutoff
  path (`irq::urgent_fiq_context`) and is not touched.
- A freeze can leave enough running to keep the watchdog fed. On 2026-11-24 every log line on hallow stopped at the
  same record in both the host's copy and logd's, while the open session's watchdog kept hallow from resetting for over
  20 minutes (`results/crash-telemetry-20261124/hallow-freeze-1e7e0558/`).
- If every CPU stops at once with interrupts off, nobody checks. The hardware watchdog is then the only way out, and
  an installed hallow start doesn't arm it (`user/apple-watchdog`).
- A user-space deadlock (compositor and GPU service waiting on each other, say) is not a lockup: every CPU keeps
  reaching safe points. For that, `initctl threads` from an SSH shell dumps every blocked thread with its wait site and
  stack code. agxd logs a GPU job that passes its 5 s deadline, and windowd logs late frames.

## Where the log goes on hallow

- **On the data disk, across resets.** logd writes `/disk/log/kernel.log` for the current boot and keeps the three
  boots before it as `kernel.1.log` to `kernel.3.log`. It syncs at most once a second and depends on unixd, fsd and
  apple-ans running. After a freeze and a power cycle, read `/disk/log/kernel.1.log` first: it ends where the frozen
  boot stopped writing.
- **On the panel.** A panic, and a lockup lasting 30 s, take the screen back from the desktop. Photograph it.
- **On the host.** `cargo xtask run hallow` follows the log into `OUT/kmsg.log`; `aarch64/apple/kmsg-follow.py`
  does the same by hand. That runs only while the host follows.

## After a freeze

1. Note what the screen shows. A lockup report stays there.
2. Once hallow is back, copy `/disk/log/kernel.1.log` (or `kernel.2.log` if it has rebooted twice since).
3. Look at the last `vitals:` lines for a trend (free memory falling, heap growing, one CPU at 100%), then for
   `lockup:`, `crash:`, `panic`, `agx execution:`, `GPU stalled`, `frame late` and `service ... exited`.
4. Symbolize (below) with the ELFs of the build that ran.

If the log just stops with none of those, either every CPU stopped at once, or the storage path stopped before the
rest (logd needs unixd, fsd and apple-ans). A host following the log over the network can tell those two apart.

## Symbolizing

```sh
python3 tools/symbolize.py kernel.1.log \
    --kernel target/aarch64-unknown-none-softfloat/release/dross \
    --search target/aarch64-unknown-none/release --search desktop/target/aarch64-unknown-none/release \
    --program crash-probe=path/to/unstripped/crash-probe
```

Each code address in a `crash:`, `panic stack:`, `lockup:` or `threads:` line gets a function and source line from
the matching unstripped ELF. Images carry stripped copies, so use the build tree that produced the image (`target/`
is deleted after three idle days: symbolize soon, or keep the ELFs with the log in `results/`). Native programs and
static Unix programs run where they are linked. unixd's `(+OFF)` places an address in a library the dynamic linker
mapped. Needs LLVM's `llvm-symbolizer` and `llvm-nm` (Homebrew `llvm`, or `rustup component add llvm-tools`).

## Testing

`python3 aarch64/test-virtio.py crash-reports` (after `sh aarch64/build.sh virtio` and `python3 unix/build.py --arch
aarch64`) boots an AArch64 guest under HVF with `dross.lockup-test` (audit kernels only). It checks the native,
SIGSEGV and SIGABRT reports (one each), then one lockup report for the CPU the fixture stops for 8 s with interrupts
off, its recovery, no report for any other CPU, and vitals lines (every 5 s in that mode).
`python3 aarch64/run.py --overflow-test` shows the panic stack.
