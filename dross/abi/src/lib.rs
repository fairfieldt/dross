//! The system call interface of dross, shared by the kernel and the runtime.
//!
//! `syscall` with the number in `rax` and up to six arguments in `rdi, rsi, rdx, r10, r8, r9`. The kernel returns
//! a status in `rax` (0 or a negative `Error`) and a value in `rdx`. Kernel objects are named by handles: small
//! integers private to a process, each carrying rights. Handle 0 is never valid.
#![no_std]
pub mod personality;
pub mod storage_shutdown;
pub mod pm;
pub mod task;
pub mod telemetry;
pub mod io;
pub mod audio_cutoff;
pub mod sio_admac_deny;
pub mod sio_admac_guard;
pub mod pcie_cold_deny;
pub mod pcie_dependent;
pub mod pmic;
pub mod cpu_performance;
pub mod secure_firmware;
pub mod trace;

/// How much paged memory comes at a time (MEM_CREATE_PAGED), counted from its start.
pub const PAGER_CLUSTER: u64 = 1 << 20;
/// MEM_CREATE_PAGED's flag: a fault's request also names the page that faulted (`u64 id, u64 cluster, u64 offset`,
/// the page's offset from the memory's start), and the pager may answer with any whole pages of the cluster that
/// include it. Where the answer leaves the faulting page out, the fault asks again. Without it, a request is
/// `u64 id, u64 cluster` and the answer is the whole cluster.
pub const PAGED_PAGE_REQUESTS: u64 = 1;

pub mod adsp_playback;

