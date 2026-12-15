//! init: the first process. It holds the root resources and starts everything else with only what each needs.
#![no_std]
#![no_main]

extern crate alloc;
mod control;
mod files;
mod graphics;
mod vfct;
mod platform;
mod service;
mod shipped_elf;
mod storage;
mod terminal;
mod terminal_retained;
mod terminal_observed;
mod routing;
mod unix_power;

use dross_abi::rights;
use dross_rt::bootstrap::{self, Bootstrap, Builder};
use dross_rt::{println, sys, unix_admin, Handle};

// The deepest any of its stacks went on the VAIO was 3.0 KiB (the memory census, 2026-12-12): its main thread
// 64 KiB on 32-bit, where the 1 MiB every process had adds up (dross_rt::main!).
dross_rt::main!(main, stack = 64 << 10);
// Private controls are held by init, never delegated to applications.
static UNIX_ADMIN: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
pub(crate) fn unix_admin_endpoint() -> Option<Handle> {
    let handle = UNIX_ADMIN.load(core::sync::atomic::Ordering::Acquire);
    (handle != 0).then_some(Handle(handle))
}
static NATIVE_GRAPHICS: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
/// The image's shared toolkit (module oscar-toolkit, desktop/tools/toolkit.py), lent to each native program init starts:
/// one linked against it needs it, any other ignores it. 0 where the image has none.
static TOOLKIT: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);

/// Starts a native program, lending it the image's shared toolkit where there is one.
pub(crate) fn spawn_native(image: Handle, name: &str, boot: Handle, cpu: u64) -> sys::Result<Handle> {
    match TOOLKIT.load(core::sync::atomic::Ordering::Relaxed) {
        0 => sys::spawn(image, name, Some(boot), cpu),
        toolkit => sys::spawn_with_toolkit(image, name, Some(boot), cpu, None, Some(Handle(toolkit))),
    }
}
/// init's end of each broker's `events` channel: refused provider registrations arrive here.
static BROKER_EVENTS: dross_rt::Lock<alloc::vec::Vec<Handle>> = dross_rt::Lock::new(alloc::vec::Vec::new());

/// Reports every provider registration a broker refused since the last call; false if there was one. A refusal
/// leaves that service's clients Unavailable, which surfaces only as a later timeout, so it fails the boot here.
fn broker_registrations_ok() -> bool {
    use dross_rt::protocol::directory::REFUSED_PROVIDER;
    let mut ok = true;
    BROKER_EVENTS.with(|events| for &events in events.iter() {
        let mut buf = [0u8; 256];
        while let Ok((n, _)) = sys::channel_read(events, &mut buf, &mut [], 0) {
            let text = core::str::from_utf8(&buf[..n]).unwrap_or("?");
            let (name, reason) = text.strip_prefix(REFUSED_PROVIDER).and_then(|t| t.split_once(' ')).unwrap_or((text, ""));
            println!("boot failure: the service broker refused provider {name}: {reason}");
            ok = false;
        }
    });
    ok
}
static GRAPHICS: dross_rt::Lock<alloc::vec::Vec<(&'static str, Handle, Handle)>> = dross_rt::Lock::new(alloc::vec::Vec::new());
/// The restart reason (`dross_abi::restart`) for the run's end: a program `wait` heard from answered `bootloader`
/// (dwc3d, when the host on the console asked for the phone's fastboot screen).
static RESTART_REASON: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(dross_rt::abi::restart::NORMAL);
/// `reboot CHANNEL` / `poweroff CHANNEL`: init's end of powerd's `system` route, used once the disks finish.
static PLATFORM_POWER: dross_rt::Lock<Option<(powerd::system::Action, Handle)>> = dross_rt::Lock::new(None);
/// `poweroff` with no powerd channel: the kernel powers the machine off at the end (ACPI S5 on a PC).
static KERNEL_POWER_OFF: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
static EXPECT_UNIX: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
static MISSING_MOUNT: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
enum DiskFinish {
    Idle,
    Running,
    Incomplete,
    Complete,
}
static DISK_FINISH: core::sync::atomic::AtomicU8 = core::sync::atomic::AtomicU8::new(DiskFinish::Idle as u8);
/// Before a platform reset, the graphics drain runs once: its result, once known (0 none yet, 1 drained, 2 not).
static PLATFORM_DRAIN: core::sync::atomic::AtomicU8 = core::sync::atomic::AtomicU8::new(0);


/// Keep one entry per launch line so its index still matches the execution pass.
fn config_pci_clients(
    mut platform: Builder,
    lines: &[&alloc::vec::Vec<&str>],
    ends: &mut alloc::vec::Vec<Option<Handle>>,
) -> Builder {
    let mut firmware = false;
    for (index, line) in lines.iter().enumerate() {
        if line.contains(&"%pci=none") {
            ends.push(None);
        } else {
            let (client, driver) = sys::channel_create().expect("PCI client channel");
            platform = platform.handle(&alloc::format!("client/conf{index}"), client);
            // `%pci=firmware`: the ACPI service, whose AML reaches every function's configuration through pcid
            // (dross_rt::pci::op::FIRMWARE_CONFIG_READ). One line at most.
            if line.contains(&"%pci=firmware") {
                if core::mem::replace(&mut firmware, true) {
                    println!("init.conf: a second %pci=firmware line ({}) gets an ordinary PCI connection", line.get(1).unwrap_or(&"?"));
                } else {
                    platform = platform.value("firmware-client", &alloc::format!("conf{index}"));
                }
            }
            ends.push(Some(driver));
        }
    }
    platform
}

const PRE_PCI_EVIDENCE_MESSAGE: &[u8] = b"transmeta-romctl-evidence-v2";
const PRE_PCI_EVIDENCE_HEADER_BYTES: usize = 32;

/// A failed rollback guard must not let any other process claim PCI or touch
/// storage. On a trial the already-armed hardware watchdog ends this hold; on
/// any other start it preserves the exact failed state for manual recovery.
fn hold_pre_pci(reason: &str) -> ! {
    println!("pre-pci-check: {reason}; PCI and storage remain stopped");
    let notification = sys::notify_create().expect("pre-PCI retained state");
    loop {
        let _ = sys::notify_wait(notification, dross_rt::FOREVER);
    }
}

fn pre_pci_word(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?))
}

fn report_has_line(report: &str, line: &str) -> bool {
    report.lines().any(|found| found == line)
}

/// Validate the rollback program's immutable evidence before ordinary boot is
/// allowed to proceed. The post-storage saver repeats structural validation
/// and durable readback before boot-update can confirm a trial.
fn pre_pci_evidence_exact(bytes: &[u8]) -> bool {
    let logical = pre_pci_word(bytes, 20).unwrap_or(0) as usize;
    let report_bytes = pre_pci_word(bytes, 12).unwrap_or(0) as usize;
    let structurally_exact = bytes.get(..4) == Some(&b"RME1"[..])
        && pre_pci_word(bytes, 4) == Some(2)
        && pre_pci_word(bytes, 8) == Some(9) // rollback-guard
        && pre_pci_word(bytes, 16) == Some(0) // no flash captures in this handoff
        && logical == PRE_PCI_EVIDENCE_HEADER_BYTES.checked_add(report_bytes).unwrap_or(0)
        && logical <= bytes.len()
        && bytes
            .get(24..PRE_PCI_EVIDENCE_HEADER_BYTES)
            .is_some_and(|reserved| reserved.iter().all(|byte| *byte == 0));
    structurally_exact
        && core::str::from_utf8(&bytes[PRE_PCI_EVIDENCE_HEADER_BYTES..logical]).is_ok_and(|report| {
            report_has_line(report, "operation=rollback-guard")
                && report_has_line(report, "running_cms_banner_exact=1")
                && report_has_line(report, "rollback_protected_ranges_exact=1")
                && report_has_line(report, "rollback_recovery_exact=1")
                && report_has_line(report, "candidate_hash_exact=1")
                && report_has_line(report, "final_safe=1")
                && report_has_line(report, "confirmed=1")
                && (report_has_line(report, "rollback_action=none-stock")
                    || report_has_line(report, "rollback_action=stock-restored"))
        })
}

fn validate_pre_pci_evidence(memory: Handle) -> bool {
    let Ok(size) = sys::mem_size(memory) else {
        return false;
    };
    if !(PRE_PCI_EVIDENCE_HEADER_BYTES as u64..=(4 << 20)).contains(&size) {
        return false;
    }
    let Ok(mapped) = sys::vm_map(memory, 0, size, 0, dross_abi::vm::READ) else {
        return false;
    };
    // SAFETY: `mapped` is a read-only mapping of the size returned by the
    // kernel and remains live through every access below.
    let bytes = unsafe { core::slice::from_raw_parts(mapped as *const u8, size as usize) };
    let logical = pre_pci_word(bytes, 20).unwrap_or(0) as u64;
    let exact = logical
        .checked_next_multiple_of(4096)
        .is_some_and(|allocation| allocation == size)
        && pre_pci_evidence_exact(bytes);
    let _ = sys::vm_unmap(mapped, size);
    exact
}

/// `pre-pci-check transmeta-romctl CHANNEL %operation=rollback-guard` is the
/// one intentionally narrow early-boot authority. It runs before unixd,
/// brokers and pcid, with only CF8/CFC, the 512 KiB ROM window and a private
/// evidence channel. Exit 0 without exact evidence is still a refusal.
fn run_pre_pci_check<'a>(
    b: &Bootstrap,
    all: &'a [alloc::vec::Vec<&'a str>],
) -> Option<(&'a str, Handle)> {
    let configured: alloc::vec::Vec<_> = all
        .iter()
        .filter(|words| words.first() == Some(&"pre-pci-check"))
        .collect();
    if configured.is_empty() {
        return None;
    }
    if configured.len() != 1 {
        hold_pre_pci("more than one early guard was configured");
    }
    let words = configured[0];
    let [_, "transmeta-romctl", evidence_name, "%operation=rollback-guard"] = words.as_slice()
    else {
        hold_pre_pci("the early guard line is not the fixed rollback contract");
    };
    if evidence_name.is_empty()
        || all.iter().any(|line| {
            line.first() == Some(&"channel") && line.get(1) == Some(&evidence_name)
        })
        || b.value("pci-config") != Some("ports")
    {
        hold_pre_pci("the early guard platform or evidence route is invalid");
    }

    let image = b
        .handle("module/transmeta-romctl")
        .unwrap_or_else(|| hold_pre_pci("the rollback program is absent"));
    let ports = b
        .handle("resource/ioport")
        .unwrap_or_else(|| hold_pre_pci("the I/O-port root is absent"));
    let physical = b
        .handle("resource/physical")
        .unwrap_or_else(|| hold_pre_pci("the physical-memory root is absent"));
    let pci = sys::resource_sub(ports, 0xcf8, 8)
        .unwrap_or_else(|_| hold_pre_pci("CF8/CFC could not be isolated"));
    let rom = sys::resource_sub(physical, 0xfff8_0000, 0x80000)
        .unwrap_or_else(|_| hold_pre_pci("the system-ROM window could not be isolated"));
    let (parent_evidence, child_evidence) =
        sys::channel_create().unwrap_or_else(|_| hold_pre_pci("the evidence channel could not be made"));
    let child_boot = Builder::default()
        .handle("pci-config", pci)
        .handle("system-rom", rom)
        .handle("evidence", child_evidence)
        .value("operation", "rollback-guard")
        .value("boot-epoch", b.value("boot-epoch").unwrap_or("0"))
        .send()
        .unwrap_or_else(|_| hold_pre_pci("the rollback bootstrap could not be sent"));
    let process = sys::spawn(
        image,
        "transmeta-romctl-pre-pci",
        Some(child_boot),
        u64::MAX,
    )
    .unwrap_or_else(|_| hold_pre_pci("the rollback program did not start"));
    match sys::process_wait(process, sys::after_ms(180_000)) {
        Ok(0) => {
            let _ = sys::close(process);
        }
        Ok(_) => {
            let _ = sys::close(process);
            hold_pre_pci("the rollback program refused the machine state");
        }
        Err(_) => hold_pre_pci("the rollback program did not finish in its bound"),
    }

    let mut message = [0u8; 64];
    let mut handles = [Handle(0)];
    let received = sys::channel_read(
        parent_evidence,
        &mut message,
        &mut handles,
        sys::after_ms(1_000),
    );
    let _ = sys::close(parent_evidence);
    let Ok((message_bytes, 1)) = received else {
        hold_pre_pci("the rollback evidence was absent");
    };
    let memory = handles[0];
    if message.get(..message_bytes) != Some(PRE_PCI_EVIDENCE_MESSAGE)
        || !validate_pre_pci_evidence(memory)
    {
        let _ = sys::close(memory);
        hold_pre_pci("the rollback evidence was not exact");
    }

    // Requeue the immutable, read-only memory for the ordinary post-storage
    // saver. It must write, sync and read it back before boot confirmation.
    let (saver_end, forward) =
        sys::channel_create().unwrap_or_else(|_| hold_pre_pci("the evidence handoff could not be made"));
    if sys::channel_write(forward, PRE_PCI_EVIDENCE_MESSAGE, &[memory]).is_err() {
        let _ = sys::close(memory);
        hold_pre_pci("the evidence handoff could not be queued");
    }
    let _ = sys::close(forward);
    println!("pre-pci-check: rollback and decode proof accepted");
    Some((evidence_name, saver_end))
}

