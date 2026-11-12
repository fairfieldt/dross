//! Servo's `read_to_image` returns top-down RGBA8. Oscar takes opaque XRGB words.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PixelError {
    Dimensions,
    Stride,
    Length,
}

#[derive(Clone, Copy)]
pub enum RowOrder {
    TopDown,
    BottomUp,
}

/// Convert a bounded readback without writing outside either image. The caller chooses
/// orientation; do not flip `RenderingContext::read_to_image` a second time.
pub fn rgba_to_xrgb(
    source: &[u8],
    width: usize,
    height: usize,
    stride: usize,
    order: RowOrder,
    destination: &mut [u32],
) -> Result<(), PixelError> {
    if width == 0 || height == 0 || width > 16384 || height > 16384 {
        return Err(PixelError::Dimensions);
    }
    let row = width.checked_mul(4).ok_or(PixelError::Dimensions)?;
    if stride < row {
        return Err(PixelError::Stride);
    }
    let needed = stride
        .checked_mul(height - 1)
        .and_then(|n| n.checked_add(row))
        .ok_or(PixelError::Length)?;
    if source.len() < needed || destination.len() != width * height {
        return Err(PixelError::Length);
    }
    for (y, output) in destination.chunks_exact_mut(width).enumerate() {
        let input_y = match order {
            RowOrder::TopDown => y,
            RowOrder::BottomUp => height - 1 - y,
        };
        for (rgba, pixel) in source[input_y * stride..input_y * stride + row]
            .chunks_exact(4)
            .zip(output)
        {
            *pixel = 0xff00_0000
                | (u32::from(rgba[0]) << 16)
                | (u32::from(rgba[1]) << 8)
                | u32::from(rgba[2]);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn channels_padding_and_orientation() {
        let source = [
            255, 0, 0, 255, 0, 255, 0, 255, 99, 99, 99, 99, 0, 0, 255, 255, 12, 34, 56, 255,
        ];
        let mut pixels = [0; 4];
        rgba_to_xrgb(&source, 2, 2, 12, RowOrder::TopDown, &mut pixels).unwrap();
        assert_eq!(pixels, [0xffff0000, 0xff00ff00, 0xff0000ff, 0xff0c2238]);
        rgba_to_xrgb(&source, 2, 2, 12, RowOrder::BottomUp, &mut pixels).unwrap();
        assert_eq!(pixels, [0xff0000ff, 0xff0c2238, 0xffff0000, 0xff00ff00]);
    }

    #[test]
    fn invalid_readback_does_not_change_destination() {
        let mut pixels = [0x12345678; 4];
        for (source, width, height, stride) in [
            (&[0u8; 15][..], 2, 2, 8),
            (&[0u8; 16][..], 2, 2, 7),
            (&[0u8; 16][..], 0, 2, 8),
            (&[0u8; 16][..], usize::MAX, 2, 8),
        ] {
            assert!(
                rgba_to_xrgb(
                    source,
                    width,
                    height,
                    stride,
                    RowOrder::TopDown,
                    &mut pixels
                )
                .is_err()
            );
            assert_eq!(pixels, [0x12345678; 4]);
        }
    }
}
