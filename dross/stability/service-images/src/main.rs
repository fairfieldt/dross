use dross_rt::{
    Handle,
    bootstrap::Bootstrap,
    deadline::Deadline,
    initctl::{self, Op, Record},
    owned::OwnedHandle,
    protocol::{
        directory,
        filesystem::{Directory, FileError, open_flags as open},
        schema::{PROTOCOL_FILES, PROTOCOL_SETTINGS},
    },
    sys,
};
use oscar_settingsd::client::{self, Client};
use std::time::Duration;

mod receipt;

const DAEMON: &str = "oscar-settingsd";
const IMAGE: &str = "bin/demo/oscar-settingsd";
const SOURCE: &str = "bin/demo/oscar-settingsd.source";
const KEY: &str = "clock";

fn main() {
    let boot = dross_host::take_bootstrap().expect("native bootstrap");
    if boot.value("role") == Some("observe") {
        receipt::send(&boot);
    } else {
        exercise(&boot);
    }
}

fn limit(end: u64, ms: u64) -> Deadline {
    Deadline::at_monotonic_ns(end.min(sys::after_ms(ms)))
}

fn view(boot: &Bootstrap, name: &str) -> directory::Client {
    // SAFETY: each bootstrap endpoint has a single owner in the fixture.
    directory::Client::new(unsafe { OwnedHandle::from_raw(boot.handle(name).expect(name)) })
}

fn files(view: &mut directory::Client, name: &str, end: u64) -> Directory {
    let connection = view
        .connect(
            name,
            PROTOCOL_FILES,
            directory::ENDPOINT_RIGHTS,
            limit(end, 5_000),
        )
        .expect(name);
    Directory::new(connection.endpoint).expect(name)
}

