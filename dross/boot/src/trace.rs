//! Opt-in boot diagnostics on the test volume, flushed before leaving firmware.
use alloc::string::String;
use core::fmt::{Arguments, Write};
use uefi::{boot, cstr16};

pub struct Trace {
    enabled: bool,
    text: String,
}

impl Trace {
    pub fn new(enabled: bool) -> Self {
        Self {
            enabled,
            text: String::new(),
        }
    }
    pub fn note(&mut self, args: Arguments<'_>) {
        if !self.enabled {
            return;
        }
        writeln!(self.text, "{args}").unwrap();
        // Open/flush/close each checkpoint. No firmware handles survive ExitBootServices.
        let volume = boot::get_image_file_system(boot::image_handle()).expect("trace boot volume");
        let mut fs = uefi::fs::FileSystem::new(volume);
        fs.write(cstr16!("\\DROSS-BOOT.LOG"), self.text.as_bytes())
            .expect("flush boot trace");
    }
}
