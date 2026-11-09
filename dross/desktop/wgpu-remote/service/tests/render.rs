//! Exercise the real custom backend and real GPU backend across serialized RPC.
use anyhow::Result;
use dross_rt::owned::OwnedHandle;
use oscar_wgpu_wire::{Request, Response};
use std::sync::{Arc, Mutex};
struct Loopback(Mutex<oscar_wgpu_service::Service>);
impl std::fmt::Debug for Loopback {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SerializedLoopback")
    }
}
impl oscar_wgpu_client::Rpc for Loopback {
    fn call(&self, request: Request, attachment: Option<OwnedHandle>) -> Result<Response> {
        assert!(attachment.is_none());
        let request = oscar_wgpu_wire::codec::decode_request(
            &oscar_wgpu_wire::codec::encode_request(&request)?,
        )?;
        let response = self.0.lock().unwrap().handle(request, None)?;
        oscar_wgpu_wire::codec::decode_response(
            &oscar_wgpu_wire::codec::encode_response(&response)?,
        )
    }
}
#[test]
fn real_gpu_scene_survives_remote_resources_and_batched_commands() {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let adapter = pollster::block_on(instance.request_adapter(&Default::default()))
        .expect("real GPU adapter required");
    let desc = wgpu::DeviceDescriptor {
        required_limits: wgpu::Limits::downlevel_defaults(),
        ..Default::default()
    };
    let (device, queue) = pollster::block_on(adapter.request_device(&desc)).unwrap();
    let service = Arc::new(Loopback(Mutex::new(oscar_wgpu_service::Service::new(
        device,
        queue,
        adapter.get_info(),
        false,
    ))));
    let (device, queue, info) = oscar_wgpu_client::with_rpc(service.clone(), &desc).unwrap();
    let workers: Vec<_> = (0..8)
        .map(|_| {
            let device = device.clone();
            std::thread::spawn(move || {
                for _ in 0..20 {
                    drop(device.create_buffer(&wgpu::BufferDescriptor {
                        label: None,
                        size: 64,
                        usage: wgpu::BufferUsages::COPY_DST,
                        mapped_at_creation: false,
                    }));
                }
            })
        })
        .collect();
    for worker in workers {
        worker.join().unwrap();
    }
    let mut scene = oscar_wgpu::Renderer::with_gpu(oscar_wgpu::Gpu {
        device,
        queue,
        info,
    })
    .unwrap();
    scene.render(0., None).unwrap();
    let pixels = scene.readback().unwrap();
    scene.check(&pixels).unwrap();
    scene.resize(513, 289).unwrap();
    scene.render(0., None).unwrap();
    scene.check(&scene.readback().unwrap()).unwrap();
    drop(scene);
}