pub mod sys {
    pub const SIO_ADMAC_GUARD:u64=123;
    /// Fixed typed initial-boot SIO SID2 deny transaction; see sio_admac_deny.
    pub const SIO_ADMAC_DENY:u64=118;
    /// Exact trusted all-stream PCIe deny-only factory; no Domain/MAP.
    pub const PCIE_COLD_DENY:u64=122;
    /// A function on the M2 PCIe Wi-Fi link that another process owns; see pcie_dependent.
    pub const PCIE_DEPENDENT:u64=159;
    /// Fixed typed AP88 cutoff/low-check operations; see audio_cutoff.
    pub const AUDIO_CUTOFF:u64=117;
    /// (PAS13 authority, immutable OEM ELF Memory READ, 0, 0, 0, 0).
    /// Fixed GPU ZAP authentication; no caller-selected physical address or SMC.
    pub const AUTHENTICATE_ZAP: u64 = 149;
    /// (mutable owned RAM Memory WRITE, offset, length, dma::sync operation, 0, 0).
    /// Synchronize cache-line-isolated DMA backing to/from the point of coherency.
    /// Does not allocate, expose physical addresses, or grant device access.
    pub const DMA_CACHE_SYNC: u64 = 148;
    /// Private Normal-NC RAM; requires a writable platform DMA domain. No physical address is returned.
    pub const DMA_MEMORY_NC_CREATE: u64 = 150;
    /// (exact PlatformPower authority WRITE, or a PowerLease handle WRITE,0,0,0,0,0) -> lease handle (TRANSFER).
    /// The caller holds the lease from then on; with a lease handle (a driver's handoff), only once its previous
    /// holder has released it or gone. Released when its last handle closes or its holder has no threads left; the
    /// grant then passes a UFS, touch, USB or Bluetooth lease on, never the modem's, ADSP's or GPU's. Votes stay
    /// until reset; no raw votes or physical addresses. In a probe image, ShouldWait while another guarded
    /// operation is in flight; normal images have no guard.
    pub const PLATFORM_POWER_ACQUIRE: u64 = 151;
    /// (opaque GPU PowerLease WRITE, ENSURE_GX_RETENTION=0, 0,0,0,0).
    /// Fixed retention-bit operation; no arbitrary clock register/power value.
    pub const GPU_GX_CONTROL:u64=152;
    // 153 and 154 were the kernel's own modem start and WLFW discovery (MSS_START, WLFW_DISCOVER): the modem service
    // boots the modem on its SecureFirmware session and the Wi-Fi service drives WLFW itself. Not reused.
    /// (exact AdspInventory resource READ,0,0,0,0,0) -> one readonly copied page.
    /// Fixed CMDDB/host0-2 SMEM headers only; no power, PAS or payload authority.
    pub const ADSP_INVENTORY: u64 = 124;
    // 125 was TOUCH_SESSION, the kernel's touchscreen session, removed: the driver is userland's qcom-touchd.
    // 126 and 127 were the kernel's RMTFS publisher and sealed NV backing (RMTFS_PUBLISHER_BIND,
    // RMTFS_BACKING_SEAL): the modem service serves the modem's files itself. Not reused.
    /// (exact AdspPrepare WRITE, actual profile6 PowerLease WRITE, immutable MDT READ,0,0,0).
    /// Fixed cold PAS1 InitImage+MemSetup -> opaque process/epoch-bound initialized session.
    /// No DSP LOAD/Auth/SMEM mapping, IRQ, raw SMC/address or timer operand.
    pub const ADSP_PREPARE:u64=128;
    /// (exact AdspStart WRITE, Initialized READ, fixed immutable LOAD bundle READ,0,0,0).
    /// Same original lifecycle; fixed PAS1 Auth/fresh host2 Ready -> opaque Running.
    /// No caller address, PAS selector, timing, IRQ or APR operands.
    pub const ADSP_START:u64=129;
    /// (AdspRunning READ,0,0,0,0,0) -> raw AVCS state. Once per Running: attach the
    /// LPASS GLINK edge, open apr_audio_svc and send one read-only GET_STATE.
    /// No packet, service, address or timing operand; any failure quarantines.
    pub const ADSP_CORE_STATE:u64=130;
    /// Retired (WLAN start-up in the kernel, with an image's network key): the Wi-Fi owner, user/qcom-wland, drives
    /// the copy engines itself. The number stays taken so an old program gets NotSupported, never another call.
    pub const WLAN_START_RETIRED:u64=131;
    // 132 to 135 were the kernel's modem serve loop and its QRTR ports (MODEM_SERVE, QRTR_OPEN, QRTR_SEND,
    // QRTR_RECV); the modem service serves the link in user space (`secure_firmware`, user/modemd). Not reused.
    /// (fixed MssStart authority WRITE, source Memory READ, length,0,0,0) -> Memory (READ|MAP|DUPLICATE|TRANSFER).
    /// Copy the first `length` bytes of ordinary RAM Memory into fresh frames
    /// charged to the caller and keep the copy only if its length and SHA-256 are
    /// a pinned modem firmware file (MBA, modem bundle or wlanmdsp of the OnePlus
    /// 6 or 6T, OxygenOS 11.1.2.2; `qcom_mss::seal::PINS`). The copy is hashed,
    /// not the source, so a writable alias of the source changes nothing; the
    /// result can never be written and is accepted where a boot module is
    /// (the modem service's start-up). Only the holder of the modem-start authority
    /// may seal; it may seal again.
    /// AccessDenied: not a pinned file. InvalidArgs: no pin has this length, or
    /// the source is not RAM.
    pub const MEM_SEAL_FIRMWARE: u64 = 136;
    /// (Bluetooth PowerLease WRITE,0,0,0,0,0) -> word. The OnePlus 6 Bluetooth
    /// UART, GENI serial engine 6 of QUP wrapper 0, under this process's held
    /// Bluetooth profile (phone/plans/bluetooth.md). Once per boot: a fixed
    /// read-only inventory of the engine, its clock and its pins, printed;
    /// then, for the measured hand-off only, GPIO45-48 to qup6 and the engine
    /// attached in polled FIFO mode. Word: bits 7:0 the clock path letter,
    /// bit 8 pins were not stock, bit 9 engine idle with UART firmware,
    /// bit 10 inventory passed, bit 11 attached. No register, divider, rate
    /// or pin operand.
    pub const UART_ATTACH: u64 = 137;
    /// (lease, state,0,0,0,0) -> divider. One fixed line state: 0 2400 baud
    /// and 1 115200 baud with CTS ignored and RTS held not-ready, 2 115200 and
    /// 3 3,200,000 baud with hardware flow control. The kernel sets the engine
    /// clock (7.3728 or 102.4 MHz) itself. Busy while a transmit is unfinished.
    pub const UART_LINE: u64 = 138;
    /// (lease, bytes, len, flush,0,0) -> word. With flush 1, first ends an
    /// unfinished transmit (cancel, else abort; Linux's write flush). When no
    /// transmit runs, queues up to one TX FIFO (128 bytes here) as one
    /// transmit; never waits for the line. Word: bits 31:0 bytes taken (0
    /// while a transmit runs, or for len 0), bit 32 transmitter idle, bit 33
    /// TX FIFO empty, bit 34 RX level, bit 35 CTS level (as the engine sees
    /// them), bits 39:36 the pad levels of the CTS, RTS, TX and RX pins.
    pub const UART_SEND: u64 = 139;
    /// (lease, out, len,0,0,0) -> count. Drains what the RX FIFO holds now, up
    /// to len (at most 256); 0 when nothing came. With len 0, the error
    /// counters instead: bits 15:0 overrun, 31:16 framing, 47:32 break, 55:48
    /// parity, 62:56 cancelled transmits (saturating), bit 63 port poisoned.
    pub const UART_RECV: u64 = 140;
    /// (exact Bluetooth UART resource WRITE, profile 8 lease WRITE, operation, 0, 0, 0) -> result.
    /// See `bt_uart` for the fixed maps and clock selectors.
    pub const BT_UART_CONTROL: u64 = 166;
    // 141-143 are held for the Wi-Fi path's own calls (scan, association).
    /// (AdspRunning READ,0,0,0,0,0) -> 0. Once per Running, after ADSP_CORE_STATE:
    /// one fixed 5 s, 1 kHz speaker test tone over the open APR channel
    /// (QUAT MI2S to the OnePlus 6's MAX98927 at -12 dBFS or the 6T's TFA9894
    /// at -18 dBFS in DSP bypass with boost off), then everything closed and the
    /// amplifier off. Needs this process's Apps/UFS DMA domain
    /// for the ADSP's SMMU bank. No sample, gain, route or timing operand.
    pub const ADSP_SPEAKER_TONE: u64 = 144;
    // 155 was ADSP_SPEAKER_PROBE, the unused TFA9894-only qualification syscall. Reserved.
    /// (process SIGNAL): the account the process is charged to, as a handle. A process started without one is charged
    /// to a child of its creator's, so the account's subtree is the process and everything it started in turn: a job.
    /// Refused (AccessDenied) unless that account is strictly below the caller's own. Account handles carry SIGNAL
    /// only from here.
    pub const PROCESS_ACCOUNT: u64 = 156;
    /// (account SIGNAL, exit code): ends every live process charged to the account or one below it; returns how many.
    /// Closes the account first: nothing new starts charged to it or below it. Refused (AccessDenied) unless the
    /// account is strictly below the caller's own. Counts processes not yet started too.
    pub const ACCOUNT_TERMINATE: u64 = 157;
    /// (account READ): how many processes, started or not, that haven't exited are charged to the account or one below it.
    pub const ACCOUNT_PROCESSES: u64 = 158;
    /// (system resource with READ, what): what 0 logs every thread not running, the system call it is in and where in
    /// the kernel it waits (a machine that stopped making progress; `initctl threads`; also on an NMI from outside);
    /// what 1 logs the memory census, each process's frames and the kernel's for it (`initctl memory`).
    pub const SYSTEM_THREADS: u64 = 160;
    /// (0,0,0,0,0,0) -> live | DSTS << 32. One step of a USB session, by the process holding the USB power lease, after a
    /// completed poll pass. The kernel reads the controller's DSTS itself and feeds the probe watchdog only if the core runs,
    /// the link is on and the host's start-of-frame number moves, within the session span the image's `/chosen`
    /// `dross,usb-session-ms` allowed (at most 10 min). ShouldWait while another guarded operation is in flight;
    /// NotSupported without a session, and in normal images, which have none. No operand: nothing a caller says can
    /// count as progress.
    pub const USB_SESSION_STEP: u64 = 147;
    // 145 and 146 (PMIC, PMIC_CONTROL) are retired.
    /// (QcomKeyWait resource WRITE, all other operands zero) -> 0.
    /// One bounded KeyWait watchdog step in the finite Qualcomm qualification image.
    pub const QCOM_KEY_WAIT: u64 = 167;
    /// (SecureFirmware resource or session, operation, a, b, c, d) -> value; operations in `secure_firmware`.
    /// A remote processor's TrustZone assignments, clocks and reset, for the service that boots and serves it.
    pub const SECURE_FIRMWARE: u64 = 162;
    /// (QcomIpc resource WRITE, operation, a, 0, 0, 0) -> value; operations in `secure_firmware::ipc`.
    /// The SoC-global parts of Qualcomm IPC: ring the shared doorbell, allocate an SMEM item under the hardware lock.
    pub const QCOM_IPC: u64 = 163;
    /// Fixed process-bound SDM845 muted playback FIFO and PCM aperture. See `adsp_playback`.
    pub const ADSP_PLAYBACK: u64 = 164;
    /// (exact DeviceTimestamp resource READ), other operands zero.
    /// Return the platform-selected device's physical-counter nanoseconds;
    /// grants no counter controls, arbitrary sysreg or physical-address query.
    pub const DEVICE_TIMESTAMP: u64 = 116;
    /// (exact DeviceMaintenance resource WRITE), other operands zero.
    /// Perform the platform's one fixed device translation invalidate sequence;
    /// grants neither address mapping nor arbitrary register/instruction access.
    pub const DEVICE_TRANSLATION_INVALIDATE: u64 = 115;
    /// Read up to MSG_BYTES bytes from a channel, preserving an unread message
    /// tail for every reader. Rejects messages carrying handles. A zero-length
    /// message returns zero; PeerClosed is reported only after queued data.
    pub const CHANNEL_READ_BYTES: u64 = 113;
    /// The caller's process ID; grants no handle authority.
    pub const PROCESS_SELF_ID: u64 = 114;
    /// Read bytes of an immutable target-native execution snapshot.
    pub const EXECUTION_READ: u64 = 105;
    /// Synchronize instruction caches for an executable user address range.
    pub const PROCESS_ICACHE: u64 = 106;
    /// Complete a full memory fence on every application CPU.
    pub const PROCESS_BARRIER: u64 = 107;
    /// (reply channel WRITE, caller address, &mut bytes, length): copy from the caller stopped behind a forwarded
    /// call's reply channel, without waking it. WrongType asks for the copy through the caller instead.
    pub const PERSONALITY_READ: u64 = 108;
    /// (reply channel WRITE, caller address, &bytes, length): as PERSONALITY_READ, to the caller.
    pub const PERSONALITY_WRITE: u64 = 109;
    /// (service READ, reply channel WRITE or 0, value, &mut bytes, max bytes | max handles << 32, &mut handles): finish
    /// a forwarded call with a value and close its channel, then take the next message; that accepts a forwarded call.
    /// Returns bytes | handles << 32 | personality::NEXT_FORWARDED. A message longer than max bytes (less than
    /// MSG_BYTES) stays queued: BufferTooSmall, with the call finished. One with more than max handles is dropped.
    pub const PERSONALITY_NEXT: u64 = 110;
    /// (System READ, after identity, &mut task::Snapshot): next live task identity, or 0.
    pub const TASK_NEXT: u64 = 101;
    pub const PROCESS_SUPERVISOR: u64 = 100;
    pub const CHARGE_RELEASE: u64 = 99;
    pub const SYSTEM_CPU_TIME: u64 = 98;
    pub const PROCESS_STOP_OTHERS: u64 = 95;
    pub const MEM_READ: u64 = 96;
    pub const MEM_WRITE: u64 = 97;
    /// (System WRITE, reason from `restart`): restarts the machine. A reason this machine can't give the firmware is
    /// refused (NotSupported) and nothing restarts.
    pub const SYSTEM_RESET: u64 = 94;
    pub const OBJECT_INFO: u64 = 77;
    pub const ACCOUNT_RESERVE: u64 = 78;
    pub const CHARGE_SPLIT: u64 = 79;
    pub const MEM_SLICE: u64 = 80;
    pub const MEM_COMPOSE: u64 = 81;
    pub const PROCESS_MAP_EXT: u64 = 82;
    pub const PROCESS_LOOKUP: u64 = 83;
    pub const PROCESS_READ: u64 = 84;
    pub const PROCESS_WRITE: u64 = 85;
    pub const PROCESS_HANDLE_INSERT: u64 = 86;
    pub const THREAD_INFO: u64 = 87;
    pub const PROCESS_PARK: u64 = 88;
    pub const PROCESS_WAKE: u64 = 89;
    /// Legacy log presentation. Same System READ authority and cursor as LOG_READ_RECORD.
    pub const LOG_READ: u64 = 90;
    /// (System READ, &mut cursor, output, capacity, 0, 0) -> bytes of a log_record::Record.
    /// Cursor 0 starts at the oldest retained record. Reuse only a returned cursor from this boot.
    /// ShouldWait means no record yet. OutOfRange means the buffer is too short. Both leave the cursor unchanged.
    pub const LOG_READ_RECORD: u64 = 165;
    /// (stage, id, arg, arg2): one record in the kernel's trace ring, stamped with the kernel's clock (trace.rs). Any
    /// process may mark; nothing is checked but that the call fits.
    pub const TRACE_MARK: u64 = 180;
    /// (System READ, &mut cursor, output, capacity): whole trace records from record number *cursor on (from the
    /// oldest kept, if that one is gone), as many as fit; *cursor moves past them. 0 bytes: nothing newer.
    pub const TRACE_READ: u64 = 181;
    /// (System telemetry READ, output, capacity): copy a bounded telemetry snapshot and return its byte length.
    pub const SYSTEM_TELEMETRY: u64 = 182;
    pub const SYSTEM_INFO: u64 = 91;
    /// (thread, selector, value): 0 TLS, 1 clear-tid, 3 set CPU mask (WRITE), 4 get CPU mask (READ).
    /// A mask is intersected with online CPUs and must remain nonempty. Changes migrate a running thread at its next scheduling boundary.
    pub const THREAD_SETTINGS: u64 = 92;
    /// (system WRITE, launch channel, optional admin channel). Admin receives
    /// the remaining legacy control adapters without a machine proof. Zero
    /// selects the old single endpoint and System-proof wire format.
    pub const PERSONALITY_REGISTER: u64 = 93;