fn connect(view: &mut directory::Client, end: u64) -> Client {
    let deadline = limit(end, 9_000);
    loop {
        match view.connect(
            client::SERVICE,
            PROTOCOL_SETTINGS,
            directory::ENDPOINT_RIGHTS,
            deadline,
        ) {
            Ok(connection) => return Client::new(connection.endpoint),
            Err(e) => assert!(
                !deadline.has_elapsed(),
                "settings service unavailable: {e:?}"
            ),
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn install(files: &mut Directory, path: &str, bytes: &[u8], end: u64) {
    let deadline = limit(end, 5_000);
    let pending = format!("{path}.new");
    let mut file = files
        .open(
            &pending,
            open::WRITE | open::CREATE | open::EXCLUSIVE,
            deadline,
        )
        .expect("create staging file");
    file.write_all(0, bytes, deadline)
        .expect("write staging file");
    file.sync(deadline).expect("flush staging file");
    drop(file);
    files
        .rename(&pending, path, deadline)
        .expect("publish staging file");
    files.sync(deadline).expect("flush published file");
}

fn module(boot: &Bootstrap, name: &str, length: &str) -> Vec<u8> {
    let image = boot.handle(name).expect(name);
    let pages = sys::mem_size(image).expect("module size");
    let bytes: usize = boot.value_u64(length).expect(length).try_into().unwrap();
    assert!(bytes as u64 <= pages);
    let mapped = sys::vm_map(image, 0, pages, 0, dross_rt::abi::vm::READ).expect("module mapping");
    // SAFETY: the exact image length is within the read-only module mapping.
    unsafe { std::slice::from_raw_parts(mapped as *const u8, bytes) }.to_vec()
}

fn request(ctl: Handle, op: Op, name: &str) -> Handle {
    let (client, server) = sys::channel_create().expect("initctl connection");
    let mut hello = [0; 8];
    hello[..4].copy_from_slice(initctl::CONNECT);
    hello[4..].copy_from_slice(&sys::process_self_id().to_le_bytes());
    sys::channel_write(ctl, &hello, &[server]).expect("connect to initctl");
    let mut command = [0; initctl::REQUEST_BYTES];
    command[..4].copy_from_slice(initctl::REQUEST);
    command[4..8].copy_from_slice(&(op as u32).to_le_bytes());
    command[16..16 + name.len()].copy_from_slice(name.as_bytes());
    sys::channel_write(client, &command, &[]).expect("send initctl request");
    client
}

fn reply(connection: Handle, end: u64) -> [u8; initctl::REPLY_BYTES] {
    let mut record = [0; initctl::REPLY_BYTES];
    let (size, handles) =
        sys::channel_read(connection, &mut record, &mut [], end).expect("initctl reply");
    assert_eq!((size, handles), (record.len(), 0));
    assert_eq!(&record[..4], initctl::REPLY);
    record
}

fn restart(ctl: Handle, previous: &mut Client, end: u64) {
    let connection = request(ctl, Op::Restart, DAEMON);
    assert_eq!(
        reply(connection, end.min(sys::after_ms(8_000))),
        Record::done(0).encode()
    );
    sys::close(connection).unwrap();
    assert_eq!(
        previous.get(KEY, limit(end, 1_000)),
        Err(client::Error::Unavailable)
    );
    assert!(previous.retired(), "previous-run client must retire");
}

fn status(ctl: Handle, start: u64, shipped: bool, end: u64) -> u64 {
    let connection = request(ctl, Op::List, "");
    let mut pid = None;
    let deadline = end.min(sys::after_ms(3_000));
    loop {
        let record = reply(connection, deadline);
        if record == Record::done(0).encode() {
            break;
        }
        assert_eq!(record[8], 1, "initctl list program record");
        if record[40..88].split(|&byte| byte == 0).next() != Some(DAEMON.as_bytes()) {
            continue;
        }
        assert_eq!(
            record[9..12],
            [1, initctl::STATE_RUNNING, u8::from(shipped)]
        );
        assert_eq!(
            u64::from_le_bytes(record[24..32].try_into().unwrap()),
            start
        );
        assert!(
            pid.replace(u64::from_le_bytes(record[16..24].try_into().unwrap()))
                .is_none()
        );
    }
    sys::close(connection).unwrap();
    pid.filter(|&value| value > 0)
        .expect("running settingsd PID")
}

fn exercise(boot: &Bootstrap) {
    let end = sys::after_ms(105_000);
    let ctl = boot.handle("initctl").expect("initctl endpoint");
    let mut settings = view(boot, "client-view");
    let mut staging = files(&mut view(boot, "writer-view"), "files", end);
    let mut programs = files(&mut view(boot, "programs-view"), "programs", end);
    for path in ["bin", "bin/demo"] {
        staging
            .create_directory(path, limit(end, 5_000))
            .expect("make RAM staging path");
    }
    assert!(matches!(
        programs.open(IMAGE, open::READ, limit(end, 5_000)),
        Err(FileError::NotFound)
    ));

    let source = boot.value("source").expect("build commit");
    let fresh = format!("{source} 3000\n");
    let stale = format!("{source} 1000\n");
    let mut image = module(boot, "candidate", "candidate-bytes");
    let wrong_isa = module(boot, "arm-candidate", "arm-candidate-bytes");
    let mut bad = image[..20].to_vec();
    image.push(0);

    let mut client = connect(&mut settings, end);
    let mut pids = Vec::new();
    for (index, (phase, shipped)) in [
        ("bundled", false),
        ("update", true),
        ("rollback", false),
        ("unchanged", false),
        ("changed-length", false),
        ("wrong-isa", false),
        ("stale", false),
        ("missing-record", false),
        ("recovered", true),
    ]
    .into_iter()
    .enumerate()
    {
        match phase {
            "bundled" | "unchanged" => (),
            "update" => {
                install(&mut staging, SOURCE, fresh.as_bytes(), end);
                install(&mut staging, IMAGE, &image, end);
                check_programs(&mut programs, &image, end);
            }
            "rollback" => install(&mut staging, IMAGE, &bad, end),
            "changed-length" => {
                bad.push(0);
                install(&mut staging, IMAGE, &bad, end);
            }
            "wrong-isa" => install(&mut staging, IMAGE, &wrong_isa, end),
            "stale" => {
                install(&mut staging, SOURCE, stale.as_bytes(), end);
                install(&mut staging, IMAGE, &image, end);
            }
            "missing-record" => {
                staging
                    .remove(SOURCE, limit(end, 5_000))
                    .expect("remove source record");
                // Retirement notices are deduplicated by file identity. Use distinct bytes for this case.
                image.push(0);
                install(&mut staging, IMAGE, &image, end);
            }
            "recovered" => install(&mut staging, SOURCE, fresh.as_bytes(), end),
            _ => unreachable!(),
        }
        if index > 0 {
            restart(ctl, &mut client, end);
            client = connect(&mut settings, end);
        }
        let start = index as u64 + 1;
        let pid = status(ctl, start, shipped, end);
        assert!(!pids.contains(&pid), "settingsd PID reused");
        pids.push(pid);
        let expected = if index < 2 { "24" } else { "12" };
        assert_eq!(
            client.get(KEY, limit(end, 5_000)).unwrap(),
            expected,
            "{phase}"
        );
        let value = if phase == "update" {
            "12"
        } else if phase == "recovered" {
            "24"
        } else {
            expected
        };
        if value != expected {
            assert_eq!(
                client.set(KEY, value, limit(end, 5_000)),
                (Ok(()), Some(value.into()))
            );
            assert_eq!(client.get(KEY, limit(end, 5_000)).unwrap(), value);
        }
        let kind = if shipped { "shipped" } else { "bundled" };
        sys::log(&format!(
            "phase {phase} start={start} pid={pid} {kind} clock={value}"
        ));
    }
    staging
        .sync(limit(end, 5_000))
        .expect("flush RAM scratch filesystem");
    sys::log("RAM scratch synced");
}

fn check_programs(programs: &mut Directory, expected: &[u8], end: u64) {
    let deadline = limit(end, 5_000);
    let mut file = programs
        .open(IMAGE, open::READ, deadline)
        .expect("programs read");
    assert_eq!(
        file.read_to_end(expected.len(), deadline).unwrap(),
        expected
    );
    assert!(matches!(
        programs.open(IMAGE, open::WRITE, deadline),
        Err(FileError::Denied)
    ));
    assert_eq!(
        programs.rename(IMAGE, "forbidden", deadline),
        Err(FileError::Denied)
    );
    assert_eq!(
        programs.create_directory("forbidden", deadline),
        Err(FileError::Denied)
    );
    sys::log("programs directory verified candidate and denied open-for-write, rename and mkdir");
}
