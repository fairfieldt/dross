//! CPU-only exercise of the actual native C-edge pointer-copy implementation.
#[cfg(all(target_os = "dross", target_arch = "aarch64"))]
mod check {
    use anyhow::{Result, ensure};
    use dross_abi::vm;
    use dross_rt::{owned::Memory, sys};
    unsafe extern "C" {
        fn dross_agx_copy_user(address: u64, buffer: *mut u8, bytes: usize, write: i32) -> i32;
    }
    fn read(address: u64, out: &mut [u8]) -> i32 {
        unsafe { dross_agx_copy_user(address, out.as_mut_ptr(), out.len(), 0) }
    }
    fn write(address: u64, source: &mut [u8]) -> i32 {
        unsafe { dross_agx_copy_user(address, source.as_mut_ptr(), source.len(), 1) }
    }
    fn roundtrip(address: u64) -> Result<()> {
        let mut original = [0; 17];
        let status = read(address, &mut original);
        println!("AGX CPU copy: read status={status}");
        ensure!(status == 0, "read failed {status}");
        let mut value = std::array::from_fn::<_, 17, _>(|i| 0xa0 + i as u8);
        let status = write(address, &mut value);
        println!("AGX CPU copy: write status={status}");
        ensure!(status == 0, "write failed {status}");
        let mut actual = [0; 17];
        ensure!(
            read(address, &mut actual) == 0 && actual == value,
            "roundtrip mismatch"
        );
        ensure!(write(address, &mut original) == 0, "restore failed");
        Ok(())
    }
    pub fn run() -> Result<()> {
        ensure!(
            dross_native_honeykrisp::device().is_none(),
            "CPU fixture must have no GPU admission"
        );
        let mut stack = [0x31u8; 19];
        roundtrip(unsafe { stack.as_mut_ptr().add(1) } as u64)?;
        ensure!(stack == [0x31; 19], "stack guards/restore");
        let mut heap = vec![0x42u8; 19];
        roundtrip(unsafe { heap.as_mut_ptr().add(1) } as u64)?;
        ensure!(heap == vec![0x42; 19], "heap guards/restore");
        let memory = Memory::create(8192, 0).map_err(|e| anyhow::anyhow!("create {e:?}"))?;
        let mapping = memory
            .map(0, 8192, vm::READ | vm::WRITE)
            .map_err(|e| anyhow::anyhow!("map {e:?}"))?;
        let at = mapping.address();
        unsafe { std::ptr::write_bytes(at as *mut u8, 0x53, 8192) };
        roundtrip(at + 4096 - 8)?;
        ensure!(
            unsafe { std::slice::from_raw_parts(at as *const u8, 8192) }
                .iter()
                .all(|&b| b == 0x53),
            "page boundary guards"
        );
        drop(mapping);
        let a = Memory::create(4096, 0).map_err(|e| anyhow::anyhow!("a {e:?}"))?;
        let b = Memory::create(4096, 0).map_err(|e| anyhow::anyhow!("b {e:?}"))?;
        let reservation =
            Memory::create(12288, 0).map_err(|e| anyhow::anyhow!("reservation {e:?}"))?;
        let reserve_map = reservation
            .map(0, 12288, vm::READ | vm::WRITE)
            .map_err(|e| anyhow::anyhow!("reserve map {e:?}"))?;
        let base = reserve_map.address();
        drop(reserve_map);
        let a_at = sys::vm_map(a.as_handle().as_raw(), 0, 4096, base, vm::READ | vm::WRITE)
            .map_err(|e| anyhow::anyhow!("a map {e:?}"))?;
        let b_at = sys::vm_map(
            b.as_handle().as_raw(),
            0,
            4096,
            base + 4096,
            vm::READ | vm::WRITE,
        )
        .map_err(|e| anyhow::anyhow!("b map {e:?}"))?;
        ensure!(
            a_at == base && b_at == base + 4096,
            "requested adjacent mappings"
        );
        unsafe { std::ptr::write_bytes(base as *mut u8, 0x64, 8192) };
        roundtrip(base + 4096 - 8)?;
        ensure!(
            unsafe { std::slice::from_raw_parts(base as *const u8, 8192) }
                .iter()
                .all(|&v| v == 0x64),
            "separate mapping guards"
        );
        let mut gap = [0; 17];
        ensure!(
            read(base + 8192 - 8, &mut gap) == -14,
            "unmapped successor must fault"
        );
        sys::vm_unmap(base, 4096).map_err(|e| anyhow::anyhow!("a unmap {e:?}"))?;
        sys::vm_unmap(base + 4096, 4096).map_err(|e| anyhow::anyhow!("b unmap {e:?}"))?;
        let readonly = memory
            .map(0, 8192, vm::READ)
            .map_err(|e| anyhow::anyhow!("readonly {e:?}"))?;
        let mut original = [0; 17];
        ensure!(
            read(readonly.address() + 1, &mut original) == 0 && original == [0x53; 17],
            "readonly read"
        );
        let mut replacement = [0x99; 17];
        let status = write(readonly.address() + 1, &mut replacement);
        ensure!(status == -14, "readonly write must EFAULT; got{status}");
        let mut unchanged = [0; 17];
        ensure!(
            read(readonly.address() + 1, &mut unchanged) == 0 && unchanged == original,
            "readonly target changed"
        );
        drop(readonly);
        ensure!(read(0, &mut original) == -14, "null range");
        ensure!(read(u64::MAX - 7, &mut original) == -14, "overflow range");
        ensure!(read(0, &mut []) == 0, "empty range");
        println!(
            "AGX CPU copy: stack/heap/page/separate-window/readonly/null/overflow/empty PASS; no GPU authority"
        );
        Ok(())
    }
}
fn main() -> anyhow::Result<()> {
    #[cfg(all(target_os = "dross", target_arch = "aarch64"))]
    return check::run();
    #[cfg(not(all(target_os = "dross", target_arch = "aarch64")))]
    anyhow::bail!("native AArch64 CPU fixture required")
}
