#[path = "../native.rs"]
mod native;
extern crate dross_host;
use dross_abi::rights;
use dross_rt::{Handle, sys};
use std::{
    ffi::c_void,
    sync::{OnceLock, atomic::AtomicU32},
};
static RESULT: OnceLock<Handle> = OnceLock::new();
unsafe extern "C" {
    fn mesa_frame_check(gpu: u32) -> i32;
    fn mesa_runtime_check() -> i32;
    fn dross_mesa_has_device() -> i32;
}
#[unsafe(no_mangle)]
pub extern "C" fn dross_mesa_publish_frame(pointer: *mut c_void, length: usize) -> i32 {
    let result = (|| -> Result<(), String> {
        if length != 64 * 64 * 4 {
            return Err("unexpected frame length".into());
        }
        let (memory, offset, available) =
            sys::vm_memory(pointer as u64).map_err(|e| format!("frame Memory {e:?}"))?;
        if available < length as u64 {
            return Err("short mapping".into());
        }
        let grant = sys::dup(memory, rights::READ | rights::MAP | rights::TRANSFER)
            .map_err(|e| format!("read-only grant {e:?}"))?;
        sys::close(memory).map_err(|e| format!("close {e:?}"))?;
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&offset.to_le_bytes());
        bytes.extend_from_slice(&(length as u64).to_le_bytes());
        for n in [64u32, 64, 256, 1] {
            bytes.extend_from_slice(&n.to_le_bytes());
        }
        let ch = *RESULT.get().ok_or("missing result channel")?;
        sys::channel_write(ch, &bytes, &[grant]).map_err(|e| format!("frame transfer {e:?}"))?;
        let mut ack = [0; 4];
        let (n, nh) = sys::channel_read(ch, &mut ack, &mut [], sys::after_ms(5000))
            .map_err(|e| format!("frame ack {e:?}"))?;
        if n != 4 || nh != 0 || ack != [0; 4] {
            return Err("frame rejected".into());
        }
        Ok(())
    })();
    if let Err(error) = result {
        println!("native-mesa-frame: publish failed: {error}");
        return -1;
    }
    0
}
fn main() {
    dross_c_runtime::link();
    let boot = dross_host::take_bootstrap().expect("native renderer bootstrap");
    unsafe {
        std::env::set_var("RADV_DEBUG", "startup");
    }
    if boot
        .values
        .iter()
        .any(|(name, value)| name == "arg" && value == "runtime-check")
    {
        unsafe {
            std::env::set_var("RADV_FORCE_FAMILY", "tahiti");
        }
        assert_eq!(unsafe { mesa_runtime_check() }, 0);
        dross_c_runtime::finish();
        return;
    }
    RESULT
        .set(
            boot.handle("result")
                .expect("explicit frame result capability"),
        )
        .unwrap();
    println!(
        "native-mesa-frame: source {}",
        option_env!("DROSS_BUILD_SHA").unwrap_or("unrecorded")
    );
    let status =
        unsafe { mesa_frame_check(boot.handle("gpu").expect("explicit GPU capability").0) };
    if status != 0 && unsafe { dross_mesa_has_device() } == 0 {
        let mut message = b"ABRT".to_vec();
        message.extend_from_slice(&status.to_le_bytes());
        if sys::channel_write(*RESULT.get().unwrap(), &message, &[]).is_ok() {
            println!(
                "native-mesa-frame: initialization failed before VkDevice; requesting checked abort status={status}"
            );
            dross_c_runtime::finish();
            std::process::exit(1);
        }
    }
    if status != 0 {
        println!("native-mesa-frame: GPU_CUSTODY_RETAINED status={status}");
        let word = AtomicU32::new(0);
        loop {
            let _ = sys::park(&word, 0, u64::MAX);
        }
    }
    dross_c_runtime::finish();
    println!("native-mesa-frame: normal renderer exit");
}
