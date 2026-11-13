use dross_rt::{
    bootstrap::Bootstrap,
    deadline::{Deadline, Duration},
    owned::OwnedHandle,
    println,
    protocol::filesystem::{open_flags, Directory, FileError},
    sys, Handle,
};
const FINAL: &str = "persistent";
const TEMP: &str = "pending";
fn expected() -> [u8; 8192] {
    let mut b = [0; 8192];
    for (i, v) in b.iter_mut().enumerate() {
        *v = ((i * 13 + 7) % 251) as u8;
    }
    const PREFIX: &[u8; 17] = b"DROSS-SCRATCH-v1\n";
    b[..PREFIX.len()].copy_from_slice(PREFIX);
    b
}
fn run(boot: &Bootstrap, write: bool) -> Result<(), FileError> {
    let endpoint = boot.handle("files").ok_or(FileError::Failed)?;
    let shutdown = boot.handle("shutdown").ok_or(FileError::Failed)?;
    let stopped = boot.handle("stopped").ok_or(FileError::Failed)?;
    let end = Deadline::from_now(Duration::from_secs(2));
    let bytes = expected();
    let result = (|| {
        let mut directory = Directory::new(unsafe { OwnedHandle::from_raw(endpoint) })?;
        if write {
            let mut file = directory.open(
                TEMP,
                open_flags::WRITE | open_flags::CREATE | open_flags::EXCLUSIVE,
                end,
            )?;
            file.write_all(0, &bytes, end)?;
            file.sync(end)?;
            drop(file);
            directory.rename(TEMP, FINAL, end)?;
            directory.sync(end)?;
        }
        let mut file = directory.open(FINAL, open_flags::READ, end)?;
        let read = file.read_to_end(bytes.len(), end)?;
        if read != bytes {
            return Err(FileError::Failed);
        }
        Ok(())
    })();
    // Existing fsd service op19 acknowledges only after clean journal unmount.
    // File/directory capabilities above are closed before requesting it.
    sys::channel_write(shutdown, &19u32.to_le_bytes(), &[]).map_err(|_| FileError::Failed)?;
    let mut answer = [0; 8];
    let until = sys::after_ms(2000);
    if sys::channel_read(shutdown, &mut answer, &mut [], until) != Ok((8, 0))
        || i64::from_le_bytes(answer) != 0
    {
        return Err(FileError::Failed);
    }
    // Require the sole native UFS owner to acknowledge actual empty-list stop,
    // not merely a successful filesystem operation or protocol credit.
    if sys::channel_read(stopped, &mut answer, &mut [], until) != Ok((8, 0))
        || i64::from_le_bytes(answer) != 0
    {
        return Err(FileError::Failed);
    }
    result?;
    println!(
        "scratch-file: {} exact8192B fsd file+sync+rename+reopen proof",
        if write { "write" } else { "freshboot verify" }
    );
    Ok(())
}
pub fn main(h: Handle, write: bool) -> i32 {
    let boot = Bootstrap::read(h).expect("Scratch file bootstrap");
    match run(&boot, write) {
        Ok(()) => 0,
        Err(e) => {
            println!("scratch-file: {e:?}");
            1
        }
    }
}
