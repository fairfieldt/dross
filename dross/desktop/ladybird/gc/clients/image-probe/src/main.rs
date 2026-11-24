extern crate dross_host;
use libimagedecoders_rust::*;
use std::{ffi::c_void, mem::MaybeUninit};

struct Output {
    pixels: Vec<u8>,
    stride: usize,
    frames: usize,
}

unsafe extern "C" fn allocate(
    context: *mut c_void,
    _: u32,
    buffer: *mut *mut u8,
    stride: *mut usize,
) -> bool {
    let output = unsafe { &mut *context.cast::<Output>() };
    unsafe {
        buffer.write(output.pixels.as_mut_ptr());
        stride.write(output.stride);
    }
    true
}
unsafe extern "C" fn decoded(context: *mut c_void) -> bool {
    unsafe {
        (*context.cast::<Output>()).frames += 1;
    }
    true
}

fn decode_jxl(data: &[u8], expected: &[u8]) {
    assert!(unsafe { jpegxl_rust_sniff(data.as_ptr(), data.len()) });
    let mut info = MaybeUninit::<JPEGXLImageInfo>::uninit();
    let decoder = unsafe { jpegxl_rust_decoder_new(data.as_ptr(), data.len(), info.as_mut_ptr()) };
    assert!(!decoder.is_null());
    let info = unsafe { info.assume_init() };
    assert_eq!((info.width, info.height, info.is_animated), (3, 3, false));
    let mut output = Output {
        pixels: vec![0; info.width * info.height * 4],
        stride: info.width * 4,
        frames: 0,
    };
    assert!(unsafe {
        jpegxl_rust_decode(
            decoder,
            data.as_ptr(),
            data.len(),
            (&raw mut output).cast(),
            allocate,
            decoded,
        )
    });
    assert_eq!(output.frames, 1);
    assert_eq!(output.pixels, expected);
    // Decoder state is intentionally single-use even when the input is valid.
    assert!(!unsafe {
        jpegxl_rust_decode(
            decoder,
            data.as_ptr(),
            data.len(),
            (&raw mut output).cast(),
            allocate,
            decoded,
        )
    });
    unsafe {
        jpegxl_rust_decoder_free(decoder);
    }
    // Truncated prefixes either fail or already contain the complete frame.
    let mut rejected = 0;
    for length in 0..data.len() {
        let mut prefix_info = MaybeUninit::<JPEGXLImageInfo>::uninit();
        let decoder =
            unsafe { jpegxl_rust_decoder_new(data.as_ptr(), length, prefix_info.as_mut_ptr()) };
        if !decoder.is_null() {
            output.pixels.fill(0);
            if unsafe {
                jpegxl_rust_decode(
                    decoder,
                    data.as_ptr(),
                    length,
                    (&raw mut output).cast(),
                    allocate,
                    decoded,
                )
            } {
                assert_eq!(output.pixels, expected);
            } else {
                rejected += 1;
            }
            unsafe {
                jpegxl_rust_decoder_free(decoder);
            }
        } else {
            rejected += 1;
        }
    }
    assert!(rejected > data.len() / 2);
}

fn run() {
    let data = include_bytes!(
        "../../../../target/upstream/Tests/LibWeb/Ref/input/wpt-import/jpegxl/resources/3x3_srgb_lossless.jxl"
    );
    // Pixels from the authenticated upstream WPT PNG reference, in row order.
    let expected = [
        255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 128, 64, 64, 255, 64, 128, 64, 255, 64, 64,
        128, 255, 255, 255, 255, 255, 128, 128, 128, 255, 0, 0, 0, 255,
    ];
    decode_jxl(data, &expected);
    let malformed = include_bytes!(
        "../../../../target/upstream/Tests/LibGfx/test-inputs/bmp/negative-height-int-min.bmp"
    );
    let mut info = MaybeUninit::<BMPImageInfo>::uninit();
    assert!(
        unsafe {
            bmp_rust_decoder_new(
                malformed.as_ptr(),
                malformed.len(),
                false,
                info.as_mut_ptr(),
            )
        }
        .is_null()
    );
    assert!(!unsafe { jpegxl_rust_sniff(std::ptr::null(), 0) });
    let mut jxl_info = MaybeUninit::<JPEGXLImageInfo>::uninit();
    assert!(
        unsafe { jpegxl_rust_decoder_new(std::ptr::null(), 7, jxl_info.as_mut_ptr()) }.is_null()
    );
    println!(
        "ladybird-image: exact JXL pixels, single-use state, truncated inputs and malformed BMP passed"
    );
}

fn main() {
    dross_c_runtime::link();
    std::thread::Builder::new()
        .stack_size(8 * 1024 * 1024)
        .spawn(run)
        .unwrap()
        .join()
        .unwrap();
    dross_c_runtime::finish();
}
