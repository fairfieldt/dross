//! One snapshot/pack/thread fixture for explicitly selected software or AGX.
use euclid::default::Size2D;
use glow::HasContext;
use surfman::default::{Connection, Context, Device, Surface};
use surfman::{
    ContextAttributeFlags, ContextAttributes, Error, GLApi, GLVersion, SurfaceAccess, SurfaceType,
};

fn context(api: GLApi, hardware: bool) -> (Device, Context) {
    let connection = Connection::with_gl_api(api).unwrap();
    let adapter = if hardware {
        connection.create_hardware_adapter().unwrap()
    } else {
        assert!(matches!(
            connection.create_adapter(),
            Err(Error::NoAdapterFound)
        ));
        assert!(matches!(
            connection.create_hardware_adapter(),
            Err(Error::NoAdapterFound)
        ));
        connection.create_software_adapter().unwrap()
    };
    let device = connection.create_device(&adapter).unwrap();
    assert!(device.connection().create_adapter().is_ok());
    let descriptor = device
        .create_context_descriptor(&ContextAttributes {
            version: GLVersion::new(3, if api == GLApi::GL { 2 } else { 0 }),
            flags: ContextAttributeFlags::ALPHA
                | ContextAttributeFlags::DEPTH
                | ContextAttributeFlags::STENCIL,
        })
        .unwrap();
    let context = device.create_context(&descriptor, None).unwrap();
    assert!(device.context_surface_info(&context).unwrap().is_none());
    (device, context)
}

fn pixels(device: &Device, context: &Context, surface: &mut Surface, color: [u8; 4]) {
    let info = device.surface_info(surface);
    let data = device.lock_surface_data(context, surface).unwrap();
    assert_eq!(data.stride, info.size.width as usize * 4);
    assert_eq!(data.data.len(), data.stride * info.size.height as usize);
    assert!(data.data.chunks_exact(4).all(|pixel| pixel == color));
}

fn receive(surface: Surface, api: GLApi, color: [u8; 4], hardware: bool) -> Surface {
    let (device, mut context) = context(api, hardware);
    let size = device.surface_info(&surface).size;
    let texture = device
        .create_surface_texture(&mut context, surface)
        .unwrap_or_else(|(error, _)| panic!("{error:?}"));
    let gl = unsafe {
        glow::Context::from_loader_function(|name| device.get_proc_address(&context, name))
    };
    let framebuffer = unsafe { gl.create_framebuffer().unwrap() };
    let mut bytes = vec![0; size.width as usize * size.height as usize * 4];
    unsafe {
        gl.bind_framebuffer(glow::FRAMEBUFFER, Some(framebuffer));
        gl.framebuffer_texture_2d(
            glow::FRAMEBUFFER,
            glow::COLOR_ATTACHMENT0,
            glow::TEXTURE_2D,
            device.surface_texture_object(&texture),
            0,
        );
        assert_eq!(
            gl.check_framebuffer_status(glow::FRAMEBUFFER),
            glow::FRAMEBUFFER_COMPLETE
        );
        gl.pixel_store_i32(glow::PACK_ALIGNMENT, 1);
        gl.read_pixels(
            0,
            0,
            size.width,
            size.height,
            glow::RGBA,
            glow::UNSIGNED_BYTE,
            glow::PixelPackData::Slice(Some(&mut bytes)),
        );
        gl.finish();
        assert_eq!(gl.get_error(), glow::NO_ERROR);
        assert!(bytes.chunks_exact(4).all(|pixel| pixel == color));
        gl.bind_framebuffer(glow::FRAMEBUFFER, None);
        gl.delete_framebuffer(framebuffer);
    }
    let surface = device
        .destroy_surface_texture(&mut context, texture)
        .unwrap_or_else(|(error, _)| panic!("{error:?}"));
    device.destroy_context(&mut context).unwrap();
    surface
}

