//! Pictures from outside. What comes back is small enough to keep: only what a thumbnail can show.
//! Anything that can't be read is `None`, and its name shows instead.
pub use oscar_image::{MAX_DECODED, MAX_FILE};
use oscar_ui::widgets::{Picture, THUMB_HEIGHT, THUMB_WIDTH};

/// How large a picture is kept: a thumbnail at twice the density.
pub const KEPT_WIDTH: u32 = THUMB_WIDTH * 2;
pub const KEPT_HEIGHT: u32 = THUMB_HEIGHT * 2;

/// Whether it's a format this reads, from what the server says it is.
pub fn readable(media_type: &str) -> bool {
    matches!(media_type, "image/png" | "image/jpeg")
}

/// Reads a picture by what its bytes are, not what it was called.
pub fn decode(bytes: &[u8]) -> Option<Picture> {
    oscar_image::decode(bytes, KEPT_WIDTH, KEPT_HEIGHT)
}