fn main(boot: Handle) -> i32 {
    // Its threads (one supervising each service, the control and power-request servers: 20 on the VAIO) reached at
    // most 3.1 KiB of stack there (the memory census, 2026-12-12, with 32 KiB each): 16 KiB each on 32-bit, the
    // least a stack is given, where the 256 KiB they had added up.
    dross_rt::thread::state_stack(16 << 10);
    let mut b = Bootstrap::read(boot).expect("bootstrap");
    platform::expand(&mut b).expect("platform bootstrap collection");
    let names: alloc::vec::Vec<_> = b.handles.iter().map(|(n, _)| n.as_str()).collect();
    println!("started with {}", names.join(" "));
    // This reserved module is created only by the loader after verified BootNext readback.
    if let Some(status) = b.handle("module/boot.return.status") {
        let text = read_module(status);
        assert!(text.len() <= 96 && text.starts_with("boot-return-v1 ")
            && text.bytes().all(|b| b.is_ascii_graphic() || b == b' '), "invalid boot return status");
        println!("{text}");
    }
    let system = b.handle("resource/system").expect("system resource");
    let ioport = b.handle("resource/ioport");
    if let Some(toolkit) = b.handle("module/oscar-toolkit") {
        TOOLKIT.store(toolkit.0, core::sync::atomic::Ordering::Relaxed);
    }

    let mut ok = true;
    // Linux programs from init.conf: `start MODULE ARGS...` runs one; `check MODULE CODE ARGS...` runs one and
    // requires its exit code. Each gets a connection to pcid (bootstrap handle `pci`).
    let conf = b.handle("module/init.conf").map(read_module).unwrap_or_default();
    let all: alloc::vec::Vec<alloc::vec::Vec<&str>> =
        conf.lines().map(|l| l.split_whitespace().collect::<alloc::vec::Vec<_>>()).filter(|w| w.first().is_some_and(|f| !f.starts_with('#'))).collect();
    let lines: alloc::vec::Vec<&alloc::vec::Vec<&str>> = all.iter().filter(|w| matches!(w[0], "start" | "check" | "native" | "native-check" | "service")).collect();
    // The fixed rollback guard is the first child process on this graph. In
    // particular it finishes before unixd, any broker and automatic pcid.
    let pre_pci_evidence = run_pre_pci_check(&b, &all);
    terminal_observed::initialize(&b, &conf);
    if terminal_observed::refused() {
        sys::log("observed-held: exact graph refused before owner launch; custody retained");
        terminal::retain();
    }
    if !terminal_observed::active() {
        terminal::initialize(&b,&conf);
        terminal_retained::initialize(&b,&conf);
    }
    let native_graphics = lines.iter().any(|line| line.first() == Some(&"native") &&
        (line.get(1) == Some(&"oscar-session") || (line.get(1) == Some(&"gpud") && line.iter().any(|arg| *arg == "serve" || *arg == "%arg=serve"))))
        || lines.iter().any(|line| graphics::configured_agx_serve(line, |key| b.value(key)));
    NATIVE_GRAPHICS.store(native_graphics, core::sync::atomic::Ordering::Relaxed);
    // `reboot` and `poweroff` from a Linux program reach powerd's session end through `unix-power`, when init.conf
    // gives powerd that channel (`@unix-power=power-menu/unix`): unixd holds the other end as `power-request`.
    let unix_power = (b.handle("module/unixd").is_some() && conf.contains("@unix-power="))
        .then(|| sys::channel_create().expect("unix power request channel"));
    // A Linux program that opens a reach's device node (`/dev/microphone`) asks the user's session through
    // `unix-grants`, when init.conf gives the launcher that channel (`@unix-grants=shell-grants`): unixd holds
    // the other end as `grant-request` (dross_rt::shell_grant).
    let unix_grants = (b.handle("module/unixd").is_some() && conf.contains("@unix-grants="))
        .then(|| sys::channel_create().expect("unix grant request channel"));
    // A root shell's view of storage services (`ufs-survey`, /dev/storage-survey), when init.conf gives the broker
    // that view (`@unix-storage=view/NAME`): unixd holds the other end as `storage-view`.
    let unix_storage = (b.handle("module/unixd").is_some() && conf.contains("@unix-storage="))
        .then(|| sys::channel_create().expect("unix storage view channel"));
    // A root shell's control of what init started (control.rs): unixd serves the other end as /dev/initctl.
    let initctl = b.handle("module/unixd").is_some().then(|| sys::channel_create().expect("initctl channel"));
    // ...and powerd's forced restart for it, when init.conf gives powerd that channel (`@initctl-power=system/initctl`).
    let initctl_power = conf.contains("@initctl-power=").then(|| sys::channel_create().expect("initctl power channel"));
    if let Some((ours, _)) = initctl_power {
        control::set_power(ours);
    }
    // Install the Unix service before any Linux process starts.
    EXPECT_UNIX.store(
        b.handle("module/unixd").is_some() || all.iter().any(|line| matches!(line[0], "mount" | "root")),
        core::sync::atomic::Ordering::Relaxed,
    );
    if b.handle("module/unixd").is_some() {
        let image = b.handle("module/unixd").expect("personality: missing unixd");
        let (client, server) = sys::channel_create().expect("personality channel");
        let (admin, unixd_admin) = sys::channel_create().expect("Unix administration channel");
        terminal_observed::before_special("unixd");
        let diagnostics = sys::dup(system, rights::READ | rights::TRANSFER).expect("Unix diagnostics");
        let (power_listener, power_request) = sys::channel_create().expect("init power request channel");
        terminal_observed::note_special_grant("unixd", "service", server);
        terminal_observed::note_special_grant("unixd", "admin", unixd_admin);
        terminal_observed::note_special_grant("unixd", "diagnostics", diagnostics);
        terminal_observed::note_special_grant("unixd", "init-power-request", power_request);
        let mut seed = Builder::default()
            .handle("service", server)
            .handle("admin", unixd_admin)
            .handle("diagnostics", diagnostics)
            .handle("init-power-request", power_request)
            .value("boot-epoch", b.value("boot-epoch").unwrap_or("0"));
        if let Some((_, theirs)) = unix_power {
            seed = seed.handle("power-request", theirs);
        }
        if let Some((_, theirs)) = unix_grants {
            seed = seed.handle("grant-request", theirs);
        }
        if let Some((_, theirs)) = initctl {
            seed = seed.handle("initctl", theirs);
        }
        if let Some((_, theirs)) = unix_storage {
            seed = seed.handle("storage-view", theirs);
        }
        if let Some(rootfs) = b.handle("module/rootfs.tar") {
            // EXECUTE and DUPLICATE: unixd hands out a root program as the root's own pages (a slice), which a
            // service line starts and unixd maps executable without copying it (unixd's exec.rs).
            let grant = sys::dup(rootfs, rights::READ | rights::MAP | rights::TRANSFER | rights::DUPLICATE | rights::EXECUTE)
                .expect("rootfs");
            terminal_observed::note_special_grant("unixd", "rootfs", grant);
            seed = seed.handle("rootfs", grant);
        }
        let process = bootstrap::spawn(image, "unixd", seed, u64::MAX).expect("start unixd");
        terminal_observed::record("unixd", process);
        publish_acpi(&b, admin);
        // Older graphs omit the declaration and retain their default route.
        if !all.iter().any(|words| words.as_slice() == ["unix-instance-only"]) {
            unix_admin::register_compatibility(system, client, admin).expect("register unixd");
        }
        UNIX_ADMIN.store(admin.0, core::sync::atomic::Ordering::Release);
        unix_power::start(power_listener, system);
        b.handles.push(("personality".into(), client));
        if let Some((ours, _)) = initctl {
            control::start(ours, system);
        }
    }
    // Named channel ends wire independently started services and clients.
    let mut channels: Channels = alloc::vec::Vec::new();
    if let Some((name, evidence)) = pre_pci_evidence {
        channels.push((name, alloc::vec![evidence]));
    }
    if let Some((ours, _)) = unix_power {
        channels.push(("unix-power", alloc::vec![ours]));
    }
    if let Some((ours, _)) = unix_grants {
        channels.push(("unix-grants", alloc::vec![ours]));
    }
    if let Some((ours, _)) = unix_storage {
        channels.push(("unix-storage", alloc::vec![ours]));
    }
    if let Some((_, theirs)) = initctl_power {
        channels.push(("initctl-power", alloc::vec![theirs]));
    }
    for w in all.iter().filter(|w| w[0] == "channel" && (2..=3).contains(&w.len())) {
        let senders = w.get(2).map_or(Some(1), |s| s.parse::<usize>().ok());
        let Some(senders) = senders.filter(|s| (1..=16).contains(s)) else {
            println!("init.conf: invalid channel sender count"); ok = false; continue;
        };
        let (a, b) = sys::channel_create().unwrap();
        let mut ends = alloc::vec![b, a];
        for _ in 1..senders { ends.push(sys::dup(a, rights::ALL).expect("channel sender")); }
        channels.push((w[1], ends));
    }
    // Delegate only the explicitly configured physical range to a fixed-MMIO
    // driver (for example, the EFCH watchdog), rather than all physical memory.
    // `gsi NAME FIRST COUNT`: wired interrupt lines (x86 GSIs) for IRQ_BIND.
    for w in all.iter().filter(|w| matches!(w[0], "physical" | "ioport" | "gsi") && w.len() == 4) {
        let number = |s: &str| s.strip_prefix("0x").map_or_else(|| s.parse::<u64>(), |s| u64::from_str_radix(s, 16));
        let range = number(w[2]).ok().zip(number(w[3]).ok());
        let root = match w[0] { "physical" => "resource/physical", "ioport" => "resource/ioport", _ => "resource/gsi" };
        let cap = range.filter(|(base, size)| *size != 0 && match w[0] {
                "physical" => base % 4096 == 0 && size % 4096 == 0,
                "ioport" => base.checked_add(*size).is_some_and(|end| end <= 65536),
                _ => base.checked_add(*size).is_some(),
            })
            .and_then(|(base, size)| sys::resource_sub(b.handle(root)?, base, size).ok());
        match cap {
            Some(cap) => channels.push((w[1], alloc::vec![cap])),
            None => { println!("init.conf: invalid {} resource {}", w[0], w[1]); ok = false; }
        }
    }
    // `mount NAME PATH`: a channel whose one end serves a filesystem at PATH (Unix service); the other
    // end goes to the filesystem server as `@NAME=service`.
    for w in all.iter().filter(|w| w[0] == "mount" && w.len() == 3) {
        let (unix_end, server_end) = sys::channel_create().unwrap();
        let result = unix_admin_endpoint().ok_or(dross_rt::Error::NotFound)
            .and_then(|admin| unix_admin::mount(admin, unix_end, w[2]));
        let _ = sys::close(unix_end);
        match result {
            Ok(()) => channels.push((w[1], alloc::vec![server_end])),
            Err(e) => {
                let _ = sys::close(server_end);
                println!("init.conf: mount {} {}: {e:?}", w[1], w[2]);
                MISSING_MOUNT.store(true, core::sync::atomic::Ordering::Relaxed);
            }
        }
    }
    // `root NAME READY [MS]`: a filesystem server for the root, as `@NAME=service`. When it reports on channel READY,
    // the root moves to it, in order among the lines below; if it doesn't within MS, it stays on the boot archive.
    let mut roots: alloc::vec::Vec<(&str, Handle)> = alloc::vec::Vec::new();
    for w in all.iter().filter(|w| w[0] == "root" && w.len() >= 3) {
        let (kernel_end, server_end) = sys::channel_create().unwrap();
        channels.push((w[1], alloc::vec![server_end]));
        roots.push((w[1], kernel_end));
    }
    // `netservice NAME`: a channel whose one end becomes the Unix network service (Unix service); the other
    // end goes to the network stack as `@NAME=service`.
    for w in all.iter().filter(|w| w[0] == "netservice" && w.len() == 2) {
        let (unix_end, stack_end) = sys::channel_create().unwrap();
        let result = unix_admin_endpoint().ok_or(dross_rt::Error::NotFound)
            .and_then(|admin| unix_admin::register_net(admin, unix_end));
        let _ = sys::close(unix_end);
        match result {
            Ok(()) => channels.push((w[1], alloc::vec![stack_end])),
            Err(e) => {
                let _ = sys::close(stack_end);
                println!("init.conf: netservice {}: {e:?}", w[1]);
            }
        }
    }

    // `fs-shutdown NAME`: init keeps the control end; give the other to a
    // filesystem with `@NAME=shutdown`.
    for w in all.iter().filter(|w| w[0] == "fs-shutdown" && w.len() == 2) {
        let name = w[1];
        let route = alloc::format!("@{name}=shutdown");
        let wired = lines.iter().filter(|line| line.contains(&route.as_str())).count() == 1
            && !channels.iter().any(|(key, _)| *key == name);
        if let Some(peer) = storage::expect(name, wired) {
            channels.push((name, alloc::vec![peer]));
        } else {
            println!("init.conf: expected filesystem shutdown channel {name} unavailable");
        }
    }

    // `broker @CHANNEL=admin/LABEL ... @CHANNEL=view/LABEL ... %rules/LABEL=NAME:KIND,...`: the service broker. A provider
    // holds an admin end and registers its services; a client holds a view and connects, a fresh channel each time, to
    // the names its rules list. KIND is one of start_broker's (network, files, power, bluetooth, wifi, camera,
    // microphone, location, vibration, block, survey, boot-slot, resolver, settings, resources, audio);
    // init_conf_check.py reads the same list.
    for w in all.iter().filter(|w| w[0] == "broker") {
        ok &= start_broker(&mut b, &mut channels, &w[1..]);
    }
    // The client connects only when opening a file. Before the provider is
    // available, services launch from their boot modules.
    for w in all.iter().filter(|w| w[0] == "files-directory") {
        let added = match w.as_slice() {
            [_, channel, name, prefixes @ ..] => channels.iter_mut().find(|(n, _)| n == channel)
                .and_then(|(_, ends)| ends.pop()).is_some_and(|end| files::add(end, name, prefixes)),
            _ => false,
        };
        if !added {
            println!("init.conf: invalid files-directory: {}", w.join(" "));
            ok = false;
        }
    }
    // An explicit root-equivalent initctl client can operate without unixd.
    for w in all.iter().filter(|w| w[0] == "initctl") {
        match w.as_slice() {
            [_, channel] => {
                if let Some(end) = channels.iter_mut().find(|(name, _)| name == channel)
                    .and_then(|(_, ends)| ends.pop()) {
                    control::start(end, system);
                } else {
                    println!("init.conf: initctl: no free end of channel {channel}");
                    ok = false;
                }
            }
            _ => { println!("init.conf: initctl requires one channel"); ok = false; }
        }
    }

    // pcid gets the ECAM, physical memory for BARs, interrupts and the IOMMU; each driver a channel to it.
    let test = b.value("hypervisor") == Some("1");
    let mut drivers: alloc::vec::Vec<&str> = alloc::vec::Vec::new();
    let mut driver_ends = alloc::vec::Vec::new();
    let mut conf_ends = alloc::vec::Vec::new();
    let board = matches!(b.value("platform"), Some("fu740-pcie" | "pci-ecam"));
    if let (Some(pcid), true) = (b.handle("module/pcid"), board) {
    // A device-tree board (riscv64): the host's grants and descriptors as the kernel gave them, duplicated, as drivers
    // keep using the same physical DMA grant (pcid/src/board.rs).
    let mut pb = Builder::default();
    for (name, handle) in &b.handles {
        if ["resource/dbi", "resource/config", "resource/ecam", "resource/pcie-msi", "resource/dma-physical"].contains(&name.as_str())
            || name.starts_with("resource/window/") {
            pb = pb.handle(name, sys::dup(*handle, rights::ALL).expect("PCI host grant"));
        }
    }
    for (name, value) in &b.values {
        if ["platform", "dbi", "config", "ecam", "windows", "pcie-msi", "dma"].contains(&name.as_str())
            || name.starts_with("window/") || name.starts_with("bus-window/") {
            pb = pb.value(name, value);
        }
    }
    pb = config_pci_clients(pb, &lines, &mut conf_ends);
    bootstrap::spawn(pcid, "pcid", pb, u64::MAX).expect("spawn pcid");
    } else if let (Some(pcid), Some(ecam)) = (b.handle("module/pcid"), b.value_u64("ecam")) {
    let buses = b.value("ecam-buses").unwrap_or("0 0");
    let last: u64 = buses.split(' ').nth(1).and_then(|v| v.parse().ok()).unwrap_or(0);
    let physical = b.handle("resource/physical").unwrap();
    let mut pb = Builder::default()
        .handle("resource/ecam", sys::resource_sub(physical, ecam, (last + 1) << 20).unwrap())
        .handle("resource/physical", sys::dup(physical, rights::ALL).unwrap())
        .handle("resource/irq", sys::dup(b.handle("resource/irq").unwrap(), rights::ALL).unwrap())
        .handle("resource/iommu", sys::dup(b.handle("resource/iommu").unwrap(), rights::ALL).unwrap())
        .value("ecam", &alloc::format!("{ecam:#x}"))
        .value("ecam-buses", buses);
    // This endpoint is private to the platform coordinator, never a PCI client.
    if let Some(end)=channels.iter_mut().find(|(name,_)|*name=="pcid-power").and_then(|(_,ends)|ends.pop()) {
        pb=pb.handle("power",end);
    }
    if let Some(owned)=b.value("kernel-owned-bdfs") {pb=pb.value("kernel-owned-bdfs",owned);}
    // QEMU's edu device only exists under QEMU; init.conf can start usbd itself (`native usbd @seat=input`, or a
    // `service usbd` line).
    let conf_usbd = lines.iter().any(|w| matches!(w[0], "native" | "service") && w.get(1) == Some(&"usbd"));
    drivers = ["edutest", "usbd"].into_iter().filter(|&d| (d != "edutest" || test) && (d != "usbd" || !conf_usbd)).collect();
    for &d in &drivers {
        let (mine, theirs) = sys::channel_create().unwrap();
        pb = pb.handle(&alloc::format!("client/{d}"), mine);
        driver_ends.push(theirs);
    }
    pb = config_pci_clients(pb, &lines, &mut conf_ends);
    bootstrap::spawn(pcid, "pcid", pb, u64::MAX).expect("spawn pcid");
    } else if let (Some(pcid), Some("ports")) = (b.handle("module/pcid"), b.value("pci-config")) {
    // A PC with no APIC and no IOMMU (kernel/src/platform/pc): pcid gets the configuration ports, the I/O space above
    // the ISA devices' fixed ports for I/O BARs, physical memory for memory BARs (the kernel refuses any over RAM)
    // and the interrupt lines a BIOS routes PCI pins to (pcid/src/pc.rs). Drivers' physical DMA is on their own lines.
    let ports = ioport.expect("PCI configuration ports");
    let mut pb = Builder::default()
        .handle("resource/pci-config", sys::resource_sub(ports, 0xcf8, 8).expect("PCI configuration ports"))
        .handle("resource/ioport", sys::resource_sub(ports, 0x1000, 0xf000).expect("PCI I/O space"))
        .handle("resource/physical", sys::dup(b.handle("resource/physical").expect("physical memory"), rights::ALL).expect("PCI memory"))
        .handle("resource/gsi", sys::resource_sub(b.handle("resource/gsi").expect("interrupt lines"), 3, 13).expect("PCI interrupt lines"))
        .value("platform", "pc")
        .value("irq-level-lines", b.value("irq-level-lines").expect("the BIOS's level-triggered lines"));
    pb = config_pci_clients(pb, &lines, &mut conf_ends);
    bootstrap::spawn(pcid, "pcid", pb, u64::MAX).expect("spawn pcid");
    } else {
        conf_ends.resize(lines.len(), None);
    }
    // init.conf's `start` and `native` lines up to the first `wait` (services such as ethd's network log) before
    // anything else, so their output covers the rest of the run; the rest run in order below.
    let mut ends: alloc::vec::Vec<Option<Handle>> = conf_ends;
    let early = all.iter().position(|w| matches!(w[0], "wait" | "require" | "root")).unwrap_or(all.len());
    let mut li = 0;
    for words in &all[..early] {
        if matches!(words[0], "start" | "native") {
            ok &= start(&mut b, &mut channels, words, ends[li].take());
        }
        if words[0] == "service" {
            ok &= start_service(&mut b, &mut channels, words, ends[li].take());
        }
        li += matches!(words[0], "start" | "native" | "check" | "native-check" | "service") as usize;
    }

    if let Some(img) = b.handle("module/selftest") {
        let physical = b.handle("resource/physical").expect("selftest physical resource");
        let com1 = sys::resource_sub(ioport.expect("selftest requires I/O ports"), 0x3f8, 8).unwrap();
        let mut bb = Builder::default().handle("module/selftest", sys::dup(img, rights::ALL).unwrap()).handle("resource/com1", com1)
            // The test only maps this x86 MMIO page; it never accesses registers.
            .handle("resource/test-mmio", sys::resource_sub(physical, 0xfec00000, 4096).unwrap())
            .handle("account/test", sys::account_create(system, 8192).unwrap())
            .handle("resource/system", sys::dup(system, rights::ALL).unwrap());
        // A machine may have neither an IOMMU nor message-signalled interrupts (a PC older than both): the
        // self-test checks what there is.
        for name in ["resource/iommu", "resource/irq"] {
            if let Some(resource) = b.handle(name) {
                bb = bb.handle(name, sys::dup(resource, rights::ALL).unwrap());
            }
        }
        if let Some(image) = b.handle("module/posixtest") { bb = bb.handle("module/posixtest", sys::dup(image, rights::ALL).unwrap()); }
        if let Some(launch) = b.handle("personality") {
            let rights = rights::READ | rights::WRITE | rights::TRANSFER;
            bb = bb.handle("unix-launch", sys::dup(launch, rights).expect("selftest Unix launch grant"));
        }
        // API conformance programs get executable images only; the self-test
        // provisions their service endpoints explicitly for each test.
        for module in ["serviced", "c-api-test"] {
            let name = alloc::format!("module/{module}");
            if let Some(image) = b.handle(&name) {
                bb = bb.handle(&name, sys::dup(image, rights::READ | rights::DUPLICATE | rights::TRANSFER).unwrap());
            }
        }
        let p = bootstrap::spawn(img, "selftest", bb, 0).expect("spawn selftest");
        let code = sys::process_wait(p, dross_rt::FOREVER);
        println!("selftest exited with {code:?}");
        ok &= code == Ok(0);
    }
    // The drivers' unit tests (Linux programs), if the boot volume has them.
    let mut tests: alloc::vec::Vec<(alloc::string::String, Handle)> = alloc::vec::Vec::new();
    for (name, h) in &b.handles {
        if let Some(m) = name.strip_prefix("module/").filter(|m| m.starts_with("test-")) {
            tests.push((alloc::string::String::from(m), *h));
        }
    }
    tests.sort();
    for (m, img) in tests {
        let t0 = sys::clock();
        let code = b.handle("personality").ok_or(dross_rt::Error::NotFound)
            .and_then(|endpoint| sys::spawn_linux_served(endpoint, img, &[m.as_str(), "--test-threads=4"], &["RUST_BACKTRACE=0"], None, None))
            .and_then(|p| sys::process_wait(p, sys::after_ms(60_000)));
        println!("{m} exited with {code:?} after {} ms", (sys::clock() - t0) / 1_000_000);
        ok &= code == Ok(0);
    }

    // Under QEMU the run's harness types on the emulated keyboard and moves the mouse; usbd reports when it saw
    // both, and init waits for that.
    let mut usb_report = None;
    for (d, end) in drivers.iter().zip(driver_ends) {
        let Some(img) = b.handle(&alloc::format!("module/{d}")) else {
            continue;
        };
        let mut db = Builder::default().handle("pci", end);
        if *d == "usbd" && test {
            let (mine, theirs) = sys::channel_create().unwrap();
            db = db.handle("report", theirs);
            usb_report = Some(mine);
        }
        let p = bootstrap::spawn(img, d, db, u64::MAX).expect("spawn driver");
        if *d == "edutest" {
            let code = sys::process_wait(p, dross_rt::FOREVER);
            println!("{d} exited with {code:?}");
            ok &= code == Ok(0);
        }
    }
    // Complete the automatic QEMU input fixture before configured checks.
    // Otherwise its queued report can change global memory during a soak.
    if let Some(r) = usb_report {
        let mut buf = [0u8; 64];
        let got = sys::channel_read(r, &mut buf, &mut [], sys::after_ms(120_000));
        println!("usbd: {:?}", got.map(|(n, _)| core::str::from_utf8(&buf[..n]).unwrap_or("?")));
        ok &= matches!(got, Ok((n, 0)) if &buf[..n] == b"keyboard and mouse ok");
        sys::close(r).unwrap();
    }
    // Then init.conf's `check`, `sleep MS`, `wait CHANNEL [MS]` (one message from the program holding the
    // channel's other end, e.g. netd's `ready`), the remaining `start` lines and `reboot` in order (`reboot` ends
    // the run when everything else is done: QEMU exits, hardware resets). `reboot CHANNEL` and `poweroff CHANNEL`
    // ask powerd, holding the channel's other end as `system`, to restart or power off the machine instead.
    let mut reboot = false;
    let mut check_timeout_ms = 600_000;
    let mut li = 0;
    for (i, words) in all.iter().enumerate() {
        match words[0] {
            "check-timeout" => {
                match words.get(1).and_then(|v| v.parse::<u64>().ok()).filter(|&v| v > 0 && v <= 90_000_000) {
                    Some(ms) if words.len() == 2 => check_timeout_ms = ms,
                    _ => { println!("init.conf: invalid check-timeout"); ok = false; }
                }
            }
            "wait" => ok &= wait(&mut channels, words),
            "require" => {
                let ms = words.get(2).and_then(|v| v.parse().ok()).unwrap_or(30_000);
                let Some(end) = words.get(1).and_then(|c| channels.iter_mut().find(|(n, _)| n == c)).and_then(|(_, e)| e.pop()) else {
                    println!("init.conf: wait: no free end of channel {:?}", words.get(1));
                    ok = false;
                    if words[0]=="require" {checked_exit(system, 1);}
                    continue;
                };
                let mut buf = [0u8; 64];
                let got = sys::channel_read(end, &mut buf, &mut [], sys::after_ms(ms));
                println!("{}: {:?}", words.join(" "), got.map(|(n, _)| core::str::from_utf8(&buf[..n]).unwrap_or("?")));
                let accepted=if words[0]=="require" {
                    let expected=words.get(3).filter(|s|!s.is_empty() && s.len()%2==0).and_then(|s| {
                        s.as_bytes().chunks_exact(2).map(|b|core::str::from_utf8(b).ok().and_then(|s|u8::from_str_radix(s,16).ok())).collect::<Option<alloc::vec::Vec<_>>>()
                    });
                    match (got,expected) { (Ok((n,0)),Some(bytes))=>buf[..n]==bytes, _=>false }
                }else{got.is_ok()};
                ok &= accepted;
                if words[0]=="require" && !accepted {
                    broker_registrations_ok();
                    println!("required service was not ready; stopping this boot");
                    checked_exit(system, 1);
                }
            }
            "root" if words.len() >= 3 => {
                let ms = words.get(3).and_then(|v| v.parse().ok()).unwrap_or(30_000);
                let Some(end) = channels.iter_mut().find(|(n, _)| *n == words[2]).and_then(|(_, e)| e.pop()) else {
                    println!("init.conf: root: no free end of channel {}", words[2]);
                    MISSING_MOUNT.store(true, core::sync::atomic::Ordering::Relaxed);
                    ok = false;
                    continue;
                };
                let mut buf = [0u8; 64];
                let kernel_end = roots.iter().find(|(n, _)| *n == words[1]).map(|(_, h)| *h);
                match (sys::channel_read(end, &mut buf, &mut [], sys::after_ms(ms)), kernel_end) {
                    (Ok(_), Some(h)) => match unix_admin_endpoint().ok_or(dross_rt::Error::NotFound)
                        .and_then(|admin| unix_admin::mount(admin, h, "/")) {
                        Ok(()) => println!("root is on disk"),
                        Err(e) => {
                            println!("root: {e:?}");
                            MISSING_MOUNT.store(true, core::sync::atomic::Ordering::Relaxed);
                            ok = false;
                        }
                    },
                    (got, _) => {
                        println!("root: no filesystem ({:?}): staying on the boot archive", got.err());
                        MISSING_MOUNT.store(true, core::sync::atomic::Ordering::Relaxed);
                        ok = false;
                    }
                }
            }
            "start" | "native" if i > early => {
                ok &= start(&mut b, &mut channels, words, ends[li].take());
                li += 1;
            }
            "service" if i > early => {
                ok &= start_service(&mut b, &mut channels, words, ends[li].take());
                li += 1;
            }
            "sleep" => sleep(words),
            // `send CHANNEL WORD`: WORD to the program holding the channel's other end, and only if every line so far
            // passed. A phone marks its boot slot successful this way, and hallow's boot-update confirms a trial,
            // once the boot is up (desktop/tools/desktop_graph.py).
            "send" if words.len() == 3 => {
                let Some(end) = channels.iter_mut().find(|(n, _)| *n == words[1]).and_then(|(_, e)| e.pop()) else {
                    println!("init.conf: send: no free end of channel {}", words[1]);
                    ok = false;
                    continue;
                };
                if ok {
                    let sent = sys::channel_write(end, words[2].as_bytes(), &[]);
                    println!("{}: {sent:?}", words.join(" "));
                    ok &= sent.is_ok();
                } else {
                    println!("{}: not sent, an earlier line failed", words.join(" "));
                }
            }
            // The verdict so far, before any last `sleep`, while the machine can still be asked for its log.
            "reboot" | "poweroff" if words.len() <= 2 => {
                if let Some(name) = words.get(1) {
                    let action = if words[0] == "reboot" { powerd::system::Action::Restart } else { powerd::system::Action::PowerOff };
                    match channels.iter_mut().find(|(n, _)| n == name).and_then(|(_, e)| e.pop()) {
                        Some(end) => PLATFORM_POWER.with(|p| *p = Some((action, end))),
                        None => { println!("init.conf: {}: no free end of channel {name}", words[0]); ok = false; }
                    }
                } else if words[0] == "poweroff" {
                    KERNEL_POWER_OFF.store(true, core::sync::atomic::Ordering::Relaxed);
                }
                // Keep network/log access alive through the configured final
                // observation sleep, after the graphics drain proof exists.
                if native_graphics { ensure_graphics_drained(); }
                reboot = true;
                ok &= broker_registrations_ok();
                println!("{}", if ok { "all checks passed" } else { "checks FAILED" });
            }
            // `include PATH`: more lines from a file on the root, run here. They can be `channel`, `start`, `native`,
            // `sleep` and `wait`, and what they start has no PCI, as pcid has its connections by then.
            "include" if words.len() == 2 => ok &= include(&mut b, &mut channels, words[1]),
            "unix-instance-only" if words.len() == 1 => {},
            "pre-pci-check" | "channel" | "netservice" | "mount" | "physical" | "ioport" | "gsi" | "root" | "broker" | "files-directory"
            | "initctl" | "fs-shutdown" => {}
            "start" | "native" | "service" => li += 1,
            "check" | "native-check" => {
                let end = ends[li].take();
                li += 1;
                let want = words.get(2).and_then(|c| c.parse::<i64>().ok());
                let mut words_argv = alloc::vec![words[1]];
                words_argv.extend_from_slice(&words[3..]);
                let args = take_ends(&mut b, &mut channels, &words_argv);
                let process = if words[0] == "native-check" {
                    launch_native(&b, &args, end)
                } else {
                    launch(&b, &args, end)
                };
                match process {
                    Some(p) => {
                        let code = sys::process_wait(p, sys::after_ms(check_timeout_ms));
                        terminal_observed::checked_result(&args.argv[0], code);
                        println!("{} exited with {code:?}", args.argv.join(" "));
                        ok &= code.ok() == want;
                        let _ = sys::close(p);
                    }
                    None => ok = false,
                }
            }
            _ => println!("init.conf: unknown line {:?}", words.join(" ")),
        }
    }
    terminal::startup_finished(ok);
    if !test {
        ok &= broker_registrations_ok();
        println!("{}", if ok { "all checks passed" } else { "checks FAILED" });
        if !reboot {
            if terminal::restart_enabled() {
                loop {
                    terminal::step();
                    dross_rt::thread::sleep(dross_rt::deadline::Duration::from_millis(5));
                }
            }
            if terminal_retained::active() || terminal_observed::active() {
                loop {
                    terminal_retained::drive(&b);
                    terminal_observed::drive(&mut b);
                    dross_rt::thread::sleep(dross_rt::deadline::Duration::from_millis(5));
                }
            }
            let n = sys::notify_create().unwrap();
            let _ = sys::notify_wait(n, dross_rt::FOREVER);
        }
    }
    ok &= broker_registrations_ok();
    println!("{}", if ok { "all checks passed" } else { "checks FAILED" });
    checked_exit(system, if ok { 0 } else { 1 })
}