pub fn run(hardware: bool) {
    // The hardware acceptance process must never convert a failed/unknown
    // operation into normal process retirement or release its surface custody.
    if hardware {
        std::panic::set_hook(Box::new(|error| {
            use std::io::Write;
            let _ = writeln!(
                std::io::stderr(),
                "native-surfman: GPU_CUSTODY_RETAINED {error}"
            );
            loop {
                std::thread::park();
            }
        }));
    }
    let boot = dross_host::take_bootstrap();
    if hardware {
        dross_native_honeykrisp::initialize(&boot.expect("explicit native GPU bootstrap"))
            .expect("fresh delegated native GPU connection");
    } else {
        assert!(dross_native_honeykrisp::device().is_none());
    }
    for api in [GLApi::GL, GLApi::GLES] {
        let (device, mut context) = context(api, hardware);
        let gl = unsafe {
            glow::Context::from_loader_function(|name| device.get_proc_address(&context, name))
        };
        for (cycle, size) in [
            Size2D::new(37, 23),
            Size2D::new(65, 17),
            Size2D::new(17, 65),
        ]
        .into_iter()
        .enumerate()
        {
            let color = [17 + cycle as u8, 49, 93, 255];
            let surface = device
                .create_surface(
                    &context,
                    SurfaceAccess::GPUCPU,
                    SurfaceType::Generic { size },
                )
                .unwrap();
            let id = device.surface_info(&surface).id;
            device
                .bind_surface_to_context(&mut context, surface)
                .unwrap_or_else(|(error, _)| panic!("{error:?}"));
            let pack = unsafe { gl.create_buffer().unwrap() };
            unsafe {
                gl.disable(glow::DITHER);
                gl.viewport(0, 0, size.width, size.height);
                gl.clear_color(
                    color[0] as f32 / 255.,
                    color[1] as f32 / 255.,
                    color[2] as f32 / 255.,
                    1.,
                );
                gl.clear(
                    glow::COLOR_BUFFER_BIT | glow::DEPTH_BUFFER_BIT | glow::STENCIL_BUFFER_BIT,
                );
                gl.bind_buffer(glow::PIXEL_PACK_BUFFER, Some(pack));
                gl.buffer_data_size(glow::PIXEL_PACK_BUFFER, 16384, glow::STREAM_READ);
                gl.pixel_store_i32(glow::PACK_ALIGNMENT, 8);
                gl.pixel_store_i32(glow::PACK_ROW_LENGTH, 73);
                gl.pixel_store_i32(glow::PACK_SKIP_PIXELS, 2);
                gl.pixel_store_i32(glow::PACK_SKIP_ROWS, 1);
            }
            let mut snapshot = device
                .unbind_surface_from_context(&mut context)
                .unwrap()
                .unwrap();
            assert_eq!(device.surface_info(&snapshot).id, id);
            assert_eq!(device.surface_info(&snapshot).size, size);
            assert!(device.context_surface_info(&context).unwrap().is_none());
            unsafe {
                assert_eq!(gl.get_parameter_i32(glow::PACK_ALIGNMENT), 8);
                assert_eq!(gl.get_parameter_i32(glow::PACK_ROW_LENGTH), 73);
                assert_eq!(gl.get_parameter_i32(glow::PACK_SKIP_PIXELS), 2);
                assert_eq!(gl.get_parameter_i32(glow::PACK_SKIP_ROWS), 1);
                assert_eq!(
                    gl.get_parameter_i32(glow::PIXEL_PACK_BUFFER_BINDING) as u32,
                    pack.0.get()
                );
                gl.bind_buffer(glow::PIXEL_PACK_BUFFER, None);
                gl.delete_buffer(pack);
            }
            pixels(&device, &context, &mut snapshot, color);
            assert!(matches!(
                device.present_surface(&context, &mut snapshot),
                Err(Error::NoWidgetAttached)
            ));
            // Only the exclusive completed snapshot crosses the thread. GL
            // contexts, native pointers and original attachment names stay here.
            snapshot = std::thread::spawn(move || receive(snapshot, api, color, hardware))
                .join()
                .unwrap();
            device.make_context_current(&context).unwrap();
            pixels(&device, &context, &mut snapshot, color);
            device.destroy_surface(&mut context, &mut snapshot).unwrap();
        }
        device.destroy_context(&mut context).unwrap();
    }
    if !hardware {
        assert!(dross_native_honeykrisp::device().is_none());
    }
    println!(
        "native-surfman: GL/GLES completed snapshots, row/state preservation and cross-thread transfer PASS ({})",
        if hardware {
            "zink-honeykrisp"
        } else {
            "software"
        }
    );
    dross_c_runtime::finish();
}
