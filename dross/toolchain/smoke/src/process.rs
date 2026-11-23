use std::sync::atomic::{AtomicU32, Ordering};
static STAGE: AtomicU32 = AtomicU32::new(0);
use std::{
    env, fs,
    io::{self, Read, Seek, SeekFrom, Write},
    process::{self, Command, Stdio},
    thread,
    time::Duration,
};
fn payload(n: usize) -> Vec<u8> {
    (0..n).map(|i| (i ^ (i >> 8)) as u8).collect()
}
pub fn child() {
    let args: Vec<_> = env::args_os().collect();
    let Some(mode) = args.get(1).and_then(|s| s.to_str()) else {
        return;
    };
    match mode {
        "--native-child" => {
            assert_eq!(args[2].as_encoded_bytes(), b"space newline\n@files\n\xff");
            assert_eq!(env::var("DROSS_CHILD").unwrap(), "value\nwith spaces");
            assert_eq!(
                env::var_os("BINARY").unwrap().as_encoded_bytes(),
                b"\xff\xfe"
            );
            assert!(env::var_os("REMOVE_ME").is_none());
            assert_eq!(env::current_dir().unwrap().to_str(), Some("/work"));
            assert_eq!(env::current_exe().unwrap().to_str(), Some("/bin/std-child"));
            fs::write("child.txt", process::id().to_string()).unwrap();
            let mut input = Vec::new();
            io::stdin().read_to_end(&mut input).unwrap();
            assert_eq!(input, payload(10003));
            // Fill stderr before stdout, exercising concurrent output capture.
            io::stderr().write_all(&payload(2_000_003)).unwrap();
            io::stdout().write_all(&payload(3_000_003)).unwrap();
            process::exit(23);
        }
        "--native-echo" => {
            io::copy(&mut io::stdin(), &mut io::stdout()).unwrap();
            process::exit(0);
        }
        "--native-inherit" => {
            let status = Command::new(env::current_exe().unwrap())
                .arg("--native-echo")
                .stderr(io::stdout())
                .status()
                .unwrap();
            process::exit(status.code().unwrap());
        }
        "--native-sleep" => {
            io::stdout().write_all(b"ready").unwrap();
            io::stdout().flush().unwrap();
            thread::sleep(Duration::from_secs(30));
            process::exit(99);
        }
        _ => {}
    }
}
fn check_stream_rights() {
    use dross_rt::deadline::{Deadline, Duration};
    use dross_rt::protocol::filesystem::{File, FileError, open_flags::{READ, WRITE}};
    let deadline = Deadline::from_now(Duration::from_secs(5));
    let mut root = dross_host::files(deadline).unwrap();
    let mut file = root.open("work/source", READ, deadline).unwrap();
    assert!(matches!(file.open_stream(WRITE, 0, false, deadline), Err(FileError::Denied)));
    let mut first = file.open_stream(READ, 0, false, deadline).unwrap();
    let mut second = file.open_stream(READ, 0, false, deadline).unwrap();
    let mut clone = File::new(first.clone_stream(READ, deadline).unwrap()).unwrap();
    assert!(matches!(clone.clone_stream(WRITE, deadline), Err(FileError::Denied)));
    assert!(matches!(clone.write_stream(b"x", deadline), Err(FileError::Denied)));
    assert!(clone.truncate(0, deadline).is_err());
    assert_eq!(first.read_stream(1, deadline).unwrap(), b"_");
    assert_eq!(clone.read_stream(1, deadline).unwrap(), b"n");
    assert_eq!(second.read_stream(1, deadline).unwrap(), b"_");
}

