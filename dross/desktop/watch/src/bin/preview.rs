// SPDX-License-Identifier: GPL-2.0-only
//! Host visual preview generator for `oscar-watch`: renders every watch screen to 416x416 PNGs.

use std::{fs::File, io::BufWriter, path::PathBuf};

use hoki_hw::protocol::{AudioTelemetry, ButtonId, HapticPattern, InputEvent, PmicTelemetry};
use oscar_watch::{
    gfx::{Surface, WATCH_SIZE},
    ui::{Screen, WatchState},
};

fn save_png(path: &PathBuf, surface: &Surface) {
    let file = File::create(path).expect("create png");
    let mut enc = png::Encoder::new(BufWriter::new(file), surface.width as u32, surface.height as u32);
    enc.set_color(png::ColorType::Rgb);
    enc.set_depth(png::BitDepth::Eight);
    let mut writer = enc.write_header().expect("png header");
    let mut rgb_bytes = Vec::with_capacity(surface.width * surface.height * 3);
    for &px in &surface.pixels {
        rgb_bytes.push(((px >> 16) & 0xff) as u8);
        rgb_bytes.push(((px >> 8) & 0xff) as u8);
        rgb_bytes.push((px & 0xff) as u8);
    }
    writer.write_image_data(&rgb_bytes).expect("png data");
}

fn main() {
    let out_dir = std::env::args()
        .nth(1)
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("watch-preview"));
    std::fs::create_dir_all(&out_dir).expect("create out_dir");

    let mut st = WatchState::new();
    st.update_telemetry(PmicTelemetry {
        rtc_epoch_secs: 1_797_070_170, // 2026-12-12 10:09:30 SAT
        soc_pct: 84,
        hw_present: true,
        charging: true,
        pon_keys: 0,
        vbatt_mv: 4185,
        ibatt_ma: -185,
        temp_deci_c: 296,
        haptics_count: 5,
        last_status: 0,
    });
    st.gpio_hw = true;
    st.touch_hw = true;
    st.touch_bus = 4;
    st.brightness_hw = true;
    st.brightness_pct = 80;
    st.update_audio(AudioTelemetry {
        adsp_online: true,
        lsm_ready: false,
        mic_live: true,
        capture_on: true,
        listen_armed: true,
        voice_active: true,
        speaker_live: true,
        wcnss_online: true,
        bt_hci_ok: false,
        nfc_ok: true,
        bg_online: false,
        stage: 5,
        dbfs_neg: 24,
        rms_level: 1850,
        peak_level: 4120,
        wake_count: 2,
        frame_count: 140,
        wcnss_ver: [1, 5, 1, 2],
        nfc_nci_ver: 0x20,
        nfc_mfr_id: 0x04,
        tfa_rev: 0x0b97,
        tfa_status: 0xd85e,
        bars: [12, 18, 26, 48, 65, 82, 74, 52, 34, 28, 44, 70, 88, 64, 38, 22],
    });
    st.sw_elapsed_ms = 74_300;
    st.sw_running = true;
    st.haptic_last = HapticPattern::Heartbeat;
    st.haptic_anim_ms = 240;
    st.haptic_focus = 2;
    st.buttons_down[1] = true;
    st.button_press_count = [2, 5, 1, 0];

    // Add a sample touch spiral for the Touch demo preview
    st.screen = Screen::Touch;
    for i in 0..40 {
        let t = (i as f32) * 0.25;
        let x = (208.0 + (22.0 + t * 8.0) * oscar_watch::math::cos_f32(t)) as u16;
        let y = (208.0 + (22.0 + t * 8.0) * oscar_watch::math::sin_f32(t)) as u16;
        let _ = st.handle_input(InputEvent::TouchMove { slot: 0, x, y, pressure: 48 });
    }
    let _ = st.handle_input(InputEvent::Button { id: ButtonId::Crown, pressed: true });

    let mut surf = Surface::new(WATCH_SIZE, WATCH_SIZE);
    let cases = [
        ("01-watch-face.png", Screen::WatchFace),
        ("02-launcher-honeycomb.png", Screen::Launcher),
        ("03-stopwatch.png", Screen::Stopwatch),
        ("04-haptics.png", Screen::Haptics),
        ("05-battery.png", Screen::Battery),
        ("06-touch.png", Screen::Touch),
        ("07-hardware.png", Screen::Hardware),
        ("08-display-bezel.png", Screen::DisplayTest),
        ("09-mic-listen.png", Screen::Mic),
        ("10-system.png", Screen::System),
    ];

    for (name, screen) in cases {
        st.screen = screen;
        st.render(&mut surf);
        let p = out_dir.join(name);
        save_png(&p, &surf);
        println!("rendered {}", p.display());
    }
}
