unsafe extern "C" { fn ladybird_video_decoder_entry(argc: i32, argv: *mut *mut std::ffi::c_char) -> i32; }
fn main() { ladybird_media_services::run("VideoDecoderServer", ladybird_video_decoder_entry); }
