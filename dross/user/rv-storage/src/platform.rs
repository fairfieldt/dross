//! Kernel-launched RV64 probes receive a fixed binary bootstrap before the named
//! platform message. Supervised services receive just the named message.
extern crate alloc;
use alloc::{string::String, vec, vec::Vec};
use dross_rt::{bootstrap::Bootstrap, sys, Error, Handle};

pub fn read(channel: Handle) -> Result<(Bootstrap, Option<Handle>), Error> {
    let (boot, system, uart) = read_with_uart(channel)?;
    if let Some(uart) = uart { let _ = sys::close(uart.physical); let _ = sys::close(uart.irq); }
    Ok((boot, system))
}
/// The console UART's descriptor from the binary bootstrap, for a probe that reads it.
pub struct Uart { pub base: u64, pub physical: Handle, pub irq: Handle }
pub fn read_with_uart(channel: Handle) -> Result<(Bootstrap, Option<Handle>, Option<Uart>), Error> {
    let mut bytes = vec![0; dross_abi::MSG_BYTES];
    let mut handles = [Handle(0); dross_abi::MSG_HANDLES];
    let (n, nh) = sys::channel_read(channel, &mut bytes, &mut handles, sys::after_ms(3000))?;
    if n == 16 && nh == 4 && bytes[..n].contains(&0) {
        let system = handles[1];
        let _ = sys::close(handles[0]);
        let uart = Uart { base: u64::from_le_bytes(bytes[..8].try_into().unwrap()), physical: handles[2], irq: handles[3] };
        match Bootstrap::read(channel) {
            Ok(boot) => Ok((boot, Some(system), Some(uart))),
            Err(e) => { for h in [system, uart.physical, uart.irq] { let _ = sys::close(h); } Err(e) },
        }
    } else {
        let text = core::str::from_utf8(&bytes[..n]).map_err(|_| Error::InvalidArgs);
        let result = text.and_then(|text| {
            let mut boot = Bootstrap { handles: Vec::new(), values: Vec::new() };
            let mut next = 0;
            for line in text.lines() {
                if let Some(name) = line.strip_prefix('@') {
                    if next >= nh { return Err(Error::InvalidArgs); }
                    boot.handles.push((String::from(name), handles[next])); next += 1;
                } else if let Some((key, value)) = line.split_once(' ') {
                    boot.values.push((String::from(key), String::from(value)));
                }
            }
            if next != nh { return Err(Error::InvalidArgs); }
            Ok((boot, None, None))
        });
        if result.is_err() { for &h in &handles[..nh] { let _ = sys::close(h); } }
        result
    }
}
/// Call only after all device/service objects have been stopped and dropped.
pub fn finish(boot: Bootstrap, channel: Handle, system: Option<Handle>, code: i32) -> i32 {
    for (_, h) in boot.handles { let _ = sys::close(h); }
    let _ = sys::close(channel);
    if let Some(system) = system { sys::system_exit(system, code as u64); }
    code
}