    /// (source process READ|WRITE|MAP, destination WRITE|MAP, mode 0 private/1 shared): clone mappings.
    pub const PROCESS_COPY_SPACE: u64 = 74;
    /// (process EXECUTE|WRITE, execution snapshot EXECUTE, &task::Context, &StartupActions or 0): start with saved FPU state and CPU affinity.
    pub const PROCESS_START_SNAPSHOT: u64 = 75;
    /// (thread SIGNAL): request its supervisor's generic user-return upcall.
    pub const THREAD_INTERRUPT: u64 = 76;
    /// (process SIGNAL, exit code): terminate an owned process.
    pub const PROCESS_TERMINATE: u64 = 68;
    /// (process READ, &mut task::Info): stable identity and execution/memory counters.
    pub const PROCESS_INFO: u64 = 69;
    /// Current native thread identity, for runtimes managing their own call contexts.
    pub const THREAD_SELF: u64 = 70;
    /// (process MAP|WRITE, operation, address, length, flags): address-space controls.
    pub const PROCESS_VM: u64 = 71;
    /// (process EXECUTE|WRITE, &task::Context, cpu or MAX, &StartupActions or 0): start with explicit user registers.
    pub const PROCESS_START_CONTEXT: u64 = 72;
    /// (thread SIGNAL): terminate a controlled thread.
    pub const THREAD_TERMINATE: u64 = 73;
    /// (account WRITE or 0, personality channel RW or 0, name, length, bootstrap moved or 0): empty process.
    pub const PROCESS_CREATE: u64 = 65;
    /// (process MAP|WRITE, memory MAP, &task::Map): map memory into a controlled address space.
    pub const PROCESS_MAP: u64 = 66;
    /// (process EXECUTE|WRITE, entry, stack, TLS, cpu or MAX, &StartupActions or 0): start a thread, return its status capability.
    pub const PROCESS_START: u64 = 67;
    /// (endpoint READ|WRITE|TRANSFER, &LinuxSpawnArgs, account WRITE|TRANSFER or 0): served launch.
    /// The image must allow READ|MAP|TRANSFER; returned process rights are those granted by the server.
    pub const SPAWN_LINUX_SERVED: u64 = 64;
    /// (text, length up to 4096, flags): one line of the kernel log, as "process name: text", with control
    /// characters but tab written as \xNN. With `log::STREAM`, the text is part of a byte stream instead (a
    /// program's stderr): it is kept until a newline makes a line of it, or 4096 bytes, or 100 ms, or the process
    /// ends. Lines reach the console shortly after; with `log::WAIT`, the caller's unfinished stream line is logged
    /// as it stands and the call returns once the lines logged so far, by anyone, are on the console (up to 1 s).
    /// WAIT with no text only waits. Past 256 KiB at once or 64 KiB a second from one process, lines are dropped.
    pub const LOG: u64 = 0;
    pub const PROCESS_EXIT: u64 = 1;
    pub const THREAD_EXIT: u64 = 2;
    pub const THREAD_CREATE: u64 = 3;
    pub const YIELD: u64 = 4;
    pub const CLOCK: u64 = 5;
    pub const HANDLE_CLOSE: u64 = 6;
    pub const HANDLE_DUP: u64 = 7;
    pub const MEM_CREATE: u64 = 8;
    pub const MEM_PHYSICAL: u64 = 9;
    pub const VM_MAP: u64 = 10;
    pub const VM_UNMAP: u64 = 11;
    pub const SPAWN: u64 = 12;
    pub const CHANNEL_CREATE: u64 = 13;
    pub const CHANNEL_WRITE: u64 = 14;
    pub const CHANNEL_READ: u64 = 15;
    pub const CHANNEL_BIND: u64 = 16;
    pub const NOTIFY_CREATE: u64 = 17;
    pub const NOTIFY_SIGNAL: u64 = 18;
    pub const NOTIFY_WAIT: u64 = 19;
    pub const RESOURCE_SUB: u64 = 20;
    pub const IOPORT_ENABLE: u64 = 21;
    pub const IRQ_MSI: u64 = 22;
    /// (IOMMU resource): create an unattached PCI domain. (SoC DMA resource, group): create and attach that stream group.
    pub const DMA_DOMAIN_CREATE: u64 = 23;
    pub const DMA_ATTACH: u64 = 24;
    pub const DMA_MAP: u64 = 25;
    pub const DMA_UNMAP: u64 = 26;
    pub const CPU_COUNT: u64 = 27;
    /// (cpu_features architecture,0,0,0,0,0): instruction features common to all
    /// admitted CPUs. Does not grant device access or expose physical IDs.
    pub const CPU_FEATURES: u64 = 169;
    /// (0 or the cpu-performance resource, operation, a, b, c, 0): the CPU's performance window, and what it runs at
    /// now. Operations in `cpu_performance`.
    pub const CPU_PERFORMANCE: u64 = 170;
    /// All the RAM there is, in bytes.
    pub const MEMORY_TOTAL: u64 = 111;
    pub const MEM_SIZE: u64 = 28;
    pub const PROCESS_WAIT: u64 = 29;
    /// (system resource, code, prepare): ends a QEMU run (0: success); halts on hardware for now. The Unix server's disks
    /// finish first. With prepare 1 the disks finish and the call returns, before a platform service powers off.
    pub const SYSTEM_EXIT: u64 = 30;
    /// (image, argv, argv_len, envp, envp_len, bootstrap): starts a static Linux executable (argv and envp are
    /// NUL-separated strings); `bootstrap` (moved, 0 for none) becomes its native handle 1.
    pub const SPAWN_LINUX: u64 = 31;
    /// (handle) from a Linux process: an fd for the object. A notification's polls readable while bits are pending;
    /// a memory object's can be mapped with `mmap` (a BAR handed to a client, for example).
    /// With the Unix feature, a read/write channel becomes a duplex byte-stream fd.
    /// (operation, handle, 0, 0, 0, 0): borrow a Memory, Notification or
    /// Channel to the calling process's enrolled supervisor, with held rights.
    pub const SUPERVISOR_BORROW: u64 = 168;
    pub const HANDLE_FD: u64 = 32;
    /// Opt-in Unix IP service registration: (system resource, channel). Supervisor only.
    pub const UNIX_NET_REGISTER: u64 = 33;
    /// (buffer, length): cryptographically secure bytes, or ShouldWait before seeding.
    pub const RANDOM: u64 = 34;
    /// (system resource, channel, path, path length): a read-only filesystem the program at the channel's other
    /// end serves appears at the path for Linux programs (`unix` kernels; kernel/src/linux/unix/mount.rs).
    pub const UNIX_MOUNT: u64 = 35;
    /// (address, where to write two u64s): a handle to the mapped memory from the page holding the address to the
    /// mapping's end, with the access the mapping has (write only if it is writable) and `TRANSFER`/`DUPLICATE`
    /// only if the handle it was mapped with had them; written: the address's offset in it and how many bytes of
    /// the mapping follow the address (for DMA to memory a program mapped by address, such as a memfd).
    pub const VM_MEMORY: u64 = 36;
    /// (system resource, byte limit): new child of the caller's default budget; no RAM is reserved.
    pub const ACCOUNT_CREATE: u64 = 37;
    /// (account, output): writes charged bytes, peak charged bytes, byte limit (three u64s).
    /// Account 0 means the caller's default backing account.
    pub const ACCOUNT_INFO: u64 = 38;
    /// (account, size, flags): MEM_CREATE funded by an explicitly supplied account.
    pub const MEM_CREATE_IN: u64 = 39;
    pub const EVENT_QUEUE_CREATE: u64 = 40;
    pub const OBJECT_SUBSCRIBE: u64 = 41;
    pub const SUBSCRIPTION_REARM: u64 = 42;
    pub const SUBSCRIPTION_CANCEL: u64 = 43;
    pub const EVENT_QUEUE_WAIT: u64 = 44;
    pub const TIMER_CREATE: u64 = 45;
    pub const TIMER_ARM: u64 = 46;
    pub const TIMER_CANCEL: u64 = 47;
    pub const THREAD_START: u64 = 48;
    pub const THREAD_WAIT: u64 = 49;
    pub const ACCOUNT_CHILD: u64 = 50;
    pub const SPAWN_LINUX_IN: u64 = 51;
    /// (system resource): trace unreachable native channel queues; returns packets reclaimed.
    pub const CHANNEL_COLLECT: u64 = 52;
    /// (system resource with READ, output): five u64 memory counters; API.md.
    pub const SYSTEM_MEMORY_INFO: u64 = 53;
    /// (system resource, path, path length): a handle to the memory of the file at the path in the Unix tree, as a
    /// Linux program sees it, so that init can start a program from a root on disk (`unix` kernels).
    pub const UNIX_IMAGE: u64 = 54;
    /// (size, channel, id, flags): memory with no frames yet. A fault on it writes `u64 id, u64 cluster` to the
    /// channel (and the page's offset with PAGED_PAGE_REQUESTS), for the holder of the other end to answer with
    /// MEM_SUPPLY, and waits (`unix` kernels).
    pub const MEM_CREATE_PAGED: u64 = 55;
    /// (memory, offset, source, length): gives paged memory those pages, whole clusters (or, for memory made with
    /// PAGED_PAGE_REQUESTS, whole pages within one cluster), waking whoever waits. Pages it
    /// already has keep their contents. With no source: that cluster can't be had, and those waiting fail.
    pub const MEM_SUPPLY: u64 = 56;
    /// (address of an aligned u32, expected value, deadline): sleeps while the word holds the value, until
    /// `UNPARK` or the deadline. ShouldWait if it doesn't hold the value. A wake may have no matching change.
    pub const PARK: u64 = 57;
    /// (address, count): wakes up to `count` threads parked on the word, oldest first; returns how many.
    pub const UNPARK: u64 = 58;
    /// Private system PM boundary: (system WRITE, &pm::Request, 64). See pm.
    pub const SYSTEM_SUSPEND: u64 = 59;
    // 60 was SYSTEM_FRAMEBUFFER_IO, removed.
    /// (queue, &[subscription], count, &mut [Event], capacity, deadline): arms each subscription again, then takes every
    /// event waiting, up to capacity and `EVENT_BATCH_LIMIT`; the count of them, or TimedOut. One that can't be armed again
    /// is reported as an event with `event::CANCELLED`, so the count may not exceed the capacity.
    pub const EVENT_WAIT: u64 = 61;
    /// (queue, key, value): an event from this program, as (subscription 0, key, value). It takes a registration's place
    /// until it is taken; NoResources if there is none free.
    pub const EVENT_POST: u64 = 62;
    /// (channel, mask, bits): sets `event::USER` bits on the other end, where it can see them with no message.
    /// A service publishes its state this way; PeerClosed if there's no one there.
    pub const CHANNEL_SIGNAL_PEER: u64 = 63;
    /// (channel): how many messages the other end has read, ever, in the high 32 bits, wrapping, and how many of
    /// this end's wait for it, in the low 32. A writer can then hold back what would only go stale in the queue.
    pub const CHANNEL_PROGRESS: u64 = 112;
    /// (operation, address, length, flags): current-address-space VM controls.
    /// RESERVE creates sparse private anonymous VA without replacement; DECOMMIT
    /// accepts only ranges derived from these reservations. SYNC_ICACHE validates
    /// current executable bytes; SYNC_EXECUTION waits for the bounded CPU barrier.
    /// No process authority is returned.
    pub const VM_CONTROL: u64 = 119;
    /// (&mut [low, high]): exact current native main/THREAD_START stack bounds, high exclusive.
    /// Caller-supplied stacks without registered bounds return NotSupported.
    pub const THREAD_STACK_BOUNDS: u64 = 120;
    /// (&task::NativeSpawn,80): native ELF launch with supervisor (if any) installed before its first thread runs
    /// and the shared toolkit (if any) mapped. Bootstrap moves only on success; image/account/endpoint/toolkit are
    /// borrowed.
    pub const SPAWN_NATIVE_SUPERVISED: u64 = 121;
    /// (&task::NativeSpawn,80): the same native ELF launch, where the supervisor may be none (zero: unsupervised, as
    /// SPAWN); the launch that lends a program the shared toolkit it needs (NativeSpawn::toolkit).
    pub const SPAWN_NATIVE: u64 = 171;
    /// (IRQ resource, source, notification, bits, CPU): bind a platform wired interrupt.
    /// Controllers without per-CPU routing accept CPU 0 for the controller's default routing.
    pub const IRQ_BIND: u64 = 102;
    /// (interrupt with WRITE): re-enable a masked wired interrupt after servicing it.
    pub const IRQ_ACK: u64 = 103;
    /// Trusted coherent DMA allocation/custody, distinct from an isolated IOMMU domain.
    /// (resource WRITE, op, size or memory, &u64 physical for allocation).
    pub const DMA_BUFFER: u64 = 104;

}