/// The longest the graphics drain may take when a platform restart or power-off follows: applications get time
/// to save, and the disks time to finish before powerd stops waiting (60 s).
const DRAIN_BEFORE_RESET_MS: u64 = 20_000;
/// Run the session's storage attempt once. A forced exit can proceed while
/// another caller owns the attempt, but only a confirmed result is clean.
fn finish_disks(why: &str) -> bool {
    use core::sync::atomic::Ordering;
    if let Err(state) = DISK_FINISH.compare_exchange(
        DiskFinish::Idle as u8, DiskFinish::Running as u8, Ordering::AcqRel, Ordering::Acquire,
    ) {
        return state == DiskFinish::Complete as u8;
    }
    println!("power: finishing the disks {why}");
    // A service that exits now (logd, as its disk goes) stays stopped rather than restarting into the unmount.
    service::halt_all();
    let started = sys::clock();
    let deadline = started.saturating_add(dross_abi::storage_shutdown::DRAIN_NS);
    let expect_unix = EXPECT_UNIX.load(Ordering::Relaxed);
    let native_drained = storage::finish(deadline, expect_unix);
    let result = if expect_unix {
        unix_admin_endpoint()
            .ok_or(dross_abi::personality::UnmountError::Transport(dross_rt::Error::NotFound))
            .and_then(|admin| unix_admin::unmount(admin, deadline))
    } else {
        Ok(())
    };
    if let Err(error) = result {
        println!("power: Unix filesystem drain incomplete ({error:?})");
    }
    let missing = MISSING_MOUNT.load(Ordering::Relaxed);
    if missing {
        println!("power: expected Unix mount was not registered");
    }
    let finished = native_drained && result.is_ok() && !missing && service::stop_for_end();
    if finished {
        println!("power: disks finished in {} ms", (sys::clock() - started) / 1_000_000);
    } else {
        println!("power: storage drain incomplete");
    }
    let state = if finished { DiskFinish::Complete } else { DiskFinish::Incomplete };
    DISK_FINISH.store(state as u8, Ordering::Release);
    finished
}

