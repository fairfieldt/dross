extern crate dross_host;
mod provider;
#[path = "../../../application/src/children.rs"]
mod children;
use dross_rt::{deadline::{Deadline, Duration}, protocol::{directory, schema}};
unsafe extern "C" { fn ladybird_media_probe(wave: *const u8, wave_size: usize, video: *const u8, video_size: usize) -> i32; }
unsafe extern "C" { fn ladybird_directory_mode_probe() -> i32; }
fn wave() -> Vec<u8> {
    let mut bytes = Vec::new();
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&(36u32 + 480 * 4).to_le_bytes());
    bytes.extend_from_slice(b"WAVEfmt ");
    bytes.extend_from_slice(&16u32.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&2u16.to_le_bytes());
    bytes.extend_from_slice(&48000u32.to_le_bytes());
    bytes.extend_from_slice(&192000u32.to_le_bytes());
    bytes.extend_from_slice(&4u16.to_le_bytes());
    bytes.extend_from_slice(&16u16.to_le_bytes());
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&1920u32.to_le_bytes());
    for _ in 0..480 { bytes.extend_from_slice(&8192i16.to_le_bytes()); bytes.extend_from_slice(&(-8192i16).to_le_bytes()); }
    bytes
}
fn main() {
    dross_c_runtime::link();
    ladybird_native_core::link();
    std::hint::black_box(libimagedecoders_rust::jpegxl_rust_sniff);
    std::hint::black_box(libgc_rust::rust_gc_wake_decommit_worker as extern "C" fn());
    std::hint::black_box(libipc_rust::transport_native::TransportNative::is_open);
    let mut boot = dross_host::take_bootstrap().expect("media probe bootstrap");
    std::thread::Builder::new().name("Media acceptance".into()).stack_size(8 << 20)
        .spawn(move || {
            if dross_host::has_files() {
                assert_eq!(unsafe { ladybird_directory_mode_probe() }, 0);
                // This fixture has no resource bundle; give the launcher's
                // read-only fallback a real, empty resource subtree.
                std::fs::create_dir_all("/resources").unwrap();
            }
            let (fixture, view, microphone) = provider::Fixture::start();
            provider::install_metrics(fixture.metrics.clone());
            let mut view = directory::Client::new(view);
            let rules = [directory::Rule { name: "audio".into(), protocol: schema::PROTOCOL_AUDIO, rights: directory::ENDPOINT_RIGHTS }];
            let mut delegate = || view.delegate(&rules, Deadline::from_now(Duration::from_secs(3))).unwrap().into_endpoint().unwrap();
            let platform_view = delegate();
            let process_view = delegate();
            boot.handles.push(("audio-view".into(), process_view.into_raw()));
            children::install(&mut boot).expect("helper images and audio view");
            ladybird_media_services::audio::install(Some(platform_view), Some(microphone));
            for (_, handle) in boot.handles { let _ = dross_rt::sys::close(handle); }
            let wave = wave();
            let video = include_bytes!("../../../target/upstream/Tests/LibMedia/vp9_in_webm.webm");
            let status = unsafe { ladybird_media_probe(wave.as_ptr(), wave.len(), video.as_ptr(), video.len()) };
            children::shutdown().expect("reap media helpers");
            drop(fixture);
            assert_eq!(status, 0, "native media acceptance");
        }).unwrap().join().unwrap();
    println!("ladybird-media: native playback/capture, actual Audio/Media/Video service IPC and decode passed");
    dross_c_runtime::finish();
}