/// Set in the syscall-number register for a native dross call from a Linux process (whose plain numbers are Linux's).
pub const NATIVE: u64 = 0x4000_0000;

/// Instruction sets whose optional user instructions the kernel can report.
pub mod cpu_features {
    pub const AARCH64: u64 = 1;
    pub mod aarch64 {
        pub const NEON: u64 = 1 << 0;
        pub const LSE: u64 = 1 << 1;
        pub const RDM: u64 = 1 << 2;
    }
}

/// SDM845 Bluetooth's fixed SE6 operations. The maps return addresses in the caller only.
pub mod bt_uart {
    pub const BEGIN: u64 = 0;
    pub const MAP_ENGINE: u64 = 1;
    pub const MAP_PINS: u64 = 2;
    pub const MAP_WRAPPER: u64 = 3;
    pub const CLOCK_INIT: u64 = 4;
    pub const CLOCK_RUN: u64 = 5;
    pub const QUIESCED: u64 = 6;
    pub const IRQ: u32 = 607 + 32;
    pub const ENGINE_BYTES: u64 = 4096;
    pub const PINS_BYTES: u64 = 4 * 4096;
    pub const WRAPPER_BYTES: u64 = 4096;
}

/// Negative status codes.
#[repr(i64)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    BadSyscall = -1,
    BadHandle = -2,
    WrongType = -3,
    AccessDenied = -4,
    InvalidArgs = -5,
    NoMemory = -6,
    OutOfRange = -7,
    ShouldWait = -8,
    TimedOut = -9,
    PeerClosed = -10,
    BufferTooSmall = -11,
    Busy = -12,
    BadElf = -13,
    NotFound = -14,
    NoResources = -15,
    /// This machine has no hardware for the call: port I/O off x86, wired interrupts or physical DMA buffers on
    /// x86. Every call exists on every architecture; this is how one says it can't be done here.
    NotSupported = -16,
    Io = -17,
}