fn redirected_files() {
    use std::os::dross::fs::FileExt;
    let open = |path| {
        fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(path)
            .unwrap()
    };
    let mut source = open("work/source");
    source.write_all(b"_native streams").unwrap();
    source.seek(SeekFrom::Start(1)).unwrap();
    let mut destination = open("work/destination");
    destination.write_all(b"prefix: ").unwrap();
    // The inode lives entirely through the retained open description.
    fs::remove_file("work/destination").unwrap();
    let status = Command::new("/bin/std-child")
        .arg("--native-inherit")
        .stdin(source.try_clone().unwrap())
        .stdout(destination.try_clone().unwrap())
        .status()
        .unwrap();
    assert!(status.success());
    let mut start = [0; 1];
    source.read_exact_at(&mut start, 0).unwrap();
    assert_eq!(start, *b"_");
    assert_eq!(source.stream_position().unwrap(), 15);
    assert_eq!(destination.stream_position().unwrap(), 22);
    destination.rewind().unwrap();
    let mut bytes = Vec::new();
    destination.read_to_end(&mut bytes).unwrap();
    assert_eq!(bytes, b"prefix: native streams");
    assert_eq!(
        Command::new("/bin/std-child")
            .stdout(fs::File::open("work/source").unwrap())
            .spawn()
            .unwrap_err()
            .kind(),
        io::ErrorKind::PermissionDenied
    );
    let mut append = fs::OpenOptions::new()
        .append(true)
        .open("work/source")
        .unwrap();
    append.rewind().unwrap();
    let mut echo = Command::new("/bin/std-child")
        .arg("--native-echo")
        .stdin(Stdio::piped())
        .stdout(append.try_clone().unwrap())
        .spawn()
        .unwrap();
    echo.stdin.take().unwrap().write_all(b"!").unwrap();
    assert!(echo.wait().unwrap().success());
    assert_eq!(append.stream_position().unwrap(), 16);
    assert_eq!(fs::read("work/source").unwrap(), b"_native streams!");
    check_stream_rights();
    fs::remove_file("work/source").unwrap();

    let owner = open("work/locked");
    owner.lock().unwrap();
    let competitor = fs::OpenOptions::new()
        .write(true)
        .open("work/locked")
        .unwrap();
    let mut child = Command::new("/bin/std-child")
        .arg("--native-sleep")
        .stdin(owner)
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdout
        .as_mut()
        .unwrap()
        .read_exact(&mut [0; 5])
        .unwrap();
    assert!(matches!(
        competitor.try_lock(),
        Err(fs::TryLockError::WouldBlock)
    ));
    child.kill().unwrap();
    child.wait().unwrap();
    competitor.try_lock().unwrap();
    fs::remove_file("work/locked").unwrap();
}

