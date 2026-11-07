//! GEM/OETH driver -> Netstack3, which keeps the address -> isolated TCP client.
#![no_std]
#![no_main]
extern crate alloc;
use dross_abi::{rights, vm};
use dross_rt::{
    Error, Handle,
    bootstrap::{self, Bootstrap, Builder},
    println, sys,
};
const DRIVER: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/DROSS_RV_ETHERNET_DRIVER"));
const NETD: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/DROSS_RV_NETD"));
const CLIENT: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/DROSS_RV_NET_CLIENT"));
/// What the client runs, all optional.
const CLIENT_KEYS: [&str; 6] = [
    "peer-ipv4",
    "peer-ipv6",
    "peer-ipv6-link",
    "transfer",
    "transfer-s",
    "transfer-ipv6",
];
dross_rt::main!(main);
fn image(bytes: &[u8]) -> Handle {
    let len = (bytes.len() as u64 + 4095) & !4095;
    let mem = sys::mem_create(len, 0).expect("module memory");
    let at = sys::vm_map(mem, 0, len, 0, vm::READ | vm::WRITE).expect("module map");
    unsafe {
        core::ptr::copy_nonoverlapping(bytes.as_ptr(), at as *mut u8, bytes.len());
    }
    sys::vm_unmap(at, len).unwrap();
    mem
}
fn value<'a>(boot: &'a Bootstrap, key: &str) -> &'a str {
    boot.value(key).unwrap_or_else(|| panic!("missing {key}"))
}
fn setting<'a>(boot: &'a Bootstrap, key: &str) -> Option<&'a str> {
    boot.value(key).or_else(|| {
        include_str!(concat!(env!("OUT_DIR"), "/DROSS_RV_NET_CONFIG"))
            .lines()
            .filter_map(|line| line.trim().split_once(' '))
            .find_map(|(k, v)| (k == key).then_some(v))
    })
}

/// Waits for `child`, saying what each process has used of a hart and what the account holds, every 10 s.
fn watch(child: Handle, processes: [Handle; 3], account: Handle, millis: u64) -> Result<i64, Error> {
    let end = sys::after_ms(millis);
    let cpu = |p: Handle| sys::process_info(p).map_or(0, |i| i.cpu_ns);
    let mut before = processes.map(cpu);
    let mut since = sys::clock();
    loop {
        match sys::process_wait(child, sys::after_ms(10000).min(end)) {
            Err(Error::TimedOut | Error::ShouldWait) if sys::clock() < end => {}
            result => return result,
        }
        let now = processes.map(cpu);
        let took = sys::clock().saturating_sub(since).max(1);
        let share = |at: usize| now[at].saturating_sub(before[at]) * 100 / took;
        println!(
            "rv-net-stack: cpu driver={}% netd={}% client={}% account={:?}",
            share(0),
            share(1),
            share(2),
            sys::account_info(account)
        );
        before = now;
        since = sys::clock();
    }
}
fn main(channel: Handle) -> i32 {
    let (boot, system) = rv_net::native::read_bootstrap(channel).expect("stack bootstrap");
    let system = system
        .or_else(|| boot.handle("system"))
        .expect("supervisor System authority");
    let port = setting(&boot, "peer-port").expect("peer-port config");
    let driver_image = image(DRIVER);
    let netd_image = image(NETD);
    let client_image = image(CLIENT);
    let account = sys::account_create(system, 256 << 20).expect("network account");
    let (ethernet, driver_endpoint) = sys::channel_create().unwrap();
    let run_ms = setting(&boot, "run-ms").unwrap_or("90000");
    let run_limit = run_ms.parse::<u64>().expect("run-ms");
    assert!((1000..=900_000).contains(&run_limit));
    let mut driver_boot = Builder::default()
        .handle("ethernet", driver_endpoint)
        .value("run-ms", run_ms);
    for name in ["resource/gem", "resource/gem-mgmt", "resource/gem-dma", "resource/gem-irq"] {
        let cap = boot.handle(name).expect("device grant");
        driver_boot = driver_boot.handle(
            name,
            sys::dup(cap, rights::READ | rights::WRITE | rights::TRANSFER)
                .expect("narrow device grant"),
        );
    }
    for key in ["gem", "gem-mgmt", "gem-pclk-hz", "gem-dma-coherent", "gem-irq"] {
        driver_boot = driver_boot.value(key, value(&boot, key));
    }
    if let Some(mac) = boot.value("mac") {
        driver_boot = driver_boot.value("mac", mac);
    }
    let driver = bootstrap::spawn_in(account, driver_image, "rv-net", driver_boot, u64::MAX)
        .expect("GEM process");
    sys::close(driver_image).unwrap();
    let (factory, netd_factory) = sys::channel_create().unwrap();
    let (ready, netd_ready) = sys::channel_create().unwrap();
    let mut netd_boot = Builder::default()
        .handle("ethernet", ethernet)
        .handle("ready", netd_ready)
        .handle("native/connect", netd_factory);
    match (setting(&boot, "ip"), setting(&boot, "prefix")) {
        (Some(ip), Some(prefix)) => netd_boot = netd_boot.value("ip", ip).value("prefix", prefix),
        _ => netd_boot = netd_boot.value("dhcp", "1"),
    }
    for key in ["gateway", "gateway6", "dhcp-renew-s"] {
        if let Some(v) = setting(&boot, key) {
            netd_boot = netd_boot.value(key, v);
        }
    }
    let netd = bootstrap::spawn_in(account, netd_image, "unix-netd", netd_boot, u64::MAX)
        .expect("network service");
    sys::close(netd_image).unwrap();
    let mut bytes = [0; 16];
    let up = matches!(
        sys::channel_read(ready, &mut bytes, &mut [], sys::after_ms(25000)),
        Ok((5, 0)) if &bytes[..5] == b"ready"
    );
    sys::close(ready).unwrap();
    let client_result = if up {
        let mut client_boot = Builder::default()
            .handle("network", factory)
            .value("peer-port", port);
        for key in CLIENT_KEYS {
            if let Some(v) = setting(&boot, key) {
                client_boot = client_boot.value(key, v);
            }
        }
        let child = bootstrap::spawn_in(account, client_image, "rv-net-client", client_boot, u64::MAX)
            .expect("Network client");
        let result = watch(child, [driver, netd, child], account, run_limit.saturating_sub(5000));
        sys::close(child).unwrap();
        result
    } else {
        sys::close(factory).unwrap();
        Err(Error::TimedOut)
    };
    sys::close(client_image).unwrap();
    let service_result = sys::process_wait(netd, sys::after_ms(5000));
    sys::close(netd).unwrap();
    let driver_result = sys::process_wait(driver, sys::after_ms(5000));
    sys::close(driver).unwrap();
    let stats = sys::account_info(account).unwrap();
    sys::close(account).unwrap();
    let ok = client_result == Ok(0)
        && service_result == Ok(0)
        && driver_result == Ok(0)
        && stats[0] == 0;
    if ok {
        println!(
            "rv-net-stack: physical GEM, OETH, Netstack3, external TCP client and account/DMA reclamation PASS"
        );
    } else {
        println!(
            "rv-net-stack: client={client_result:?} netd={service_result:?} driver={driver_result:?} account={stats:?}"
        );
    }
    sys::system_exit(system, u64::from(!ok))
}
