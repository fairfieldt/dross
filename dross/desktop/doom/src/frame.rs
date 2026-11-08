//! Keep Doom's fixed rasterizer usable in a smaller or resized window.

pub fn fit(source: &[u32], source_size: (u32, u32), size: (u32, u32), output: &mut Vec<u32>) {
    let (sw, sh) = source_size;
    let (width, height) = size;
    assert!(sw > 0 && sh > 0 && width > 0 && height > 0);
    assert_eq!(source.len(), sw as usize * sh as usize);
    output.resize(width as usize * height as usize, 0);
    output.fill(0xff00_0000);
    let (w, h) = if u64::from(width) * u64::from(sh) <= u64::from(height) * u64::from(sw) {
        (width, (u64::from(width) * u64::from(sh) / u64::from(sw)).max(1) as u32)
    } else {
        ((u64::from(height) * u64::from(sw) / u64::from(sh)).max(1) as u32, height)
    };
    let (left, top) = ((width - w) / 2, (height - h) / 2);
    for y in 0..h {
        let source_row = (u64::from(y) * u64::from(sh) / u64::from(h)) as usize * sw as usize;
        let row = (top + y) as usize * width as usize + left as usize;
        for x in 0..w {
            let column = (u64::from(x) * u64::from(sw) / u64::from(w)) as usize;
            output[row + x as usize] = source[source_row + column];
        }
    }
}

#[cfg(test)]
mod tests {
    use super::fit;

    #[test]
    fn a_narrow_surface_fits_the_picture_without_stretching_or_stale_borders() {
        let source: Vec<_> = (0..16).collect();
        let mut output = vec![0xdead_beef; 8];
        fit(&source, (4, 4), (2, 4), &mut output);
        assert_eq!(output, [0xff00_0000, 0xff00_0000, 0, 2, 8, 10, 0xff00_0000, 0xff00_0000]);
        fit(&source, (4, 4), (4, 2), &mut output);
        assert_eq!(output, [0xff00_0000, 0, 2, 0xff00_0000, 0xff00_0000, 8, 10, 0xff00_0000]);
    }

    #[test]
    fn native_size_preserves_every_pixel() {
        let source: Vec<_> = (0..640 * 400).collect();
        let mut output = Vec::new();
        fit(&source, (640, 400), (640, 400), &mut output);
        assert_eq!(source, output);
    }

    #[test]
    fn the_smallest_surface_is_valid() {
        let mut output = Vec::new();
        fit(&[1, 2, 3, 4], (2, 2), (1, 1), &mut output);
        assert_eq!(output, [1]);
    }
}
