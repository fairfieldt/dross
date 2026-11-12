//! CPU-only instrumentation/format fixture. Never GPU/native performance evidence.
use dross_submit_trace::{begin_callback, emit, scope, submission, Kind};
fn main() {
    let mut original_calls = 0;
    for (frame, shape, request) in [(6, (8, 16), 1001), (124, (640, 480), 1002)] {
        assert!(begin_callback(frame - 2, &[shape]).is_none());
        assert!(begin_callback(frame - 1, &[shape]).is_none());
        let sample = begin_callback(frame, &[shape]).unwrap();
        {
            let _submit = submission(3);
            let _core = scope(Kind::CoreSubmit, 0, 0);
            {
                let _vk = scope(Kind::RawVkSubmit, 0, 0);
                let _ioctl = scope(Kind::Ioctl, 0x4040, 0);
                let _rpc = scope(Kind::Rpc, 11, request);
                {
                    let _phase = scope(Kind::RpcPrepare, 11, request);
                }
                {
                    let _phase = scope(Kind::ExchangePrepare, 11, request);
                }
                let result: Result<(), u32> = {
                    let _phase = scope(Kind::ExchangeRoundtrip, 11, request);
                    original_calls += 1;
                    Err(7)
                };
                assert_eq!(result, Err(7));
                {
                    let _phase = scope(Kind::ExchangeReply, 11, request);
                }
                {
                    let _phase = scope(Kind::RpcReply, 11, request);
                }
            }
            {
                let _maintenance = scope(Kind::Maintenance, 0, 0);
            }
        }
        sample.finish();
    }
    assert_eq!(original_calls, 2);
    emit();
}
