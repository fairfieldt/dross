//! Read-only Deck firmware NVS witness. No AML execution, pointer-following
//! mappings, writes, or whole-page dumps.
#![no_std]
#![no_main]
extern crate alloc;
#[allow(dead_code)]
#[path = "../platform.rs"]
mod platform;
use dross_rt::{Error, Handle, bootstrap::Bootstrap, println, sys};
use platform::scoped_ro::Grant;
dross_rt::main!(main);
struct Mapping {
    memory: Handle,
    at: u64,
    grant: Grant,
}
impl Mapping {
    fn new(resource: Handle, name: &str) -> Result<Self, Error> {
        let grant = Grant::parse(name).ok_or(Error::InvalidArgs)?;
        let memory = sys::mem_physical(resource, grant.page, grant.size)?;
        let at = match sys::vm_map(memory, 0, grant.size, 0, platform::scoped_ro::VM_FLAGS) {
            Ok(at) => at,
            Err(e) => {
                let _ = sys::close(memory);
                return Err(e);
            }
        };
        if grant.mapped_exact(at).is_none() {
            let _ = sys::vm_unmap(at, grant.size);
            let _ = sys::close(memory);
            return Err(Error::OutOfRange);
        }
        Ok(Self { memory, at, grant })
    }
    fn pointer(&self, physical: u64, length: u64) -> Result<u64, Error> {
        if !self.grant.contains(physical, length) {
            return Err(Error::OutOfRange);
        }
        self.at
            .checked_add(
                physical
                    .checked_sub(self.grant.page)
                    .ok_or(Error::OutOfRange)?,
            )
            .ok_or(Error::OutOfRange)
    }
    fn read32(&self, physical: u64) -> Result<u32, Error> {
        let at = self.pointer(physical, 4)?;
        let mut bytes = [0; 4];
        for (i, out) in bytes.iter_mut().enumerate() {
            *out = unsafe { ((at + i as u64) as *const u8).read_volatile() };
        }
        Ok(u32::from_le_bytes(bytes))
    }
}
impl Drop for Mapping {
    fn drop(&mut self) {
        let _ = sys::vm_unmap(self.at, self.grant.size);
        let _ = sys::close(self.memory);
    }
}
fn run(b: &Bootstrap) -> Result<(), Error> {
    let nvs = Mapping::new(
        b.handle("cpnv").ok_or(Error::BadHandle)?,
        "region-ro/0x7cf78000/0x1000/0x7cf78000/0x1000",
    )?;
    // SSDT10 CPNV starts 0x7cf68018; Field offsets10085/100b5/100c1/100c9.
    let mut pointers = [0u32; 4];
    for ((name, offset), out) in [
        ("M128", 0x9d),
        ("M226", 0xcd),
        ("M280", 0xd9),
        ("M331", 0xe1),
    ]
    .into_iter()
    .zip(&mut pointers)
    {
        let physical = nvs
            .grant
            .page
            .checked_add(offset)
            .ok_or(Error::OutOfRange)?;
        *out = nvs.read32(physical)?;
        println!("acpi-nvscheck: {name}={out:#010x}");
    }
    let candidate = Grant::parse("region-ro/0x7cf7a000/0x1000/0x7cf7a000/0x1000").unwrap();
    let pointer = u64::from(pointers[0]);
    let aml_byte = pointer.checked_add(0x67).ok_or(Error::OutOfRange)?;
    if pointer == 0 || !candidate.contains(pointer, 1) || !candidate.contains(aml_byte, 1) {
        return Err(Error::OutOfRange);
    }
    let length = (candidate
        .exact
        .checked_add(candidate.len)
        .ok_or(Error::OutOfRange)?
        - pointer)
        .min(32) as usize;
    if !candidate.contains(pointer, length as u64) {
        return Err(Error::OutOfRange);
    }
    // The pointer and AML offset are checked before mapping this fixed grant.
    let table = Mapping::new(
        b.handle("cpm").ok_or(Error::BadHandle)?,
        "region-ro/0x7cf7a000/0x1000/0x7cf7a000/0x1000",
    )?;
    let mut header = [0u8; 32];
    let at = table.pointer(pointer, length as u64)?;
    for (i, out) in header.iter_mut().enumerate().take(length) {
        *out = unsafe { ((at + i as u64) as *const u8).read_volatile() };
    }
    println!("acpi-nvscheck: CPM header {:02x?}", &header[..length]);
    Ok(())
}
fn main(handle: Handle) -> i32 {
    let b = Bootstrap::read(handle).expect("ACPI NVS witness bootstrap");
    let _ = sys::close(handle);
    match run(&b) {
        Ok(()) => 0,
        Err(error) => {
            println!("acpi-nvscheck: {error:?}");
            1
        }
    }
}
