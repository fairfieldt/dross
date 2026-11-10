use oscar_desktop::canvas::{Canvas, Rect};

#[test]
fn transparent_resampling_averages_premultiplied_colors() {
    let mut canvas = Canvas::new(1, 1).unwrap();
    canvas.pixels_mut().fill(0xffffff);
    // Transparent red must not produce a red fringe around an opaque black shape.
    canvas.rgba_scaled(
        &[0, 0, 0, 255, 255, 0, 0, 0],
        2,
        1,
        Rect::new(0, 0, 1, 1),
        Rect::new(0, 0, 1, 1),
    );
    assert_eq!(canvas.pixels(), &[0x808080]);
}
#[test]
fn rgba_scaling_clips_and_preserves_background() {
    let mut canvas = Canvas::new(4, 4).unwrap();
    canvas.pixels_mut().fill(0x123456);
    canvas.rgba_scaled(
        &[255, 255, 255, 255, 0, 0, 0, 0],
        2,
        1,
        Rect::new(0, 0, 4, 4),
        Rect::new(1, 1, 2, 2),
    );
    assert_eq!(canvas.pixels()[5], 0xffffff);
    assert_eq!(canvas.pixels()[6], 0x123456);
    assert_eq!(canvas.pixels()[1], 0x123456);
    let before = canvas.pixels().to_vec();
    canvas.rgba_scaled(&[0], 1, 1, Rect::new(0, 0, 4, 4), Rect::new(0, 0, 4, 4));
    assert_eq!(canvas.pixels(), before);
}
