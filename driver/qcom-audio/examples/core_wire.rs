//! Host-only C wire comparison. No APR channel is opened.
use qcom_audio::q6core::{Phase, Query};
fn main() {
    let mut args = std::env::args_os().skip(1);
    let request = args.next().expect("request output");
    let response = args.next().expect("compiled C response input");
    assert!(args.next().is_none());
    let mut query = Query::new(7, 0).unwrap();
    std::fs::write(request, query.take_request(0).unwrap()).unwrap();
    let bytes = std::fs::read(response).unwrap();
    assert_eq!(query.response(1, &bytes), Ok(Some(0xdeadbeef)));
    assert_eq!(query.phase(), Phase::Observed(0xdeadbeef));
    println!("C Q6CORE response decoded; raw AVCS=deadbeef; no readiness/playback claim");
}
