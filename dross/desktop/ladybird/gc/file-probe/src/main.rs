//! Real FSD acceptance for picked File capabilities and exported Core streams.
use dross_rt::{
    deadline::{Deadline, Duration},
    protocol::filesystem::{File, open_flags},
};

unsafe extern "C" {
    fn ladybird_dross_file_import(handle: u32, access: u32) -> i32;
    fn ladybird_dross_file_close(fd: i32) -> i32;
    fn ladybird_dross_file_read(fd: i32, bytes: *mut u8, length: usize) -> isize;
    fn ladybird_dross_file_write(fd: i32, bytes: *const u8, length: usize) -> isize;
    fn ladybird_dross_file_seek(fd: i32, offset: i64, kind: i32) -> i64;
    fn ladybird_dross_file_op(fd: i32, operation: u32, value: u64) -> i32;
}

fn deadline() -> Deadline {
    Deadline::from_now(Duration::from_secs(5))
}
fn transferred(file: File) -> u32 {
    let endpoint = file.duplicate_endpoint().unwrap();
    drop(file);
    endpoint.into_raw().0
}
struct Imported(i32);
impl Imported {
    fn new(raw: u32, access: u32) -> Self {
        let fd = unsafe { ladybird_dross_file_import(raw, access) };
        assert!(fd >= 0, "native file import: {fd}");
        Self(fd)
    }
    fn read(&self, size: usize) -> Vec<u8> {
        let mut bytes = vec![0; size];
        let count = unsafe { ladybird_dross_file_read(self.0, bytes.as_mut_ptr(), bytes.len()) };
        assert!(count >= 0, "native sequential read: {count}");
        bytes.truncate(count as usize);
        bytes
    }
}
impl Drop for Imported {
    fn drop(&mut self) {
        assert_eq!(unsafe { ladybird_dross_file_close(self.0) }, 0);
    }
}

fn main() {
    ladybird_native_core::link();
    let mut files = dross_host::files(deadline()).unwrap();
    const CONTENTS: &[u8] = "Selected file: café 🐦\n".as_bytes();
    let mut backing = files
        .open(
            "selected.txt",
            open_flags::READ | open_flags::WRITE | open_flags::CREATE | open_flags::TRUNCATE,
            deadline(),
        )
        .unwrap();
    assert_eq!(
        backing.write(0, CONTENTS, deadline()).unwrap(),
        CONTENTS.len()
    );

    // PICK returns a pinned file without a sequential cursor. Exercise that
    // exact endpoint shape, including a quiesced endpoint already used for RPC.
    let mut picked = files
        .open("selected.txt", open_flags::READ, deadline())
        .unwrap();
    assert!(picked.write(0, b"forbidden", deadline()).is_err());
    let input = Imported::new(transferred(picked), 1);
    assert_eq!(input.read(4096), CONTENTS);
    assert!(input.read(1).is_empty());
    assert_eq!(
        unsafe { ladybird_dross_file_write(input.0, b"x".as_ptr(), 1) },
        -9
    );
    let readonly = files
        .open("selected.txt", open_flags::READ, deadline())
        .unwrap();
    assert_eq!(
        unsafe { ladybird_dross_file_import(transferred(readonly), 3) },
        -13
    );

    // Core IPC exports an existing stream. Import must preserve its position
    // and share later position changes with the original stream owner.
    let mut original = backing
        .open_stream(open_flags::READ, 3, false, deadline())
        .unwrap();
    let exported = original.clone_stream(open_flags::READ, deadline()).unwrap();
    let shared = Imported::new(exported.into_raw().0, 1);
    assert_eq!(shared.read(4), &CONTENTS[3..7]);
    assert_eq!(
        original.read_stream(3, deadline()).unwrap(),
        &CONTENTS[7..10]
    );
    assert_eq!(shared.read(4096), &CONTENTS[10..]);

    // Save uses a pinned writable file too. Sequential writing, seek, truncate,
    // and sync must all refer to the chosen file, with no directory import.
    let saved = files
        .open(
            "saved.bin",
            open_flags::READ | open_flags::WRITE | open_flags::CREATE | open_flags::TRUNCATE,
            deadline(),
        )
        .unwrap();
    let output = Imported::new(transferred(saved), 2);
    assert_eq!(
        unsafe { ladybird_dross_file_write(output.0, CONTENTS.as_ptr(), CONTENTS.len()) },
        CONTENTS.len() as isize
    );
    assert_eq!(unsafe { ladybird_dross_file_seek(output.0, 0, 0) }, 0);
    assert_eq!(unsafe { ladybird_dross_file_op(output.0, 1, 7) }, 0);
    assert_eq!(unsafe { ladybird_dross_file_op(output.0, 0, 0) }, 0);
    let mut verify = files
        .open("saved.bin", open_flags::READ, deadline())
        .unwrap();
    assert_eq!(verify.read(0, 4096, deadline()).unwrap(), &CONTENTS[..7]);
    println!(
        "ladybird-file-import: pinned upload/save, shared cursor, read-only ceiling and exact bytes passed"
    );
}
