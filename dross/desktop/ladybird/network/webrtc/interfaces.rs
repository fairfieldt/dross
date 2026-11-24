//! Enumerate only links exposed by the delegated network service.
use crate::ifaces::{Interface, Kind, NextHop};
use std::{
    io,
    net::{Ipv4Addr, SocketAddr},
};
pub fn ifaces() -> io::Result<Vec<Interface>> {
    let links = dross_host::network_links(dross_rt::deadline::Deadline::from_now(
        dross_rt::deadline::Duration::from_secs(5),
    ))
    .map_err(|error| io::Error::other(format!("native network links: {error:?}")))?;
    let mut interfaces = Vec::new();
    for link in links.into_iter().flatten() {
        let Some(address) = link.address.filter(|_| link.up) else {
            continue;
        };
        let mask = if link.prefix == 0 {
            0
        } else {
            u32::MAX << (32 - link.prefix)
        };
        let address = Ipv4Addr::from(address);
        let broadcast = Ipv4Addr::from(u32::from(address) | !mask);
        interfaces.push(Interface {
            name: if link.wired {
                "ethernet".into()
            } else {
                "wifi".into()
            },
            kind: Kind::Ipv4,
            addr: Some(SocketAddr::from((address, 0))),
            mask: Some(SocketAddr::from((Ipv4Addr::from(mask), 0))),
            hop: Some(NextHop::Broadcast(SocketAddr::from((broadcast, 0)))),
        });
    }
    Ok(interfaces)
}