impl Error {
    pub fn from_status(s: i64) -> Option<Error> {
        use Error::*;
        Some(match s {
            -1 => BadSyscall,
            -2 => BadHandle,
            -3 => WrongType,
            -4 => AccessDenied,
            -5 => InvalidArgs,
            -6 => NoMemory,
            -7 => OutOfRange,
            -8 => ShouldWait,
            -9 => TimedOut,
            -10 => PeerClosed,
            -11 => BufferTooSmall,
            -12 => Busy,
            -13 => BadElf,
            -14 => NotFound,
            -15 => NoResources,
            -16 => NotSupported,
            -17 => Io,
            _ => return None,
        })
    }
}

/// `SYSTEM_RESET` reasons: what the firmware does after the restart.
pub mod restart {
    /// Boot as usual.
    pub const NORMAL: u64 = 0;
    /// Stop in the bootloader (on a phone, its fastboot screen), as Linux's `reboot bootloader`.
    pub const BOOTLOADER: u64 = 1;
}

pub mod log_record;

/// `LOG` flags.
pub mod log {
    /// The text continues a stream; lines end at newlines.
    pub const STREAM: u64 = 1 << 0;
    /// LOG returns once the caller's unfinished stream line and the lines logged so far are on the console.
    pub const WAIT: u64 = 1 << 1;
}

