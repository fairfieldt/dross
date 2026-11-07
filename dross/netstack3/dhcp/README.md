# DHCPv4 client

A state machine for RFC 2131: Ethernet frames and time go in, frames and lease changes
come out. It has no system calls, so it runs against a fake server in host tests.
`netd/src/address.rs` runs it for as long as the service does, and applies leases with
`Engine::set_ipv4`. A renewal that changes nothing leaves connections alone.

- Renewing is unicast to whoever acknowledged the lease; rebinding is broadcast, from T1
  and T2 as the server sets them, or 0.5 and 0.875 of the lease.
- Expiry, a NAK or an acknowledgement for another address gives the address up at once.
- A new address gets an ARP probe for 1 s. If it's taken, the client declines and waits 10 s.
- A link coming back checks the lease with INIT-REBOOT. No answer keeps it until it ends.

DNS servers from the lease aren't used: `dns-server` is still configured explicitly.

```
cargo test --offline -p oscar-dhcp
```