fn drain_graphics() -> bool {
    use core::sync::atomic::Ordering;
    // Before a platform reset the drain runs once. The session end calls it at the `reboot` line and again at the
    // exit; a second full budget for owners that already failed to prove their drain pushed the disks past powerd's
    // bound, and powerd restarted without them (#272: both disks needed journal replay).
    if PLATFORM_POWER.with(|p| p.is_some()) {
        match PLATFORM_DRAIN.load(Ordering::Relaxed) {
            1 => return true,
            2 => return false,
            _ => {}
        }
        let drained = drain_graphics_once();
        PLATFORM_DRAIN.store(if drained { 1 } else { 2 }, Ordering::Relaxed);
        return drained;
    }
    drain_graphics_once()
}

fn drain_graphics_once() -> bool {
    GRAPHICS.with(|owners| {
        // There is no AGX whole-owner stop/firmware proof yet. Refuse before
        // stopping any other graphics owner; an idle client graph or process
        // exit0 cannot substitute for that missing handshake. Keep init's real
        // Process authority and the complete epoch until watchdog/reset.
        // A platform restart or power-off resets the GPU with the machine, so the
        // AGX owner and its memory stay as they are until then.
        let platform_reset = PLATFORM_POWER.with(|p| p.is_some());
        // Before a platform reset the whole drain gets DRAIN_BEFORE_RESET_MS, so the disks still finish inside
        // powerd's bound on the session end (powerd::system::SESSION_END_NS) even if no owner answers.
        let budget = platform_reset.then(|| sys::after_ms(DRAIN_BEFORE_RESET_MS));
        let within = |ms: u64| budget.map_or(sys::after_ms(ms), |end| sys::after_ms(ms).min(end));
        if platform_reset && owners.iter().any(|(name, process, _)| *name == graphics::RETAINED_AGX && process.0 != 0) {
            println!("graphics shutdown: apple-agxd retained until the platform resets");
        } else if owners.iter().any(|(name, process, _)| *name == graphics::RETAINED_AGX && process.0 != 0) {
            println!("graphics shutdown: apple-agxd has no owner-stop proof; custody retained until reset");
            return false;
        }
        // Before a platform reset an owner that can't prove its drain doesn't hold the machine up: the reset
        // stops its DMA with everything else. Without one, its custody is kept until reset, as before.
        let mut undrained = false;
        // A launcher run as a `service` (the one desktop graph) is stopped the same way, through its service stop:
        // it ends its programs, waits for them, and exits 0. It is not started again, and HALT says so: a launcher
        // asked to STOP hands its programs to its next run instead.
        if !owners.iter().any(|(name, process, _)| *name == "oscar-launcher" && process.0 != 0)
            && let Some((process, stop)) = service::halt("oscar-launcher")
        {
            let _ = sys::channel_write(stop, dross_rt::service::HALT, &[]);
            let status = sys::process_wait(process, within(40_000));
            let _ = sys::close(stop);
            let _ = sys::close(process);
            if status != Ok(0) {
                if platform_reset {
                    println!("graphics shutdown: the oscar-launcher service did not exit normally after stop ({status:?}); the platform reset stops it");
                    undrained = true;
                } else {
                    println!("graphics shutdown: the oscar-launcher service did not exit normally after stop ({status:?}); custody retained");
                    return false;
                }
            } else {
                println!("graphics shutdown: the oscar-launcher service stopped its programs and exited");
            }
        }
        // The programs have ended (or the reset will end them): the disks finish now, before the display and GPU
        // owners, whose drains can take the rest of powerd's bound and write nothing to a disk.
        if platform_reset && !owners.iter().any(|(name, process, _)| *name == "oscar-launcher" && process.0 != 0) {
            finish_disks("once the programs have stopped, before the graphics owners");
        }
        for kind in ["oscar-launcher", "oscar-session", "trashcan", "gpud"] {
            if platform_reset && kind == "oscar-session" {
                finish_disks("once the programs have stopped, before the graphics owners");
            }
            for (name, process, control) in owners.iter_mut().filter(|(name, process, _)| *name == kind && process.0 != 0) {
                let command: &[u8] = if kind == "gpud" { &1u32.to_le_bytes() } else { b"stop" };
                // Driver channel-close cleanup is asynchronous. Busy may be
                // retried within the same finite drain window; all other errors
                // retain the epoch. CPU owners acknowledge only after close.
                let until = within(if kind == "gpud" { 5000 } else { 40_000 });
                let acknowledged = loop {
                    // An owner may already have queued its clean-exit proof.
                    let _ = sys::channel_write(*control, command, &[]);
                    let mut reply = [0u8; 8];
                    if sys::channel_read(*control, &mut reply, &mut [], until) != Ok((8, 0)) { break false; }
                    match i64::from_le_bytes(reply) {
                        0 => break true,
                        -16 if kind == "gpud" && sys::clock() < until => {
                            let timer = sys::notify_create().expect("driver drain timer");
                            let _ = sys::notify_wait(timer, sys::after_ms(100).min(until));
                            let _ = sys::close(timer);
                        }
                        _ => break false,
                    }
                };
                let status = sys::process_wait(*process, within(5000));
                if !acknowledged || status != Ok(0) {
                    if platform_reset {
                        println!("graphics shutdown: {name} did not prove checked drain and normal exit; the platform reset stops it");
                        undrained = true;
                        continue;
                    }
                    println!("graphics shutdown: {name} did not prove checked drain and normal exit; custody retained");
                    return false;
                }
                if kind == "trashcan" {
                    println!("graphics shutdown: trashcan acknowledged close and exited normally");
                }
                let _ = sys::close(*process);
                let _ = sys::close(*control);
                *process = Handle(0);
                *control = Handle(0);
            }
        }
        // gpud run as a `service` (x86's graph): HALT on its service stop, after the session has let the scanout go.
        // It gives the scanout back, waits for submitted work, stops the engines and exits 0, and isn't started again
        // (driver/gpud/src/stop.rs).
        for name in service::running("gpud") {
            let Some((process, stop)) = service::halt(&name) else { continue };
            let _ = sys::channel_write(stop, dross_rt::service::HALT, &[]);
            let status = sys::process_wait(process, within(5000));
            let _ = sys::close(stop);
            let _ = sys::close(process);
            if status != Ok(0) {
                if platform_reset {
                    println!("graphics shutdown: the {name} service did not stop its engines and exit ({status:?}); the platform reset stops it");
                    undrained = true;
                } else {
                    println!("graphics shutdown: the {name} service did not stop its engines and exit ({status:?}); custody retained");
                    return false;
                }
            } else {
                println!("graphics shutdown: the {name} service stopped its engines and exited");
            }
        }
        if !undrained {
            println!("graphics shutdown: native applications, display and GPU drained");
        }
        true
    })
}
fn ensure_graphics_drained() {
    if !drain_graphics() {
        println!("checks FAILED: native graphics did not drain; custody retained");
        let wait = sys::notify_create().expect("retained graphics epoch");
        loop { let _ = sys::notify_wait(wait, dross_rt::FOREVER); }
    }
}
fn checked_exit(system: Handle, status: u64) -> ! {
    if terminal::enabled() {terminal::retain();}
    let _transition = unix_power::TRANSITION.lock();
    ensure_graphics_drained();
    let finished = finish_disks("before machine exit");
    let reason = RESTART_REASON.load(core::sync::atomic::Ordering::Relaxed);
    if reason != dross_rt::abi::restart::NORMAL {
        restart_for(system, reason);
    }
    let platform = PLATFORM_POWER.with(|p| p.take());
    if let Some((action, channel)) = platform {
        platform_power(action, channel, finished);
    }
    if !finished {
        println!("power: forcing machine exit with incomplete storage drain");
    }
    if KERNEL_POWER_OFF.load(core::sync::atomic::Ordering::Relaxed) {
        println!("power: the kernel powers the machine off");
        sys::system_power_off_now(system);
    }
    sys::system_exit_now(system, status.max(u64::from(!finished)))
}
/// Finish the disks, then restart with `reason`. Returns only if that failed; the usual end follows, as Linux
/// restarts as usual when the reboot mode can't be set.
fn restart_for(system: Handle, reason: u64) {
    if !finish_disks("before restart") {
        println!("restart: storage drain incomplete; restart with reason {reason} skipped");
        return;
    }
    println!("restart: reason {reason}");
    if let Err(e) = sys::system_reset(system, reason) {
        println!("restart: reason {reason} refused ({e:?}); ending as usual");
    }
}
/// Finish the disks, then ask powerd to restart or power off. If the machine is
/// still running afterwards, the kernel's own exit path follows.
fn platform_power(action: powerd::system::Action, channel: Handle, finished: bool) {
    use powerd::restart::{Reply, Request, Status, REPLY_BYTES};
    if !finished {
        println!("power: forcing platform {action:?} with incomplete storage drain");
    }
    let request = Request { epoch: sys::clock().max(1), deadline: sys::after_ms(1900) };
    let route = action.route();
    let status = sys::channel_write(channel, &request.encode(route), &[]).and_then(|()| {
        let mut bytes = [0u8; REPLY_BYTES];
        let (n, h) = sys::channel_read(channel, &mut bytes, &mut [], request.deadline)?;
        Reply::decode(&bytes[..n], h, route, request, sys::clock()).map(|r| r.status).ok_or(dross_rt::Error::InvalidArgs)
    });
    println!("power: platform {action:?}: {status:?}");
    if status == Ok(Status::CommandAcknowledged) {
        let wait = sys::notify_create().expect("platform power wait");
        let _ = sys::notify_wait(wait, sys::after_ms(2000));
        println!("power: still running 2 s after the platform accepted {action:?}");
    }
}

