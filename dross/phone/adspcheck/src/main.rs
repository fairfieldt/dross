//! Finite read-only copied inventory. Never obtains DSP power/MMIO/firmware.
#![no_std]
#![no_main]
use dross_rt::{Error, Handle, abi::vm, bootstrap::Bootstrap, sys};
use qcom_audio::inventory::{self, Snapshot};
dross_rt::main!(main);
// Diagnostics, including the failure park, do not allocate another String.
macro_rules! log { ($($args:tt)*) => { emit(format_args!($($args)*)) }; }
fn emit(args: core::fmt::Arguments<'_>) {
    use core::fmt::Write;
    struct Text { bytes: [u8; 1024], len: usize }
    impl Write for Text {
        fn write_str(&mut self, text: &str) -> core::fmt::Result {
            let n = text.floor_char_boundary(self.bytes.len() - self.len);
            self.bytes[self.len..self.len + n].copy_from_slice(&text.as_bytes()[..n]);
            self.len += n; Ok(())
        }
    }
    let mut text = Text { bytes: [0; 1024], len: 0 };
    let _ = text.write_fmt(args);
    sys::log(core::str::from_utf8(&text.bytes[..text.len]).unwrap_or("phone-adspcheck: diagnostic"));
}
fn park(message: impl core::fmt::Display) -> ! {
    log!("phone-adspcheck: {message}; retained until finite recovery");
    sys::log_written();
    loop { sys::yield_now(); }
}
fn main(bootstrap: Handle) -> i32 {
    let boot = match Bootstrap::read(bootstrap) { Ok(v) => v, Err(e) => park(format_args!("bootstrap {e:?}")) };
    let authority = match boot.handle("resource/qcom-adsp-inventory") {
        Some(v) => v, None => park("missing fixed inventory authority"),
    };
    let page = match sys::adsp_inventory(authority) { Ok(v) => v, Err(e) => park(format_args!("inventory refused {e:?}")) };
    let result = copied(page);
    if let Err(e) = result { park(format_args!("copied record refused {e:?}")); }
    log!("phone-adspcheck: read-only CMDDB/host0/2 headers copied; no DSP readiness claim");
    0
}
fn copied(page: Handle) -> Result<(), Error> {
    let bytes = inventory::PAGE_BYTES as u64;
    if sys::mem_size(page)? != bytes { return Err(Error::InvalidArgs); }
    // Refusal proves the published handle does not admit writable aliases.
    match sys::vm_map(page, 0, bytes, 0, vm::READ | vm::WRITE) {
        Err(Error::AccessDenied) => {},
        Ok(address) => { let _ = sys::vm_unmap(address, bytes); return Err(Error::AccessDenied); },
        Err(e) => return Err(e),
    }
    let address = sys::vm_map(page, 0, bytes, 0, vm::READ)?;
    let snapshot = Snapshot::decode(unsafe { core::slice::from_raw_parts(address as *const u8, bytes as usize) })
        .map_err(|_| Error::InvalidArgs)?;
    log!("phone-adspcheck: host{}/{} partition={:x}+{:x} low={:x} high={:x} line={} headers={} captured={}",
        snapshot.host0, snapshot.host1, snapshot.partition_offset, snapshot.partition_bytes,
        snapshot.low, snapshot.high, snapshot.cacheline, snapshot.headers, snapshot.captured_bytes);
    for (index, command) in snapshot.commands.iter().enumerate() {
        let name = core::str::from_utf8(inventory::COMMAND_NAMES[index]).map_err(|_| Error::InvalidArgs)?;
        let mut words = [0u32; 8];
        for (word, bytes) in words.iter_mut().zip(command.auxiliary.chunks_exact(4)) {
            *word = u32::from_le_bytes(bytes.try_into().map_err(|_| Error::InvalidArgs)?);
        }
        log!("adsp-ro: {name} {:08x} k{} n{} {:08x?}",
            command.address, command.kind, command.auxiliary_len, &words[..4]);
        if command.auxiliary_len > 16 { log!("adsp-ro: {name} aux16 {:08x?}", &words[4..]); }
    }
    for (id, item) in inventory::ITEM_IDS.into_iter().zip(snapshot.items) {
        log!("phone-adspcheck: item{id} present={} cached={} offset={:x} bytes={:x}",
            item.present, item.cached, item.offset, item.bytes);
    }
    sys::vm_unmap(address, bytes)?;
    sys::close(page)?;
    Ok(())
}
