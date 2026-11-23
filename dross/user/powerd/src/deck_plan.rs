//! Checked device dependency order for the LCD Deck suspend profile.
use crate::coordinator::{Participant, Plan};

pub(crate) const WINDOW: u8 = 0;
pub(crate) const TOUCH: u8 = 1;
pub(crate) const WIFI: u8 = 2;
pub(crate) const GPU: u8 = 3;
pub(crate) const USB1: u8 = 4;
pub(crate) const USB0: u8 = 5;

// The wake sequence is GPU, dock xHCI, internal xHCI, optional Wi-Fi,
// touch, window. During quiesce the dock xHCI remains live until last so
// the SSH witness can still see the internal controller's acknowledgement.
pub(crate) const DEVICES: [(u8, &str, [&str; 2]); 6] = [
    (WINDOW, "window", ["WindowPause", "WindowResume"]),
    (TOUCH, "touch", ["TouchPause", "TouchResume"]),
    (WIFI, "wifi", ["WifiPause", "WifiResume"]),
    (GPU, "gpu", ["GpuSuspend", "GpuResume"]),
    (USB1, "usb1", ["Usb1Suspend", "Usb1Resume"]),
    (USB0, "usb0", ["Usb0Suspend", "Usb0Resume"]),
];
const WAKE: [u8; 6] = [GPU, USB0, USB1, WIFI, TOUCH, WINDOW];

pub(crate) fn plan(has_wifi: bool) -> Plan {
    let mut devices = [Participant {
        id: 0,
        quiesce_after: 0,
        resume_after: 0,
        supported: true,
    }; 6];
    let mut len = 0;
    let mut before = 0;
    for (id, _, _) in DEVICES {
        if id == WIFI && !has_wifi {
            continue;
        }
        let position = WAKE.iter().position(|&owner| owner == id).unwrap();
        let resume_after = WAKE[..position]
            .iter()
            .filter(|&&owner| owner != WIFI || has_wifi)
            .fold(0, |mask, &owner| mask | 1 << owner);
        devices[len] = Participant {
            id,
            quiesce_after: before,
            resume_after,
            supported: true,
        };
        len += 1;
        before |= 1 << id;
    }
    Plan::new(&devices[..len]).expect("Deck phase dependencies")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deck_quiesce_and_resume_match_the_hardware_order() {
        let docked = plan(false);
        assert_eq!(docked.quiesce_order(), [WINDOW, TOUCH, GPU, USB1, USB0]);
        assert_eq!(docked.resume_order(), [GPU, USB0, USB1, TOUCH, WINDOW]);
        let with_wifi = plan(true);
        assert_eq!(
            with_wifi.quiesce_order(),
            [WINDOW, TOUCH, WIFI, GPU, USB1, USB0]
        );
        assert_eq!(
            with_wifi.resume_order(),
            [GPU, USB0, USB1, WIFI, TOUCH, WINDOW]
        );
    }
}
