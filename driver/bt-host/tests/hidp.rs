use bt_host::hidp::{Boot, Device, Input, State};

const KEY: [u8; 10] = [0xa1, 1, 2, 0, 4, 0, 0, 0, 0, 0];
const MOUSE: [u8; 5] = [0xa1, 2, 1, 0xf9, 3];

fn ready(device: Device) -> Boot {
    let (mut boot, request) = Boot::start(device, 10);
    assert_eq!(request, [0x70]); // SET_PROTOCOL: BOOT
    assert!(boot.interrupt(&KEY).is_none());
    boot.control(&[0], 20);
    assert_eq!(boot.state(), State::Ready);
    boot
}

#[test]
fn keyboard_mouse_and_combo_have_separate_authority() {
    for (class, device) in [(0x2540, Device::Keyboard), (0x2580, Device::Mouse), (0x25c0, Device::Combo)] {
        assert_eq!(Device::from_class(class), Some(device));
        let boot = ready(device);
        assert_eq!(matches!(boot.interrupt(&KEY), Some(Input::Keyboard([2, 0, 4, 0, 0, 0, 0, 0]))), device != Device::Mouse);
        assert_eq!(matches!(boot.interrupt(&MOUSE), Some(Input::Mouse { buttons: 1, dx: -7, dy: 3, wheel: 0 })), device != Device::Keyboard);
    }
    assert!(Device::from_class(0x0480).is_none());
    assert!(Device::from_class(0x0504).is_none());
    let mouse = ready(Device::Mouse);
    assert!(matches!(mouse.interrupt(&[0xa1, 2, 4, 0, 0, 0xfe]), Some(Input::Mouse { buttons: 4, wheel: -2, .. })));
}

#[test]
fn malformed_and_non_input_reports_do_not_reach_the_seat() {
    let boot = ready(Device::Combo);
    for sdu in [&KEY[..1], &KEY[..9], &[0xa1, 1, 0, 9, 4, 0, 0, 0, 0, 0], &[0xa1, 1, 0, 0, 1, 1, 1, 1, 1, 1],
                &[0xa2, 2, 1, 2, 3], &[0xb1, 2, 1, 2, 3], &[0xa1, 2, 1, 2], &[0xa1, 2, 1, 2, 3, 4, 5], &[0xa1, 3, 1, 2, 3]] {
        assert!(boot.interrupt(sdu).is_none());
    }
    // An ordinary release is not rollover.
    assert!(matches!(boot.interrupt(&[0xa1, 1, 0, 0, 0, 0, 0, 0, 0, 0]), Some(Input::Keyboard(_))));
}

#[test]
fn only_a_timely_control_handshake_enables_input() {
    for (answer, time) in [(&[0x03][..], 10), (&[0, 0], 10), (&[0], 5_010), (&KEY[..], 10)] {
        let (mut boot, _) = Boot::start(Device::Keyboard, 10);
        assert!(boot.interrupt(&[0]).is_none()); // right answer, wrong channel
        boot.control(answer, time);
        assert_eq!(boot.state(), State::Closed);
        boot.control(&[0], time + 1);
        assert!(boot.interrupt(&KEY).is_none());
    }
    let (mut idle, _) = Boot::start(Device::Mouse, 0);
    idle.tick(5000);
    assert_eq!(idle.state(), State::Closed);
    let mut boot = ready(Device::Keyboard);
    boot.control(&[0x15], 21);
    assert_eq!(boot.state(), State::Closed);
    assert!(boot.interrupt(&KEY).is_none());
}
