//! Challenge exchange adapted from the coordinator's disposable native-rpc fixture.
use dross_rt::{Error, abi::rights, bootstrap::Bootstrap, sys};
use std::{
    net::{SocketAddr, UdpSocket},
    time::Duration,
};

pub fn send(boot: &Bootstrap) {
    let original = boot.handle("system").expect("log authority");
    let log = sys::dup(original, rights::READ).expect("read-only log handle");
    sys::close(original).unwrap();
    let peer: SocketAddr = boot.value("receiver").unwrap().parse().unwrap();
    let image_id = boot.value("image-id").unwrap();
    let mut cursor = 0;
    let mut buffer = vec![0; 16 << 10];
    let mut lines = Vec::new();
    loop {
        match sys::log_read_record(log, &mut cursor, &mut buffer) {
            Ok(record) => {
                let line = String::from_utf8_lossy(record.text);
                if line.starts_with("settings-images-check: ")
                    || line.starts_with("init: service oscar-settingsd: ")
                    || line.starts_with("oscar-settingsd: settingsd: serving")
                    || line.starts_with("init: settings-images-check exited with ")
                    || line.starts_with("ramdiskd: ramdiskd: run 1,")
                    || line.starts_with("fsd: format: new ext4 filesystem ")
                {
                    assert!(lines.len() < 96, "too many service-image records");
                    lines.push(format!(
                        "{} {} {line}",
                        record.header.sequence, record.header.monotonic_us
                    ));
                }
            }
            Err(Error::ShouldWait) => break,
            Err(error) => panic!("log cursor {cursor}: {error:?}"),
        }
    }
    sys::close(log).unwrap();
    let frames: Vec<_> = lines
        .iter()
        .enumerate()
        .map(|(index, line)| format!("DROSS-E-1 {image_id} {index}/{}\n{line}", lines.len()))
        .collect();
    let sock = UdpSocket::bind("0.0.0.0:0").expect("native datagram grant");
    sock.set_read_timeout(Some(Duration::from_millis(500)))
        .unwrap();
    let prefix = format!("DROSS-CHALLENGE {image_id} ");
    let mut reply = [0; 128];
    for _ in 0..12 {
        for frame in &frames {
            assert!(frame.len() <= 1200);
            let _ = sock.send_to(frame.as_bytes(), peer);
        }
        if let Ok((n, sender)) = sock.recv_from(&mut reply) {
            if sender != peer {
                continue;
            }
            let Ok(challenge) = std::str::from_utf8(&reply[..n]) else {
                continue;
            };
            let Some(nonce) = challenge.strip_prefix(&prefix) else {
                continue;
            };
            if nonce.len() != 32 || !nonce.bytes().all(|byte| byte.is_ascii_hexdigit()) {
                continue;
            }
            let proof = format!("DROSS-PROOF {image_id} {nonce}");
            for _ in 0..3 {
                sock.send_to(proof.as_bytes(), peer).expect("send proof");
            }
            return;
        }
    }
    panic!("receipt receiver did not respond");
}
