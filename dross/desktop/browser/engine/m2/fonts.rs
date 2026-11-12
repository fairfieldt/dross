//! Register immutable snapshots of explicit font grants before engine startup.
use crate::font_assets;
use dross_rt::bootstrap::Bootstrap;
use oscar_text::TextSystem;
use std::sync::Arc;

#[derive(Debug)]
pub enum FontError {
    Asset(font_assets::AssetError),
    Registration(servo::NativeFontRegistrationError),
}

pub fn register(boot: &mut Bootstrap, text: &mut TextSystem) -> Result<usize, FontError> {
    let mut count = 0;
    while let Some(asset) = font_assets::take_next(boot).map_err(FontError::Asset)? {
        // Both consumers own immutable snapshots. Servo validates the digest
        // before the same copied bytes are admitted to the native text system.
        let shell_bytes: Arc<[u8]> = Arc::from(asset.bytes.as_slice());
        let identity = servo::register_native_font(asset.bytes, &asset.sha256)
            .map_err(FontError::Registration)?;
        text.register_owned(shell_bytes);
        println!("browser: font asset={} sha256={identity}", asset.name);
        count += 1;
    }
    Ok(count)
}