/// Rights a handle carries. `HANDLE_DUP` can only remove rights.
pub mod rights {
    pub const READ: u32 = 1 << 0;
    pub const WRITE: u32 = 1 << 1;
    pub const EXECUTE: u32 = 1 << 2;
    pub const MAP: u32 = 1 << 3;
    /// May be sent over a channel.
    pub const TRANSFER: u32 = 1 << 4;
    pub const DUPLICATE: u32 = 1 << 5;
    pub const SIGNAL: u32 = 1 << 6;
    pub const WAIT: u32 = 1 << 7;
    pub const ALL: u32 = 0xff;
}

/// `VM_MAP` and `MEM_CREATE` flags.
pub mod vm {
    /// Keep this backing shared when a supervisor clones address spaces.
    pub const INHERIT_SHARED: u64 = 1 << 16;
    pub const READ: u64 = 1 << 0;
    pub const WRITE: u64 = 1 << 1;
    pub const EXECUTE: u64 = 1 << 2;
    /// `MEM_CREATE`: physically contiguous.
    pub const CONTIGUOUS: u64 = 1 << 8;
    /// Range-owned resident anonymous backing, permitting partial-unmap reclamation.
    pub const PAGED: u64 = 1 << 10;
    /// `MEM_CREATE`: below 4 GiB.
    pub const BELOW_4G: u64 = 1 << 9;
}

