extern crate dross_host;
unsafe extern "C" { fn ladybird_protocol_probe() -> i32; }
fn main() {
    dross_c_runtime::link();
    assert_eq!(unsafe { ladybird_protocol_probe() }, 0);
    println!("ladybird-protocol: HPACK, dynamic QPACK, QUIC HKDF and OpenSSL session passed");
    dross_c_runtime::finish();
}
