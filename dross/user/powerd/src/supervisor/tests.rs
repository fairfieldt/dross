extern crate std;
use super::*;
const CONF: &str = "channel gpio\nchannel state\nchannel reset\nnative apple-smc @m=mailbox @s=sram @gpio=gpio @state=power @reset=restart @r=ready\nnative powerd @state=smc @reset=smc-restart @ctl=transition\nwait ready 1000\nnative power-restartcheck @ctl=control\n";
fn environment() -> Environment {
    Environment {
        apple_j413: true,
        unixd: false,
        automatic_pcid: false,
        selftest_or_tests: false,
    }
}
fn launch(i: &mut Inventory) {
    assert!(i.launch(
        "apple-smc",
        ["mailbox", "sram", "gpio", "power", "restart", "ready"].into_iter(),
        [("chip", "33042"), ("board", "apple,j413")].into_iter(),
        false
    ));
    assert!(i.launch(
        "powerd",
        ["smc", "transition", "smc-restart"].into_iter(),
        [].into_iter(),
        false
    ));
    assert!(i.launch(
        "power-restartcheck",
        ["control"].into_iter(),
        [].into_iter(),
        false
    ));
}
#[test]
fn complete_resolved_ram_graph_seals_once_and_closes_admission() {
    let mut i = Inventory::inspect(CONF, environment());
    assert_eq!(i.blocker(), None);
    launch(&mut i);
    i.startup_finished(true);
    assert_eq!(i.seal(), Ok(()));
    assert!(i.seal().is_err());
    assert!(!i.launch("apple-smc", [].into_iter(), [].into_iter(), false));
}
#[test]
fn filesystem_and_automatic_owners_cannot_be_waived_by_config() {
    for e in [
        Environment {
            unixd: true,
            ..environment()
        },
        Environment {
            automatic_pcid: true,
            ..environment()
        },
        Environment {
            selftest_or_tests: true,
            ..environment()
        },
        Environment {
            apple_j413: false,
            ..environment()
        },
    ] {
        let mut i = Inventory::inspect(CONF, e);
        launch(&mut i);
        i.startup_finished(true);
        assert!(i.seal().is_err());
    }
}
#[test]
fn current_desktop_and_every_dynamic_entry_stay_unsupported() {
    for extra in [
        "root root ready",
        "mount data /data",
        "native apple-agxd %mode=serve",
        "native apple-usbd",
        "native apple-audio",
        "native apple-pcie-link",
        "native apple-mtp",
        "native apple-pmgr",
        "start /bin/sh",
        "include /config",
        "broker",
        "check test 0",
        "native-check test 0",
        "reboot",
        "physical x 0 4096",
        "netservice x",
        "native /path/powerd",
        "native powerd serve",
        "native powerd",
        "channel duplicate 2",
    ] {
        let conf = std::format!("{CONF}{extra}\n");
        let mut i = Inventory::inspect(&conf, environment());
        launch(&mut i);
        i.startup_finished(true);
        assert!(i.seal().is_err(), "{extra}");
    }
}
#[test]
fn startup_missing_owner_duplicate_or_extra_authority_cannot_seal() {
    let mut i = Inventory::inspect(CONF, environment());
    launch(&mut i);
    i.startup_finished(false);
    assert_eq!(i.seal(), Err(Blocker::Startup));
    let mut i = Inventory::inspect(CONF, environment());
    i.startup_finished(true);
    assert_eq!(i.seal(), Err(Blocker::Missing));
    for (program, handles, values, pci) in [
        (
            "powerd",
            std::vec!["smc", "transition", "smc-restart", "supervisor"],
            std::vec![],
            false,
        ),
        (
            "power-restartcheck",
            std::vec!["control", "resource/system"],
            std::vec![],
            false,
        ),
        (
            "power-restartcheck",
            std::vec!["control"],
            std::vec![("waive", "1")],
            false,
        ),
        (
            "power-restartcheck",
            std::vec!["control"],
            std::vec![("qualification-mode", "no-request-control")],
            false,
        ),
        (
            "powerd",
            std::vec!["smc", "transition", "smc-restart"],
            std::vec![],
            true,
        ),
    ] {
        let mut i = Inventory::inspect(CONF, environment());
        let requester_value = program == "power-restartcheck" && !values.is_empty();
        i.launch(program, handles.into_iter(), values.into_iter(), pci);
        if requester_value { assert_eq!(i.blocker(), Some(Blocker::Authority)); }
        i.startup_finished(true);
        assert!(i.seal().is_err());
    }
}