/// Where user space ends (exclusive).
pub const USER_TOP: u64 = layout::USER_TOP;
pub mod layout;

/// Channel limits.
pub const MSG_BYTES: usize = 64 * 1024;
pub const MSG_HANDLES: usize = 64;
pub const CHANNEL_DEPTH: usize = 256;

/// The deadline meaning "forever" for waits.
pub const FOREVER: u64 = u64::MAX;

/// `DMA_MAP` flags.
pub mod irq {
    /// `IRQ_MSI`'s last argument: `REQUESTER | bdf` names the PCI function that will send the MSI (needed when
    /// the IOMMU remaps interrupts; then the returned data only works from that function). 0: none.
    pub const REQUESTER: u64 = 1 << 16;
    /// `IRQ_BIND`'s last argument on x86 (a GSI through the I/O APIC): `GIVEN` says the two bits below are how the
    /// line signals (its `_CRS`); without it the kernel uses the firmware's (MADT overrides, ISA, the SCI, PCI).
    pub const GIVEN: u64 = 1;
    pub const LEVEL: u64 = 2;
    pub const ACTIVE_LOW: u64 = 4;
}

pub mod dma {
    /// Device-side instruction/privilege attributes. Accepted only by the
    /// scoped Adreno GPU domain; CPU mappings of this memory remain NX.
    pub const EXECUTE: u64 = 1 << 2;
    pub const PRIVILEGED: u64 = 1 << 3;
    pub mod sync {
        /// Both range ends must have this alignment. Drivers must keep CPU and
        /// device ownership of different structures in separate aligned spans.
        pub const ALIGN: u64 = 128;
        pub const CLEAN: u64 = 1;
        pub const INVALIDATE: u64 = 2;
        pub const CLEAN_INVALIDATE: u64 = 3;
    }
    pub const READ: u64 = 1 << 0;
    pub const WRITE: u64 = 1 << 1;
    /// Device addresses no domain maps on x86: a device write here is an
    /// interrupt message, not memory access. `DMA_MAP` refuses any overlap.
    pub const MSI_WINDOW: core::ops::Range<u64> = 0xfee0_0000..0xfef0_0000;
    /// AMD-Vi also reserves the HyperTransport range (interrupts, system management, I/O space).
    pub const HYPERTRANSPORT: core::ops::Range<u64> = 0xfd_0000_0000..0x100_0000_0000;
    pub mod physical {
        pub const ALLOCATE: u64 = 0;
        /// Caller guarantees the controller can no longer access this backing.
        pub const RECLAIM: u64 = 1;
        pub const MAX_ALLOCATION: u64 = 16 << 20;
    }
    /// Private allocation custody for an explicitly trusted coherent DMA owner.
    /// A scope is not hardware address isolation: the owner must enforce UAT/client mappings.
    /// No arbitrary Memory-to-physical query or RAM mapping authority is provided.
    pub mod private {
        /// Whole, private, zeroed 16 KiB granules; returns a Memory and its u64 physical base.
        pub const ALLOCATE_16K: u64 = 2;
        /// The trusted caller proves hardware can no longer reach this allocation.
        pub const RECLAIM: u64 = 1;
        /// The trusted supervisor has stopped allocations and proved reset/quiescence
        /// for the entire scope. Returns bytes unpinned, not bytes physically freed.
        pub const RECLAIM_DOMAIN: u64 = 3;
        /// Pin an existing RAM Memory handle the owner was given, whose every
        /// 16 KiB granule is aligned and physically contiguous, and copy out one
        /// u64 physical address per granule. RECLAIM ends the pin. The bytes stay
        /// charged to their creator and do not count against the private budget.
        pub const IMPORT: u64 = 4;
        /// Largest imported Memory.
        pub const MAX_IMPORT: u64 = 64 << 20;
        pub const GRANULE: u64 = 16 << 10;
        pub const MAX_ALLOCATION: u64 = 16 << 20;
        /// Conservative default total across private custody scopes, independent
        /// of the legacy DMA pool. A validated platform/device scope may have a
        /// larger fixed backing budget.
        pub const MAX_PINNED: u64 = 64 << 20;
    }
}