type Channels<'a> = alloc::vec::Vec<(&'a str, alloc::vec::Vec<Handle>)>;

/// A program's arguments, handles and bootstrap values, from an init.conf line.
#[derive(Default)]
struct Args {
    argv: alloc::vec::Vec<alloc::string::String>,
    handles: alloc::vec::Vec<(alloc::string::String, Handle)>,
    values: alloc::vec::Vec<(alloc::string::String, alloc::string::String)>,
    // Only explicit bootstrap moves acquire ownership here. Existing raw
    // duplicate/channel routing keeps its current behavior. Failed preparation
    // or send drops these owners; accepted sends consume the slots atomically.
    moves: core::cell::RefCell<alloc::vec::Vec<dross_rt::owned::OwnedHandle>>,
}
impl Args {
    fn send(&self, builder: Builder) -> sys::Result<Handle> {
        let channel = builder.send()?;
        for owned in self.moves.borrow_mut().drain(..) { let _ = owned.into_raw(); }
        Ok(channel)
    }
    fn own(&self, handle: Handle) -> dross_rt::owned::OwnedHandle {
        let mut moves = self.moves.borrow_mut();
        if let Some(index) = moves.iter().position(|owner| owner.as_handle().as_raw() == handle) {
            moves.swap_remove(index)
        } else {
            // SAFETY: ordinary take_ends routing made this handle for this line.
            unsafe { dross_rt::owned::OwnedHandle::from_raw(handle) }
        }
    }
}

