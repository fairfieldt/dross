//! Runs the real native adapter against verbatim upstream Servo trait contracts.
//! No WebView, document engine or GPU admission is fabricated here.
extern crate self as servo;
use dpi::PhysicalSize;
use euclid::Size2D;
use euclid::default::Size2D as UntypedSize2D;
pub use image::RgbaImage;
use std::{rc::Rc, sync::Arc};
use surfman::{Connection, Error, Surface, SurfaceTexture};
pub use webrender_api::units::{DeviceIntRect, DevicePixel};
include!("../refresh-trait.rs");
include!("../rendering-trait.rs");
#[path = "../../../desktop/browser/engine/native/context.rs"]
mod context;
use context::NativeRenderingContext;
use glow::HasContext;

fn rect(x: i32, y: i32, width: i32, height: i32) -> DeviceIntRect {
    DeviceIntRect::from_origin_and_size(euclid::point2(x, y), euclid::size2(width, height))
}

fn paint(context: &dyn RenderingContext, color: [f32; 4]) {
    context.prepare_for_rendering();
    let gl = context.glow_gl_api();
    unsafe {
        gl.disable(glow::SCISSOR_TEST);
        gl.clear_color(color[0], color[1], color[2], color[3]);
        gl.clear(glow::COLOR_BUFFER_BIT);
        assert_eq!(gl.get_error(), glow::NO_ERROR);
    }
}

fn main() {
    #[cfg(target_os = "dross")]
    {
        let _ = dross_host::take_bootstrap();
        dross_c_runtime::link();
    }
    assert!(NativeRenderingContext::hardware(PhysicalSize::new(8, 8)).is_err());
    assert!(NativeRenderingContext::software(PhysicalSize::new(0, 8)).is_err());
    let first = NativeRenderingContext::software(PhysicalSize::new(8, 6)).unwrap();
    let second = NativeRenderingContext::software(PhysicalSize::new(4, 3)).unwrap();
    paint(&first, [1.0, 0.0, 0.0, 1.0]);
    paint(&second, [0.0, 1.0, 0.0, 1.0]);
    assert!(first.read_to_image(rect(-1, 0, 1, 1)).is_none());
    assert!(first.read_to_image(rect(0, 0, 0, 1)).is_none());
    assert!(first.read_to_image(rect(7, 0, 2, 1)).is_none());
    let bytes = first.read_to_image(rect(2, 1, 3, 2)).unwrap();
    assert_eq!(bytes.dimensions(), (3, 2));
    assert!(
        bytes
            .as_raw()
            .chunks_exact(4)
            .all(|p| p == [255, 0, 0, 255])
    );
    first.make_current().unwrap();
    let gl = first.glow_gl_api();
    // Non-default pack state and a PBO must survive readback. Two colors
    // distinguish GL's bottom-up rows from the returned top-down image.
    let pbo = unsafe {
        gl.enable(glow::SCISSOR_TEST);
        gl.scissor(0, 0, 8, 2);
        gl.clear_color(0.0, 0.0, 1.0, 1.0);
        gl.clear(glow::COLOR_BUFFER_BIT);
        gl.disable(glow::SCISSOR_TEST);
        let pbo = gl.create_buffer().unwrap();
        gl.bind_buffer(glow::PIXEL_PACK_BUFFER, Some(pbo));
        gl.buffer_data_size(glow::PIXEL_PACK_BUFFER, 1024, glow::STREAM_READ);
        gl.pixel_store_i32(glow::PACK_ALIGNMENT, 8);
        gl.pixel_store_i32(glow::PACK_ROW_LENGTH, 11);
        gl.pixel_store_i32(glow::PACK_SKIP_ROWS, 2);
        gl.pixel_store_i32(glow::PACK_SKIP_PIXELS, 3);
        pbo
    };
    let image = first.read_to_image(rect(0, 0, 8, 6)).unwrap();
    assert_eq!(image.get_pixel(0, 0).0, [255, 0, 0, 255]);
    assert_eq!(image.get_pixel(0, 5).0, [0, 0, 255, 255]);
    unsafe {
        assert_eq!(
            gl.get_parameter_i32(glow::PIXEL_PACK_BUFFER_BINDING) as u32,
            pbo.0.get()
        );
        for (key, value) in [
            (glow::PACK_ALIGNMENT, 8),
            (glow::PACK_ROW_LENGTH, 11),
            (glow::PACK_SKIP_ROWS, 2),
            (glow::PACK_SKIP_PIXELS, 3),
        ] {
            assert_eq!(gl.get_parameter_i32(key), value);
            gl.pixel_store_i32(key, if key == glow::PACK_ALIGNMENT { 4 } else { 0 });
        }
        gl.bind_buffer(glow::PIXEL_PACK_BUFFER, None);
        gl.delete_buffer(pbo);
        assert_eq!(gl.get_error(), glow::NO_ERROR);
    }
    // Hidden-context resize after another context has been used.
    first.resize(PhysicalSize::new(5, 7));
    assert_eq!(first.size(), PhysicalSize::new(5, 7));
    paint(&first, [0.0, 0.0, 1.0, 1.0]);
    first.present();
    assert!(
        first
            .read_to_image(rect(0, 0, 5, 7))
            .unwrap()
            .as_raw()
            .chunks_exact(4)
            .all(|p| p == [0, 0, 255, 255])
    );
    assert!(
        second
            .read_to_image(rect(0, 0, 4, 3))
            .unwrap()
            .as_raw()
            .chunks_exact(4)
            .all(|p| p == [0, 255, 0, 255])
    );
    first.resize(PhysicalSize::new(0, 7));
    assert!(first.take_failure().is_some());
    assert_eq!(first.size(), PhysicalSize::new(5, 7));
    assert!(second.take_failure().is_none());
    drop(second);
    first.make_current().unwrap();
    assert!(first.take_failure().is_none());
    drop(first);
    #[cfg(target_os = "dross")]
    dross_c_runtime::finish();
    println!(
        "servo-context: real native adapter / upstream trait contract PASS (software; no engine)"
    );
}