/// Events one `EVENT_WAIT` takes and registrations it arms.
pub const EVENT_BATCH_LIMIT: usize = 64;
/// Registrations per queue, charged to whoever creates it. A service has one for each of its clients.
pub const EVENT_QUEUE_LIMIT: usize = 4096;
/// Bounded active observers per object, and registrations per source handle.
pub const EVENT_LIMIT: usize = 256;
pub mod event {
    pub const READABLE: u64 = 1 << 0;
    pub const WRITABLE: u64 = 1 << 1;
    pub const PEER_CLOSED: u64 = 1 << 2;
    pub const PENDING: u64 = 1 << 3;
    pub const EXITED: u64 = 1 << 4;
    pub const EXPIRED: u64 = 1 << 5;
    /// Bits the other end of a channel sets with `CHANNEL_SIGNAL_PEER`. Their meaning is the protocol's.
    pub const USER: u64 = 0xff << 8;
    /// `EVENT_WAIT` couldn't arm this subscription again: its handle has closed.
    pub const CANCELLED: u64 = 1 << 62;
    /// What a network service publishes about a socket, in `USER`.
    pub const SOCKET_READABLE: u64 = 1 << 8;
    pub const SOCKET_WRITABLE: u64 = 1 << 9;
    pub const SOCKET_ERROR: u64 = 1 << 10;
    pub const SOCKET_HANGUP: u64 = 1 << 11;
    #[repr(C)]
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub struct Event {
        pub subscription: u64,
        pub key: u64,
        pub observed: u64,
    }
}

/// Timer objects reserved on each CPU. Expiry is processed in bounded interrupt batches.
pub const TIMER_LIMIT: usize = 256;

/// SPAWN_LINUX_IN(account, &args): selected default/shared funding for a Linux image.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct LinuxSpawnArgs {
    pub image: u64,
    pub argv: u64,
    pub argv_bytes: u64,
    pub envp: u64,
    pub envp_bytes: u64,
    pub bootstrap: u64,
}