/// A `start` or `native` line: runs the program; false if it could not be started.
fn start(b: &mut Bootstrap, channels: &mut Channels, words: &[&str], pci: Option<Handle>) -> bool {
    let args = take_ends(b, channels, &words[1..]);
    let process = if words[0] == "native" { launch_native(b, &args, pci) } else { launch(b, &args, pci) };
    if let Some(process) = process {
        control::record(if words[0] == "native" { dross_rt::initctl::Kind::Native } else { dross_rt::initctl::Kind::Start }, &args.argv[0], process);
    }
    let started = process.is_some();
    if !started && words[0] == "native" && args.argv.first().is_some_and(|name| name == "gpud")
        && (args.argv.iter().skip(1).any(|arg| arg == "serve") || args.values.iter().any(|(name, value)| name == "arg" && value == "serve")) {
        println!("required native gpud refused before serving; stopping this boot");
        checked_exit(b.handle("resource/system").expect("system resource"), 1);
    }
    started
}

/// A `service` line: a native program, or with `%unix=1` a Unix one, init starts again whenever it exits (service.rs).
/// `pci`: its pcid connection, which init keeps so the runs share it, and releases between them (service.rs).
fn start_service(b: &mut Bootstrap, channels: &mut Channels, words: &[&str], pci: Option<Handle>) -> bool {
    let mut args = take_ends(b, channels, &words[1..]);
    if !args.moves.get_mut().is_empty() {
        println!("init.conf: service {}: a move-only grant cannot be given to a program that restarts", words.get(1).unwrap_or(&""));
        return false;
    }
    let Some(name) = args.argv.first().cloned() else {
        println!("init.conf: service: no program");
        return false;
    };
    let shipped = args.values.iter().position(|(key, _)| key == "shipped").map(|at| args.values.remove(at).1);
    let stop_ms = args.values.iter().position(|(key, _)| key == "stop-ms").map(|at| args.values.remove(at).1)
        .and_then(|ms| ms.parse::<u64>().ok()).map_or(service::STOP_MS, |ms| ms.clamp(1, service::MAX_STOP_MS));
    let cpu = args.values.iter().find(|(key, _)| key == "cpu").and_then(|(_, v)| v.parse::<u64>().ok()).unwrap_or(u64::MAX);
    // `%end-stop=1` (not passed on): stopped once the disks have finished at the session's end (service::stop_for_end).
    let end_stop = args.values.iter().position(|(key, value)| key == "end-stop" && value == "1").map(|at| args.values.remove(at)).is_some();
    let image_time = args.values.iter().find(|(key, _)| key == "image-time").and_then(|(_, v)| v.parse::<u64>().ok());
    let unix = args.values.iter().position(|(key, value)| key == "unix" && value == "1").map(|at| {
        args.values.remove(at);
        service::Unix { argv: core::mem::take(&mut args.argv), personality: b.handle("personality"), admin: unix_admin_endpoint() }
    });
    // A native program's arguments, as a `native` line passes them (`gpud serve 0000:06:00.0`).
    if unix.is_none() && args.argv.len() > 1 {
        if !args.values.iter().any(|(key, _)| key == "arg") {
            for arg in &args.argv[1..] { args.values.push(("arg".into(), arg.clone())); }
        }
        args.values.push(("args".into(), args.argv[1..].join(" ")));
    }
    let built_in = if !name.starts_with('/') {
        b.handle(&alloc::format!("module/{name}"))
    } else if unix.is_some() {
        from_file(&name)
    } else {
        native_file(&name).map(|image| image.memory.into_raw())
    };
    let program: alloc::string::String = name.rsplit('/').next().unwrap_or(&name).into();
    // `%service=NAME` (not passed on) names the service, where one program runs on several lines; it defaults to
    // the program's. The shipped build is the program's, so one ship.py --restart PROGRAM replaces every line's.
    let name = args.values.iter().position(|(key, _)| key == "service").map(|at| args.values.remove(at).1)
        .unwrap_or_else(|| program.clone());
    // Every service can be replaced by shipping a build: ship.py --restart PROGRAM writes this path.
    let shipped = shipped.or_else(|| Some(alloc::format!("{}/{program}", service::SHIPPED_DIR)));
    args.values.push(("boot-epoch".into(), b.value("boot-epoch").unwrap_or("0").into()));
    // Hardware capsules are read once here and given to each start afresh (service.rs).
    let capsule_names: alloc::vec::Vec<&str> = words[1..].iter()
        .filter_map(|w| w.strip_prefix("@hardware/").and_then(|r| r.split_once('=')).map(|(_, name)| name)).collect();
    let mut capsules = alloc::vec::Vec::new();
    let mut handles = alloc::vec::Vec::new();
    for (given, handle) in core::mem::take(&mut args.handles) {
        if !capsule_names.contains(&given.as_str()) {
            handles.push((given, handle));
            continue;
        }
        match service::Capsule::read(given.clone(), handle) {
            Some(capsule) => capsules.push(capsule),
            None => {
                println!("init.conf: service {name}: capsule {given} holds no message; given as it is");
                handles.push((given, handle));
            }
        }
    }
    let id = service::start(service::Service { name, program, built_in, shipped, handles, capsules, pci, stop_ms, failed: None,
        values: core::mem::take(&mut args.values), cpu, unix, image_time, retired: None, end_stop });
    id.map(control::record_service).is_some()
}

/// `wait CHANNEL [MS]`: false if nothing came.
fn wait(channels: &mut Channels, words: &[&str]) -> bool {
    let ms = words.get(2).and_then(|v| v.parse().ok()).unwrap_or(30_000);
    let Some(end) = words.get(1).and_then(|c| channels.iter_mut().find(|(n, _)| n == c)).and_then(|(_, e)| e.pop()) else {
        println!("init.conf: wait: no free end of channel {:?}", words.get(1));
        return false;
    };
    let mut buf = [0u8; 64];
    let got = sys::channel_read(end, &mut buf, &mut [], sys::after_ms(ms));
    println!("{}: {:?}", words.join(" "), got.map(|(n, _)| core::str::from_utf8(&buf[..n]).unwrap_or("?")));
    if got.is_ok_and(|(n, _)| &buf[..n] == b"bootloader") {
        RESTART_REASON.store(dross_rt::abi::restart::BOOTLOADER, core::sync::atomic::Ordering::Relaxed);
    }
    got.is_ok()
}

fn sleep(words: &[&str]) {
    let ms = words.get(1).and_then(|v| v.parse().ok()).unwrap_or(1000);
    dross_rt::thread::sleep(dross_rt::deadline::Duration::from_millis(ms));
}

/// A file in the Unix namespace, for a hosted executable.
fn from_file(path: &str) -> Option<Handle> {
    match unix_admin_endpoint().ok_or(dross_rt::Error::NotFound).and_then(|admin| unix_admin::image(admin, path)) {
        Ok((memory, _)) => Some(memory),
        Err(error) => {
            println!("init.conf: no file {path}: {error:?}");
            None
        }
    }
}

fn native_file(path: &str) -> Option<files::Image> {
    files::Source::open(path)
        .and_then(|mut source| source.image())
        .or_else(|| {
            println!("init.conf: no file {path}");
            None
        })
}