pub fn check() {
    let (done, finished) = std::sync::mpsc::channel();
    let watchdog = thread::spawn(move || {
        if finished.recv_timeout(Duration::from_secs(10)).is_err() {
            panic!("native subprocess stalled at stage {}", STAGE.load(Ordering::Relaxed));
        }
    });
    fs::create_dir("work").unwrap();
    unsafe {
        env::set_var("REMOVE_ME", "inherited");
    }
    use std::os::dross::ffi::OsStringExt;
    let raw = std::ffi::OsString::from_vec(b"space newline\n@files\n\xff".to_vec());
    let binary = std::ffi::OsString::from_vec(b"\xff\xfe".to_vec());
    STAGE.store(1, Ordering::Relaxed);
    let mut child = Command::new("/bin/std-child")
        .arg("--native-child")
        .arg(raw)
        .env("DROSS_CHILD", "value\nwith spaces")
        .env("BINARY", binary)
        .env_remove("REMOVE_ME")
        .current_dir("work")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let pid = child.id();
    assert_ne!(pid, process::id());
    assert!(pid > 0);
    assert!(child.try_wait().unwrap().is_none());
    child
        .stdin
        .take()
        .unwrap()
        .write_all(&payload(10003))
        .unwrap();
    STAGE.store(2, Ordering::Relaxed);
    let output = child.wait_with_output().unwrap();
    STAGE.store(3, Ordering::Relaxed);
    assert_eq!(output.status.code(), Some(23));
    assert!(!output.status.success());
    assert_eq!(output.stdout, payload(3_000_003));
    assert_eq!(output.stderr, payload(2_000_003));
    assert_eq!(
        fs::read_to_string("work/child.txt").unwrap(),
        pid.to_string()
    );
    unsafe {
        env::remove_var("REMOVE_ME");
    }
    assert_eq!(env::current_dir().unwrap().to_str(), Some("/"));
    assert_eq!(env::var_os("DROSS_CHILD"), None);
    for _ in 0..24 {
        STAGE.store(4, Ordering::Relaxed);
        let mut child = Command::new("/bin/std-child")
            .arg("--native-sleep")
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        STAGE.store(5, Ordering::Relaxed);
        let mut ready = [0; 5];
        child
            .stdout
            .as_mut()
            .unwrap()
            .read_exact(&mut ready)
            .unwrap();
        assert_eq!(&ready, b"ready");
        assert!(child.try_wait().unwrap().is_none());
        STAGE.store(6, Ordering::Relaxed);
        child.kill().unwrap();
        let status = child.wait().unwrap();
        assert!(!status.success());
        assert_eq!(child.wait().unwrap(), status);
        assert_eq!(child.try_wait().unwrap(), Some(status));
    }
    STAGE.store(7, Ordering::Relaxed);
    let mut inherited = Command::new("/bin/std-child")
        .arg("--native-inherit")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    inherited
        .stdin
        .take()
        .unwrap()
        .write_all(b"grandchild\0\xff")
        .unwrap();
    STAGE.store(8, Ordering::Relaxed);
    let inherited = inherited.wait_with_output().unwrap();
    assert!(inherited.status.success());
    assert_eq!(inherited.stdout, b"grandchild\0\xff");
    assert!(inherited.stderr.is_empty());
    assert!(Command::new("./std-child")
        .current_dir("/bin")
        .arg("--native-echo")
        .output()
        .unwrap()
        .status.success());
    // An earlier PATH entry can contain a directory with the executable's name.
    fs::create_dir("/work/std-child").unwrap();
    // The pipe conversion supports an explicitly shared native pipeline.
    for _ in 0..24 {
        STAGE.store(9, Ordering::Relaxed);
        let (mut input, mut feed) = io::pipe().unwrap();
        feed.write_all(b"skip-pipeline\0\xff").unwrap();
        drop(feed);
        let mut prefix = [0; 5];
        input.read_exact(&mut prefix).unwrap();
        assert_eq!(&prefix, b"skip-");
        let (mut receive, output) = io::pipe().unwrap();
        let mut child = Command::new("std-child")
            .env_clear()
            .current_dir("/bin")
            .env("PATH", "../blocked:/work:.")
            .arg("--native-echo")
            .stdin(Stdio::from(input))
            .stdout(Stdio::from(output))
            .spawn()
            .unwrap();
        STAGE.store(10, Ordering::Relaxed);
        let mut bytes = Vec::new();
        receive.read_to_end(&mut bytes).unwrap();
        assert_eq!(bytes, b"pipeline\0\xff");
        assert!(child.wait().unwrap().success());
        assert!(
            Command::new("/bin/std-child")
                .arg("--native-echo")
                .output()
                .unwrap()
                .status
                .success()
        );
    }
    assert_eq!(
        Command::new("/bin/missing").spawn().unwrap_err().kind(),
        io::ErrorKind::NotFound
    );
    assert!(
        Command::new("/bin/std-child")
            .current_dir("absent")
            .spawn()
            .is_err()
    );
    assert!(
        Command::new("/bin/std-child")
            .arg("bad\0arg")
            .spawn()
            .is_err()
    );
    STAGE.store(11, Ordering::Relaxed);
    redirected_files();
    fs::remove_dir("/work/std-child").unwrap();
    fs::remove_file("work/child.txt").unwrap();
    fs::remove_dir("work").unwrap();
    done.send(()).unwrap(); watchdog.join().unwrap();
    println!(
        "std-smoke: native subprocess binary args/env, cwd, stdin, concurrent output, PATH, explicit pipeline, shared file stdio, exit/wait/kill passed"
    );
}
