#![cfg(feature = "native-api")]
use qcom_platform::touch_ipc;
#[test]
fn completed_presentation_receipt_requires_exact_panel_and_no_handles() {
    assert!(touch_ipc::ready_record(1080, 2280, 0).is_err());
    assert!(touch_ipc::ready_record(2280, 1080, 1).is_err());
    assert!(touch_ipc::ready_record(1080, 2340, 1).is_ok());
    assert!(touch_ipc::ready_record(1080, 2400, 1).is_err());
    let b = touch_ipc::ready_record(1080, 2280, 1).unwrap();
    assert_eq!(touch_ipc::accept_ready(&b, 0), Ok(1));
    assert!(touch_ipc::accept_ready(&b, 1).is_err());
    for at in [0, 4, 8, 12, 16] {
        let mut bad = b;
        bad[at] ^= 1;
        assert!(touch_ipc::accept_ready(&bad, 0).is_err());
    }
}
