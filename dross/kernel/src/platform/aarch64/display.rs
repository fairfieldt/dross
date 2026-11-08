//! Bounded QEMU layout geometry supplied through /chosen/bootargs.
pub const DEFAULT: (u32, u32) = (1280, 800);

pub fn geometry(arguments: &str) -> Option<(u32, u32)> {
    let value = arguments
        .split_ascii_whitespace()
        .find_map(|s| s.strip_prefix("dross.display="))?;
    let (width, height) = value.split_once('x')?;
    let (width, height) = (width.parse::<u32>().ok()?, height.parse::<u32>().ok()?);
    // Match the compositor's minimum screen and maximum surface dimensions; cap allocation at 32 MiB.
    (width >= 320
        && height >= 240
        && width <= 4096
        && height <= 4096
        && width * height <= 8 * 1024 * 1024)
        .then_some((width, height))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn supported_screens() {
        for (w, h) in [(1080, 2340), (2340, 1080), (1280, 800), (800, 1280)] {
            assert_eq!(
                geometry(&format!("other=1 dross.display={w}x{h} tail=2")),
                Some((w, h))
            );
        }
    }

    #[test]
    fn absent_malformed_and_unbounded() {
        for value in [
            "",
            "display=1080x2340",
            "dross.display=0x2340",
            "dross.display=1080x0",
            "dross.display=999999999999x2340",
            "dross.display=4096x4096",
            "dross.display=1x1",
            "dross.display=1080x2340x1",
            "dross.display=1080x",
            "dross.display=2340",
        ] {
            assert_eq!(geometry(value), None, "{value}");
        }
    }
}
