// SPDX-License-Identifier: GPL-2.0-only
//! Host visual preview generator for `oscar-watch`: renders every watch screen to 416x416 PNGs.

use std::{fs::File, io::BufWriter, path::PathBuf};

use hoki_hw::{
    bt_watch::{BtDeviceClass, BtDeviceInfo, BtState, BtTelemetry, BtTransport},
    chatgpt_voice::{AudioRoute, ChatState, ChatStatus},
    gnss_client::{GPS_STATE_FIX, GpsSnapshot},
    protocol::{
        AudioTelemetry, ButtonId, HapticPattern, InputEvent, PmicTelemetry, WifiLinkStage,
        WifiTelemetry,
    },
};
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

    // Sample Wi-Fi telemetry (online with example.com HTTP & HTTPS 200 OK)
    let mut wifi = WifiTelemetry {
        stage: WifiLinkStage::Online,
        channel: 6,
        rssi_dbm: -52,
        ap_count: 7,
        bssid: [0x24, 0x5A, 0x4C, 0x10, 0x22, 0x33],
        ipv4: [192, 168, 1, 42],
        http_status: 200,
        https_status: 200,
        tx_frames: 248,
        rx_frames: 612,
        ..WifiTelemetry::default()
    };
    wifi.set_ssid("OscarLab-5G");
    wifi.set_note("example.com TLS 1.3 OK");
    st.update_wifi(wifi);

    // Sample Bluetooth 5.0 telemetry + AirPods Pro 3 & Keychron Keyboard
    let pods_addr = [0x22, 0x11, 0x90, 0x38, 0xC1, 0xA4];
    let kbd_addr = [0x66, 0x55, 0x44, 0x26, 0x2C, 0xDC];
    let hrm_addr = [0x99, 0x88, 0x77, 0x33, 0x22, 0x11];
    let mut pods = BtDeviceInfo {
        addr: pods_addr,
        addr_type: 0,
        transport: BtTransport::Classic,
        class: BtDeviceClass::Headset,
        rssi: -46,
        paired: true,
        connected: true,
        ..BtDeviceInfo::default()
    };
    pods.set_name("AirPods Pro 3");
    let mut kbd = BtDeviceInfo {
        addr: kbd_addr,
        addr_type: 1,
        transport: BtTransport::Le,
        class: BtDeviceClass::Keyboard,
        rssi: -58,
        paired: true,
        connected: true,
        ..BtDeviceInfo::default()
    };
    kbd.set_name("Keychron K3 Pro");
    let mut hrm = BtDeviceInfo {
        addr: hrm_addr,
        addr_type: 1,
        transport: BtTransport::Le,
        class: BtDeviceClass::Other,
        rssi: -71,
        paired: false,
        connected: false,
        ..BtDeviceInfo::default()
    };
    hrm.set_name("Polar H10");
    st.update_bt(BtTelemetry {
        state: BtState::Ready,
        wcn3990_online: true,
        scanning: false,
        headset_connected: true,
        headset_audio_live: true,
        keyboard_connected: true,
        passkey_active: false,
        confirm_active: false,
        discovered_count: 3,
        sco_codec: 1,
        last_error: 0,
        passkey: 0,
        local_addr: [0x77, 0x66, 0x55, 0x44, 0x33, 0x22],
        headset_addr: pods_addr,
        keyboard_addr: kbd_addr,
        sco_rx_packets: 1420,
        sco_tx_packets: 1418,
        hid_reports: 64,
        soc_rom_ver: 0x0201,
        soc_patch_ver: 0x0115,
    });
    st.update_bt_devices(vec![pods, kbd, hrm]);

    // Sample GPS 3D Fix snapshot
    st.update_gps(GpsSnapshot {
        fix: true,
        lat_e7: 377_749_200,
        lon_e7: -1_224_194_100,
        alt_dm: 185,
        speed_cms: 120,
        hor_unc_dm: 32,
        sats_in_view: 14,
        sats_used: 9,
        best_cn0: 41,
        utc_ms: 1_797_070_170_000,
        state: GPS_STATE_FIX,
        nmea_count: 128,
    });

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
        ("11-wifi.png", Screen::Wifi),
        ("12-bluetooth.png", Screen::Bluetooth),
        ("13-gps.png", Screen::Gps),
    ];

    for (name, screen) in cases {
        st.screen = screen;
        st.render(&mut surf);
        let p = out_dir.join(name);
        save_png(&p, &surf);
        println!("rendered {}", p.display());
    }

    // 14: ChatGPT Voice device-code login state
    let mut chat_login = ChatStatus {
        state: ChatState::WaitingForUser,
        audio_route: AudioRoute::Watch,
        logged_in: false,
        ..ChatStatus::default()
    };
    chat_login.set_user_code("WXYZ-1234");
    chat_login.set_preview("Enter code on phone or laptop");
    st.update_chat(chat_login);
    st.screen = Screen::ChatGpt;
    st.render(&mut surf);
    let p_login = out_dir.join("14-chatgpt-login.png");
    save_png(&p_login, &surf);
    println!("rendered {}", p_login.display());

    // 15: ChatGPT Voice active speaking state with BT Pods route
    let mut chat_voice = ChatStatus {
        state: ChatState::Speaking,
        audio_route: AudioRoute::BtHeadset,
        logged_in: true,
        ..ChatStatus::default()
    };
    chat_voice.set_preview("It is 68 degrees and sunny in San Francisco.");
    st.uptime_ms = 1_200;
    st.update_chat(chat_voice);
    st.screen = Screen::ChatGpt;
    st.render(&mut surf);
    let p_voice = out_dir.join("15-chatgpt-voice.png");
    save_png(&p_voice, &surf);
    println!("rendered {}", p_voice.display());
}