/// Runs the lines of a file on the root. False if it's missing or any of them failed, and the rest still run.
fn include(b: &mut Bootstrap, channels: &mut Channels, path: &str) -> bool {
    let Some(image) = native_file(path) else {
        return false;
    };
    let Some(text) = image.with_bytes(image.len(), module_text) else {
        return false;
    };
    // They name channels for as long as there's a machine.
    let text: &'static str = alloc::string::String::leak(text);
    drop(image);
    let mut ok = true;
    for line in text.lines() {
        let words: alloc::vec::Vec<&str> = line.split_whitespace().collect();
        match words.first().copied() {
            None => {}
            Some(first) if first.starts_with('#') => {}
            Some("channel") if words.len() == 2 => {
                let (a, b) = sys::channel_create().unwrap();
                channels.push((words[1], alloc::vec![b, a]));
            }
            Some("start" | "native") => ok &= start(b, channels, &words, None),
            Some("service") => ok &= start_service(b, channels, &words, None),
            Some("wait") => ok &= wait(channels, &words),
            Some("sleep") => sleep(&words),
            _ => {
                println!("{path}: unknown line {line:?}");
                ok = false;
            }
        }
    }
    ok
}

/// The boot grants identify byte ranges in existing ACPI mappings. Copy only
/// the selected tables into the Unix instance, using its own admin endpoint.
fn publish_acpi(b: &Bootstrap, admin: Handle) {
    for (key, value) in &b.values {
        let Some(signature) = key.strip_prefix("acpi-table/") else { continue; };
        let Some((physical, length)) = acpi_location(value) else {
            println!("unixd: invalid ACPI table location {signature}");
            continue;
        };
        let Some((table, length)) = copy_acpi_table(b, physical, length) else {
            println!("unixd: no ACPI table grant for {signature}");
            continue;
        };
        if let Err(error) = unix_admin::publish_acpi(admin, table, length, signature) {
            println!("unixd: ACPI table {signature}: {error:?}");
        }
        let _ = sys::close(table);
    }
}

fn acpi_number(s: &str) -> Option<u64> {
    s.strip_prefix("0x").map_or_else(|| s.parse().ok(), |hex| u64::from_str_radix(hex, 16).ok())
}

fn acpi_location(value: &str) -> Option<(u64, u64)> {
    let mut fields = value.split_whitespace();
    let physical = acpi_number(fields.next()?)?;
    let length = fields.next()?.parse().ok()?;
    fields.next().is_none().then_some((physical, length))
}

/// Copy the live platform's VFCT table from the already scoped ACPI maps.
/// The driver receives only the table bytes, with no writable or physical grant.
fn acpi_vfct(b: &Bootstrap) -> Option<(Handle, u64)> {
    let (physical, length) = acpi_location(b.value("vfct")?)?;
    copy_acpi_table(b, physical, length)
}

fn copy_acpi_table(b: &Bootstrap, physical: u64, length: u64) -> Option<(Handle, u64)> {
    let (length, backing) = vfct::layout(length)?;
    for (name, value) in &b.values {
        let Some(index) = name.strip_prefix("acpi-map/") else { continue };
        let mut map = value.split_whitespace();
        let base = acpi_number(map.next()?)?;
        let size = acpi_number(map.next()?)?;
        if physical < base || physical.checked_add(length)? > base.checked_add(size)? { continue; }
        let source = b.handle(&alloc::format!("acpi/{index}"))?;
        let at = sys::vm_map(source, 0, size, 0, dross_abi::vm::READ).ok()?;
        let bytes = unsafe { core::slice::from_raw_parts((at + physical - base) as *const u8, length as usize) };
        let memory = sys::mem_create(backing, 0).ok();
        let result = memory.and_then(|memory| {
            let result = sys::vm_map(memory, 0, backing, 0, dross_abi::vm::READ | dross_abi::vm::WRITE).ok().and_then(|dest| {
                unsafe { core::ptr::copy_nonoverlapping(bytes.as_ptr(), dest as *mut u8, bytes.len()); }
                sys::vm_unmap(dest, backing).ok()?;
                // DUPLICATE: a service line gives each run a copy of it.
                sys::dup(memory, rights::READ | rights::MAP | rights::TRANSFER | rights::DUPLICATE).ok()
            });
            let _ = sys::close(memory);
            result
        });
        let _ = sys::vm_unmap(at, size);
        return result.map(|memory| (memory, length));
    }
    None
}

/// A line's arguments: `@NAME=HANDLE` passes the next free end of channel NAME, or else a duplicate of init's
/// own handle NAME (`module/...`, `display`), or for `@/PATH=HANDLE` a file on the root as memory, whose bytes
/// mustn't be changed in place. `@!NAME=HANDLE` instead consumes one bootstrap handle, removing all raw aliases
/// before sending; it cannot be routed again, including after a failed launch. It does not use named channels.
/// Each is named HANDLE in the child's bootstrap. `%KEY=VALUE` passes a value, and
/// `%KEY=$NAME` init's own value NAME (the kernel's `display-width` and so on); the rest are arguments.
fn take_ends(b: &mut Bootstrap, channels: &mut Channels, words: &[&str]) -> Args {
    let mut args = Args::default();
    for a in words {
        if *a == "%pci=none" { continue; }
        if let Some((k, v)) = a.strip_prefix('%').and_then(|kv| kv.split_once('=')) {
            let v = match v.strip_prefix('$') {
                Some(name) => match b.value(name) {
                    Some(v) => v,
                    None => {
                        println!("init.conf: no value {name}");
                        continue;
                    }
                },
                None => v,
            };
            args.values.push((alloc::string::String::from(k), alloc::string::String::from(v)));
        } else if let Some((source, name)) = a.strip_prefix("@!").and_then(|r| r.split_once('=')) {
            let name = alloc::string::String::from(name);
            args.handles.reserve(1);
            args.moves.get_mut().reserve(1);
            match routing::take_bootstrap(b, source) {
                Some(owner) => {
                    let handle = owner.as_handle().as_raw();
                    args.moves.get_mut().push(owner);
                    args.handles.push((name, handle));
                },
                None => println!("init.conf: no unambiguous bootstrap handle {source} to transfer"),
            }
        } else if let Some((chan, name)) = a.strip_prefix('@').and_then(|r| r.split_once('=')) {
            if chan == "system-telemetry" {
                if let Some(system) = b.handle("resource/system")
                    && let Ok(sub) = sys::raw(dross_abi::sys::RESOURCE_SUB, [
                        system.0 as u64, dross_abi::telemetry::SYSTEM_SLOT, 1, 0, 0, 0,
                    ])
                {
                    let sub = Handle(sub as u32);
                    let read = sys::dup(sub, rights::READ | rights::DUPLICATE | rights::TRANSFER);
                    let _ = sys::close(sub);
                    if let Ok(read) = read {
                        args.handles.push((name.into(), read));
                    }
                }
                continue;
            }
            if chan == "boot-log" {
                // Service templates retain a duplicable copy across launches.
                // Duplication never grants write access to the System object.
                if let Some(log) = b.handle("resource/system")
                    .and_then(|h| sys::dup(h, rights::READ | rights::DUPLICATE | rights::TRANSFER).ok())
                {
                    args.handles.push((name.into(), log));
                }
                continue;
            }
            if (chan, name) == ("acpi-vfct", "vfct") {
                match acpi_vfct(b) {
                    Some((memory, length)) => {
                        args.handles.push(("vfct".into(), memory));
                        args.values.push(("vfct-size".into(), alloc::format!("{length}")));
                    },
                    None => println!("init.conf: exact VFCT capability unavailable"),
                }
                continue;
            }
            if (chan,name)==("acpi","firmware") {
                for (name,h) in b.handles.iter().filter(|(n,_)|n.starts_with("acpi/")) {
                    if let Ok(h)=sys::dup(*h,rights::ALL) {args.handles.push((name.clone(),h));}
                }
                for (name,value) in b.values.iter().filter(|(n,_)|n.starts_with("acpi-range/") || n.starts_with("acpi-map/") || n.starts_with("acpi-region/") || n=="rsdp") {
                    args.values.push((name.clone(),value.clone()));
                }
                continue;
            }
            // A trusted client may reconnect to a service through a retained
            // endpoint; init keeps its reference across the client's lifetime.
            let (chan,retain)=chan.strip_prefix('+').map_or((chan,false),|n|(n,true));
            let end = if chan.starts_with('/') {
                native_file(chan).map(|image| image.memory.into_raw())
            } else {
                let end = channels.iter_mut().find(|(n, _)| *n == chan).and_then(|(_, ends)| {
                    if retain { ends.last().and_then(|h| sys::dup(*h, rights::ALL).ok()) } else { ends.pop() }
                });
                end.or_else(|| b.handle(chan).and_then(|h| sys::dup(h, rights::ALL).ok()))
            };
            match end {
                Some(h) => args.handles.push((alloc::string::String::from(name), h)),
                None => println!("init.conf: no free end of channel {chan} and no handle of that name"),
            }
        } else {
            args.argv.push(alloc::string::String::from(*a));
        }
    }
    args
}

fn start_broker(b: &mut Bootstrap, channels: &mut Channels, words: &[&str]) -> bool {
    use dross_rt::owned::OwnedHandle;
    use dross_rt::protocol::{bootstrap::Builder as Seed, directory, schema};
    let Some(image) = b.handle("module/serviced") else {
        println!("init.conf: broker: no module serviced");
        return false;
    };
    let args = take_ends(b, channels, words);
    if !terminal_observed::before_special("serviced") { return false; }
    for (name, handle) in &args.handles {
        terminal_observed::note_special_grant("serviced", name, *handle);
    }
    let mut seed = Seed::new();
    for (name, handle) in &args.handles {
        let handle = args.own(*handle);
        if seed.try_handle(name, schema::PROTOCOL_DIRECTORY, handle).is_err() {
            println!("init.conf: broker: bad name {name}");
            return false;
        }
    }
    for (name, value) in &args.values {
        let mut rules = alloc::vec::Vec::new();
        for rule in value.split(',') {
            let protocol = match rule.split_once(':') {
                Some((service, "network")) => Some((service, schema::PROTOCOL_NETWORK)),
                Some((service, "files")) => Some((service, schema::PROTOCOL_FILES)),
                Some((service, "power")) => Some((service, schema::PROTOCOL_POWER)),
                Some((service, "bluetooth")) => Some((service, schema::PROTOCOL_BLUETOOTH_CONTROL)),
                Some((service, "wifi")) => Some((service, schema::PROTOCOL_WIFI_CONTROL)),
                Some((service, "camera")) => Some((service, schema::PROTOCOL_CAMERA)),
                Some((service, "microphone")) => Some((service, schema::PROTOCOL_MICROPHONE)),
                Some((service, "location")) => Some((service, schema::PROTOCOL_LOCATION_CONTROL)),
                Some((service, "vibration")) => Some((service, schema::PROTOCOL_VIBRATION_CONTROL)),
                Some((service, "block")) => Some((service, schema::PROTOCOL_BLOCK)),
                Some((service, "survey")) => Some((service, schema::PROTOCOL_STORAGE_SURVEY)),
                Some((service, "seat-inject")) => Some((service, schema::PROTOCOL_SEAT_INJECT)),
                Some((service, "boot-slot")) => Some((service, schema::PROTOCOL_BOOT_SLOT)),
                Some((service, "resolver")) => Some((service, schema::PROTOCOL_RESOLVER)),
                Some((service, "settings")) => Some((service, schema::PROTOCOL_SETTINGS)),
                Some((service, "resources")) => Some((service, schema::PROTOCOL_RESOURCES)),
                Some((service, "telemetry")) => Some((service, schema::PROTOCOL_TELEMETRY)),
                Some((service, "audio")) => Some((service, schema::PROTOCOL_AUDIO)),
                _ => None,
            };
            let Some((service, protocol)) = protocol else {
                println!("init.conf: broker: bad rule {rule}");
                return false;
            };
            rules.push(directory::Rule { name: service.into(), protocol, rights: directory::ENDPOINT_RIGHTS });
        }
        let encoded = directory::encode_rules(&rules);
        if !encoded.is_ok_and(|encoded| seed.try_value(name, &encoded).is_ok()) {
            println!("init.conf: broker: bad rules {name}");
            return false;
        }
    }
    // Refused registrations come back to init (broker_registrations_ok), not just to the broker's log.
    let Ok((events, broker_events)) = sys::channel_create() else { return false };
    if seed.try_handle("events", schema::PROTOCOL_DIRECTORY, unsafe { OwnedHandle::from_raw(broker_events) }).is_err() {
        return false;
    }
    BROKER_EVENTS.with(|all| all.push(events));
    // The file server can be busy with a slow disk for seconds, and missing the deadline ends its registration.
    if seed.try_value("handoff-ms", &30_000u32.to_le_bytes()).is_err() {
        return false;
    }
    let started = (|| {
        let image = unsafe { OwnedHandle::from_raw(sys::dup(image, rights::READ).ok()?) }.try_into_memory().ok()?;
        let message = seed.build().ok()?;
        dross_rt::launch::spawn(image.as_handle(), "serviced", message, Default::default()).ok()
    })();
    if started.is_none() {
        println!("init.conf: broker didn't start");
    }
    // The process stays for the machine's life.
    started.map(|process| {
        terminal_observed::record("serviced", process.as_handle().as_raw());
        core::mem::forget(process)
    }).is_some()
}

