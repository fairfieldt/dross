// SPDX-License-Identifier: GPL-2.0-or-later
//! Private init seal for the first RAM-only SMC restart. No existing graphics
//! or filesystem stop path is silently promoted to whole-system quiescence.
use super::Args;
use dross_rt::{Handle, bootstrap::Bootstrap, sys};
use powerd::supervisor::{Environment, Inventory, Role, Service};
static OWNER: dross_rt::Lock<Option<Owner>> = dross_rt::Lock::new(None);
struct Owner {
    service: Service,
    client: Option<Handle>,
}
pub fn initialize(b: &Bootstrap, conf: &str) {
    let apple = b.value_u64("apple-smc-chip") == Some(0x8112)
        && b.value("apple-smc-board") == Some("apple,j413");
    // Capability wiring, not a user option: old boots lacking this private end
    // keep their exact existing behavior, including the Deck/x86 path.
    let requested = conf.lines().any(|l| {
        let mut w = l.split_whitespace();
        w.next() == Some("native")
            && w.next() == Some("powerd")
            && w.any(|a| {
                a.strip_prefix('@')
                    .and_then(|s| s.split_once('='))
                    .is_some_and(|(_, n)| n == "smc-restart")
            })
    });
    if !apple || !requested {
        return;
    }
    let environment = Environment {
        apple_j413: apple,
        unixd: b.handle("module/unixd").is_some(),
        automatic_pcid: b.handle("module/pcid").is_some() && b.value_u64("ecam").is_some(),
        selftest_or_tests: b.handle("module/selftest").is_some()
            || b.handles.iter().any(|(n, _)| n.starts_with("module/test-")),
    };
    let (server, client) = sys::channel_create().expect("private terminal inventory");
    OWNER.with(|owner| {
        *owner = Some(Owner {
            service: Service::new(server, Inventory::inspect(conf, environment))
                .expect("private inventory channel"),
            client: Some(client),
        })
    });
}
pub fn restart_enabled() -> bool {
    OWNER.with(|o| o.is_some())
}
pub fn enabled() -> bool {
    restart_enabled() || super::terminal_retained::committed() || super::terminal_observed::active()
}
pub fn before_launch(args: &Args, pci: Option<Handle>) -> bool {
    if super::terminal_observed::active() {
        return super::terminal_observed::before_launch(args, pci);
    }
    if !super::terminal_retained::before_launch(args, pci) {
        return false;
    }
    OWNER.with(|owner| {
        owner.as_mut().is_none_or(|o| {
            o.service.inventory().launch(
                &args.argv[0],
                args.handles.iter().map(|(n, _)| n.as_str()),
                args.values.iter().map(|(n, v)| (n.as_str(), v.as_str())),
                pci.is_some(),
            )
        })
    })
}
pub fn power_endpoint(program: &str) -> Option<Handle> {
    OWNER.with(|o| {
        if program == "powerd" {
            o.as_mut()?.client.take()
        } else {
            None
        }
    })
}
pub fn record(program: &str, process: Handle) {
    if super::terminal_observed::active() {
        super::terminal_observed::record(program, process);
        return;
    }
    super::terminal_retained::record(program, process);
    OWNER.with(|owner| {
        let (Some(owner), Some(role)) = (owner.as_mut(), Role::program(program)) else {
            return;
        };
        // Original Process authority remains in init even if the ordinary
        // startup/check path later closes its own copy. Exit0 is not stop proof.
        owner.service.record(role, process);
    });
}
pub fn startup_finished(ok: bool) {
    if super::terminal_observed::active() {
        super::terminal_observed::startup_finished(ok);
        return;
    }
    super::terminal_retained::startup_finished(ok);
    OWNER.with(|o| {
        if let Some(o) = o {
            o.service.inventory().startup_finished(ok);
            sys::log(if ok {
                "init: terminal startup ready"
            } else {
                "init: terminal startup failed"
            });
        }
    });
}
pub fn step() {
    OWNER.with(|owner| {
        let Some(owner) = owner else {
            return;
        };
        owner.service.step();
    });
}
pub fn retain() -> ! {
    sys::log("init: terminal authority active; unchecked exit refused; custody retained");
    loop {
        dross_rt::thread::sleep(dross_rt::deadline::Duration::from_secs(1));
    }
}
