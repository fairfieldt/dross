#![no_std]
#![no_main]
extern crate alloc;
use dross_rt::Handle;
use oscar_netstack3_engine::{Config, Endpoint, Engine, Error};
dross_rt::main!(main);
fn main(_: Handle) -> i32 {
    let config = |last| Config {
        mac: [2, 0, 0, 0, 0, last],
        address: [192, 0, 2, last],
        prefix: 24,
        gateway: None,
        mtu: 1500,
    };
    let mut engines = [
        Engine::new(config(1), 0).unwrap(),
        Engine::new(config(2), 0).unwrap(),
    ];
    let listener = engines[1].create().unwrap();
    let address = Endpoint {
        address: [192, 0, 2, 2],
        port: 20202,
    };
    engines[1].bind(listener, address).unwrap();
    engines[1].listen(listener, 1).unwrap();
    let client = engines[0].create().unwrap();
    assert_eq!(engines[0].tcp_option(client, 1), Ok(7200));
    assert_eq!(engines[0].tcp_option(client, 2), Ok(75));
    assert_eq!(engines[0].tcp_option(client, 3), Ok(9));
    for (option, value) in [(0, 1), (1, 1), (2, 1), (3, 2), (4, 1), (5, 0xb8)] {
        engines[0].set_tcp_option(client, option, value).unwrap();
        assert_eq!(engines[0].tcp_option(client, option), Ok(value));
    }
    for (option, value) in [(1, 0), (1, 32768), (2, 0), (2, 32768), (3, 0), (3, 128)] {
        assert_eq!(
            engines[0].set_tcp_option(client, option, value),
            Err(Error::Invalid)
        );
    }
    assert_eq!(engines[0].connect(client, address), Err(Error::WouldBlock));
    let mut accepted = None;
    let mut probes = 0;
    let mut timed_out = false;
    let mut marked = false;
    for millis in 0..7000 {
        for engine in &mut engines {
            assert!(!engine.pump(millis * 1_000_000).failed);
        }
        for sender in 0..2 {
            for _ in 0..128 {
                let Some(frame) = engines[sender].take_ethernet() else {
                    break;
                };
                if sender == 0 && frame.get(12..14) == Some(&[8, 0]) {
                    assert_eq!(frame[15] & 0xfc, 0xb8);
                    marked = true;
                }
                if millis < 2000 {
                    engines[1 - sender].receive_ethernet(&frame).unwrap();
                } else if sender == 0 {
                    probes += 1;
                }
            }
        }
        if accepted.is_none() {
            accepted = engines[1].accept(listener).ok();
        }
        match engines[0].take_error(client).unwrap() {
            None => {}
            Some(Error::TimedOut) => {
                assert!(millis >= 2000);
                timed_out = true;
                break;
            }
            other => panic!("unexpected TCP error: {:?}", other),
        }
    }
    assert!(accepted.is_some());
    assert!(probes >= 2);
    assert!(marked);
    assert!(timed_out, "keepalive must detect the lost peer");
    dross_rt::println!("keepalive-check: PASS options, bounds, real probes and peer-loss timeout");
    0
}