/// A text module (init.conf) as a string.
fn read_module(h: Handle) -> alloc::string::String {
    let Ok(size) = sys::mem_size(h) else {
        return Default::default();
    };
    let Ok(at) = sys::vm_map(h, 0, size, 0, dross_abi::vm::READ) else {
        return Default::default();
    };
    // SAFETY: a read-only mapping of `size` bytes that stays.
    let bytes = unsafe { core::slice::from_raw_parts(at as *const u8, size as usize) };
    module_text(bytes)
}

fn module_text(bytes: &[u8]) -> alloc::string::String {
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    alloc::string::String::from_utf8_lossy(&bytes[..end]).into_owned()
}

/// Starts the Linux program `argv[0]` (a module) with a pcid connection, the line's handles and values in its
/// bootstrap message.
fn launch(b: &Bootstrap, args: &Args, pci: Option<Handle>) -> Option<Handle> {
    if !terminal::before_launch(args,pci) {return None;}
    let argv: alloc::vec::Vec<&str> = args.argv.iter().map(|s| s.as_str()).collect();
    let endpoint = b.handle("personality").or_else(|| {
        println!("{}: no Unix launch endpoint", argv.join(" "));
        None
    })?;
    let img = image(b, argv[0])?;
    let managed = args.values.iter().find(|(name, _)| name == "graphics-owner");
    if managed.is_some_and(|(_, name)| name != "trashcan"
        || !NATIVE_GRAPHICS.load(core::sync::atomic::Ordering::Relaxed)
        || !argv.contains(&graphics::MODEL_SERVER) || !argv.contains(&"serve")
        || args.handles.iter().any(|(name, _)| name == "control")) {
        println!("managed hosted graphics owner requires the SDK server and private native control");
        return None;
    }
    let private = if managed.is_some() { Some(sys::channel_create().ok()?) } else { None };
    let moved = !args.moves.borrow().is_empty();
    let mut seed = builder(args, pci);
    if let Some((_, child)) = private { seed = seed.handle("control", child); }
    let boot = match args.send(seed) {
        Ok(boot) => boot,
        Err(_) => {
            if let Some((parent, child)) = private { let _ = sys::close(parent); let _ = sys::close(child); }
            return None;
        }
    };
    let process = sys::spawn_linux_served(endpoint, img, &argv, &LINUX_ENV, Some(boot), None);
    match process {
        Ok(p) => {
            terminal_observed::record(&args.argv[0], p);
            if let Some((control, _)) = private {
                GRAPHICS.with(|owners| owners.push(("trashcan", p, control)));
                return sys::dup(p, rights::ALL).ok();
            }
            Some(p)
        },
        Err(e) => {
            if moved { let _ = sys::close(boot); }
            if let Some((control, _)) = private { let _ = sys::close(control); }
            println!("{}: {e:?}", argv.join(" "));
            None
        }
    }
}

/// The environment of a Unix program init starts.
pub const LINUX_ENV: [&str; 5] = ["DROSS_BOOTSTRAP=1", "RUST_BACKTRACE=0", "PATH=/bin:/sbin:/usr/bin:/usr/sbin", "HOME=/root", "TERM=xterm"];

/// A path is a file on the root; anything else a boot module.
fn image(b: &Bootstrap, program: &str) -> Option<Handle> {
    if program.starts_with('/') {
        return from_file(program);
    }
    let image = b.handle(&alloc::format!("module/{program}"));
    if image.is_none() {
        println!("init.conf: no module {program}");
    }
    image
}

/// Starts a native program with explicit handles/values and an optional pcid connection.
fn launch_native(b: &Bootstrap, args: &Args, pci: Option<Handle>) -> Option<Handle> {
    if !terminal::before_launch(args,pci) {return None;}
    let program = &args.argv[0];
    let file = if program.starts_with('/') { Some(native_file(program)?) } else { None };
    let img = match &file {
        Some(image) => image.memory.as_handle().as_raw(),
        None => image(b, program)?,
    };
    let gpu_serve = args.argv[0] == "gpud" && (args.argv.iter().skip(1).any(|arg| arg == "serve") || args.values.iter().any(|(name, value)| name == "arg" && value == "serve"));
    if gpu_serve && !args.handles.iter().any(|(name, _)| name == "vfct") {
        println!("native gpud requires the live platform VFCT grant");
        return None;
    }
    let cpu=args.values.iter().find(|(name,_)|name=="cpu").and_then(|(_,v)|v.parse::<u64>().ok()).unwrap_or(u64::MAX);
    // Preserve joined legacy arguments alongside the SDK program/arg entries.
    let mut boot = builder(args, pci).value("boot-epoch", b.value("boot-epoch").unwrap_or("0"));
    if args.argv[0]=="powerd" && terminal::restart_enabled() {
        if args.handles.iter().any(|(name,_)|name=="supervisor") {return None;}
        boot=boot.handle("supervisor",terminal::power_endpoint("powerd")?);
    }
    if terminal_observed::active() && matches!(args.argv[0].as_str(),"powerd"|"apple-agxd") {
        let name=if args.argv[0]=="powerd"{"retained-supervisor"}else{"terminal-retained"};
        if args.handles.iter().any(|(n,_)|n==name) { return None; }
        let endpoint=terminal_observed::endpoint(&args.argv[0])?;
        terminal_observed::note_special_grant(&args.argv[0], name, endpoint);
        boot=boot.handle(name,endpoint);
    }
    if terminal_retained::active() && matches!(args.argv[0].as_str(),"powerd"|"apple-agxd") {
        let name=if args.argv[0]=="powerd"{"retained-supervisor"}else{"terminal-retained"};
        if args.handles.iter().any(|(n,_)|n==name){return None;}
        boot=boot.handle(name,terminal_retained::endpoint(&args.argv[0])?);
    }
    if !args.values.iter().any(|(name, _)| name == "program") {
        boot = boot.value("program", &args.argv[0]);
    }
    if !args.values.iter().any(|(name, _)| name == "arg") {
        for arg in &args.argv[1..] { boot = boot.value("arg", arg); }
    }
    if args.argv.len() > 1 {
        boot = boot.value("args", &args.argv[1..].join(" "));
    }
    let name = args.argv[0].rsplit('/').next().unwrap_or(&args.argv[0]);
    let retained_agx = graphics::resolved_agx_serve(&args.argv[0],
        args.values.iter().map(|(key, value)| (key.as_str(), value.as_str())));
    let owner = if !NATIVE_GRAPHICS.load(core::sync::atomic::Ordering::Relaxed) { None } else { match name {
        "gpud" if gpu_serve && !args.handles.iter().any(|(name, _)| name == "supervisor") => Some(("gpud", "supervisor")),
        "oscar-launcher" if !args.handles.iter().any(|(name, _)| name == "control") => Some(("oscar-launcher", "control")),
        "oscar-session" => Some(("oscar-session", "shutdown")),
        _ => None,
    }};
    let private = owner.map(|(_, name)| {
        let (parent, child) = sys::channel_create().expect("graphics owner control");
        boot = core::mem::take(&mut boot).handle(name, child);
        parent
    });
    let spawned = match args.send(boot) {
        Ok(channel) => {
            let process = spawn_native(img, name, channel, cpu);
            if process.is_err() { let _ = sys::close(channel); }
            process
        },
        Err(error) => Err(error),
    };
    match spawned {
        Ok(process) => {
            terminal::record(&args.argv[0],process);
            if retained_agx {
                // Zero is deliberately no stop endpoint, not a fake control.
                // drain_graphics refuses this record before using any endpoint.
                // The duplicate may exit0/be reaped; init retains the original.
                GRAPHICS.with(|owners| owners.push((graphics::RETAINED_AGX, process, Handle(0))));
                println!("graphics owner: apple-agxd serving without stop proof; Process custody retained");
                return sys::dup(process, rights::ALL).ok();
            }
            if let Some((owner, _)) = owner {
                let control = private.expect("owner control");
                if owner == "gpud" {
                    let mut ready = [0u8; 8];
                    if sys::channel_read(control, &mut ready, &mut [], sys::after_ms(45_000)) != Ok((8, 0)) || i64::from_le_bytes(ready) != 0 {
                        println!("native gpud did not acknowledge serving; custody retained");
                        let wait = sys::notify_create().expect("retained driver epoch");
                        loop { let _ = sys::notify_wait(wait, dross_rt::FOREVER); }
                    }
                }
                GRAPHICS.with(|owners| owners.push((owner, process, control)));
                // init retains its Process authority until checked shutdown.
                return sys::dup(process, rights::ALL).ok();
            }
            Some(process)
        },
        Err(e) => {
            if let Some(control) = private { let _ = sys::close(control); }
            println!("{}: {e:?}", args.argv.join(" "));
            None
        }
    }
}

fn builder(args: &Args, pci: Option<Handle>) -> Builder {
    let mut bb = Builder::default();
    if let Some(pci) = pci {
        if args.argv.first().is_some_and(|name| name == "unix-netd") {
            // The network service receives a port from the NIC driver, not PCI access.
            let _ = sys::close(pci);
        } else {
            bb = bb.handle("pci", pci);
        }
    }
    for (name, h) in &args.handles {
        bb = bb.handle(name, *h);
    }
    for (k, v) in &args.values {
        bb = bb.value(k, v);
    }
    bb
}
