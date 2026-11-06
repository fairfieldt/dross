//! GEM/OETH driver -> userspace DHCP/bridge -> Netstack3 -> isolated TCP client.
#![no_std]
#![no_main]
extern crate alloc;
mod transport;
use alloc::{format, string::String};
use dross_abi::{rights, vm};
use dross_rt::{
    Error, Handle,
    bootstrap::{self, Bootstrap, Builder},
    deadline::Duration,
    println, sys, thread,
};
use transport::{Address, Bridge};
const DRIVER: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/DROSS_RV_ETHERNET_DRIVER"));
const NETD: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/DROSS_RV_NETD"));
const CLIENT: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/DROSS_RV_NET_CLIENT"));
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

fn ipv4(ip: [u8; 4]) -> String {
    format!("{}.{}.{}.{}", ip[0], ip[1], ip[2], ip[3])
}
fn wait_process(process: Handle, bridge: &mut Bridge, millis: u64) -> Result<i64, Error> {
    let end = sys::after_ms(millis);
    loop {
        match sys::process_wait(process, 0) {
            Ok(code) => return Ok(code),
            Err(Error::TimedOut | Error::ShouldWait) => {}
            Err(e) => return Err(e),
        }
        if sys::clock() >= end {
            return Err(Error::TimedOut);
        }
        if let Err(error) = bridge.poll() {
            return match sys::process_wait(process, sys::after_ms(50)) {
                Ok(code) => Ok(code),
                Err(_) => Err(error),
            };
        }
        thread::sleep(Duration::from_millis(1));
    }
}
fn main(channel: Handle) -> i32 {
    let (boot, system) = rv_net::native::read_bootstrap(channel).expect("stack bootstrap");
    let system = system
        .or_else(|| boot.handle("system"))
        .expect("supervisor System authority");
    let peer = setting(&boot, "peer-ipv4").expect("peer-ipv4 config");
    let port = setting(&boot, "peer-port").expect("peer-port config");
    let driver_image = image(DRIVER);
    let netd_image = image(NETD);
    let client_image = image(CLIENT);
    let account = sys::account_create(system, 256 << 20).expect("network account");
    let (ethernet, driver_endpoint) = sys::channel_create().unwrap();
    let run_ms = setting(&boot, "run-ms").unwrap_or("90000");
    assert!((1000..=90000).contains(&run_ms.parse::<u64>().expect("run-ms")));
    let mut driver_boot = Builder::default()
        .handle("ethernet", driver_endpoint)
        .value("run-ms", run_ms);
    for name in ["resource/gem", "resource/gem-mgmt", "resource/gem-dma"] {
        let cap = boot.handle(name).expect("device grant");
        driver_boot = driver_boot.handle(
            name,
            sys::dup(cap, rights::READ | rights::WRITE | rights::TRANSFER)
                .expect("narrow device grant"),
        );
    }
    for key in ["gem", "gem-mgmt", "gem-pclk-hz", "gem-dma-coherent"] {
        driver_boot = driver_boot.value(key, value(&boot, key));
    }
    if let Some(mac) = boot.value("mac") {
        driver_boot = driver_boot.value("mac", mac);
    }
    let driver = bootstrap::spawn_in(account, driver_image, "rv-net", driver_boot, u64::MAX)
        .expect("GEM process");
    sys::close(driver_image).unwrap();
    let configured = (|| -> Result<_, Error> {
        let mut info = transport::info(ethernet)?;
        let mut address = if let Some(ip) = setting(&boot, "ip") {
            Address {
                ip: rv_net::diagnostic::parse_ipv4(ip).ok_or(Error::InvalidArgs)?,
                prefix: setting(&boot, "prefix")
                    .expect("static prefix")
                    .parse::<u8>()
                    .map_err(|_| Error::InvalidArgs)?,
                gateway: None,
            }
        } else {
            transport::lease(ethernet, &mut info)?
        };
        if address.prefix > 32 {
            return Err(Error::InvalidArgs);
        }
        if let Some(gateway) = setting(&boot, "gateway") {
            address.gateway =
                Some(rv_net::diagnostic::parse_ipv4(gateway).ok_or(Error::InvalidArgs)?);
        }
        Ok((info, address))
    })();
    let (info, address) = match configured {
        Ok(v) => v,
        Err(error) => {
            sys::close(ethernet).unwrap();
            sys::close(netd_image).unwrap();
            sys::close(client_image).unwrap();
            let stopped = sys::process_wait(driver, sys::after_ms(5000));
            sys::close(driver).unwrap();
            let stats = sys::account_info(account).unwrap();
            sys::close(account).unwrap();
            println!("rv-net-stack: address setup {error:?}; driver={stopped:?} account={stats:?}");
            sys::system_exit(system, 1)
        }
    };
    let (bridge_endpoint, netd_endpoint) = sys::channel_create().unwrap();
    let (factory, netd_factory) = sys::channel_create().unwrap();
    let (ready, netd_ready) = sys::channel_create().unwrap();
    let mut bridge = Bridge::new(ethernet, bridge_endpoint, info);
    let local = ipv4(address.ip);
    let prefix = format!("{}", address.prefix);
    let gateway = address.gateway.map(ipv4);
    let mut netd_boot = Builder::default()
        .handle("ethernet", netd_endpoint)
        .handle("ready", netd_ready)
        .handle("native/connect", netd_factory)
        .value("ip", &local)
        .value("prefix", &prefix);
    if let Some(gateway) = &gateway {
        netd_boot = netd_boot.value("gateway", gateway);
    }
    let netd = bootstrap::spawn_in(account, netd_image, "unix-netd", netd_boot, u64::MAX)
        .expect("network service");
    sys::close(netd_image).unwrap();
    let end = sys::after_ms(15000);
    let mut bytes = [0; 16];
    let up = loop {
        if bridge.poll().is_err() {
            break false;
        }
        match sys::channel_read(ready, &mut bytes, &mut [], 0) {
            Ok((5, 0)) => break &bytes[..5] == b"ready",
            Ok(_) => break false,
            Err(Error::ShouldWait | Error::TimedOut) => {}
            Err(_) => break false,
        }
        if sys::clock() >= end {
            break false;
        }
        thread::sleep(Duration::from_millis(1));
    };
    sys::close(ready).unwrap();
    let client_result = if up {
        let child = bootstrap::spawn_in(
            account,
            client_image,
            "rv-net-client",
            Builder::default()
                .handle("network", factory)
                .value("peer-ipv4", peer)
                .value("peer-port", port),
            u64::MAX,
        )
        .expect("Network client");
        let result = wait_process(child, &mut bridge, 25000);
        sys::close(child).unwrap();
        result
    } else {
        sys::close(factory).unwrap();
        Err(Error::TimedOut)
    };
    sys::close(client_image).unwrap();
    let service_result = wait_process(netd, &mut bridge, 5000);
    sys::close(netd).unwrap();
    drop(bridge);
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
