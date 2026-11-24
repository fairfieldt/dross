unsafe extern "C" { fn ladybird_audio_entry(argc: i32, argv: *mut *mut std::ffi::c_char) -> i32; }
fn main() { ladybird_media_services::run("AudioServer", ladybird_audio_entry); }
