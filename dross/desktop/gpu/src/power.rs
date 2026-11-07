//! Optional private compositor lifecycle. The native loop retains the window
//! server and client channels; only Vulkan/output objects cross this boundary.
use dross_rt::{Error, Handle, bootstrap::Bootstrap, sys};
use oscar_desktop::server::Server;
use oscar_desktop_gpu::power_protocol::{
    self as protocol, Failure, Lifecycle, Machine, REPLY_BYTES, Request, State,
};
use oscar_desktop_gpu::{Frame, Renderer, TOTAL_PIXELS, Turns};
use oscar_desktop_native::{scanout::Scanout, windowd::Display};

struct Config {
    width: u32,
    height: u32,
    logical: (u32, u32),
    bus: Option<u32>,
    clockwise: bool,
}
struct Output {
    config: Config,
    // This original endpoint survives leases. Each Scanout owns a duplicate.
    display_channel: Handle,
    renderer: Option<Renderer>,
    scanout: Option<Scanout>,
    frame: Frame,
    turns: Turns,
    unknown_lease: bool,
}
impl Output {
    fn open(&mut self) -> Result<(), Failure> {
        let c = &self.config;
        assert!(self.renderer.is_none() && self.scanout.is_none());
        let renderer = if c.clockwise {
            Renderer::new_rotated(c.logical.0, c.logical.1, c.bus, None)
        } else {
            Renderer::new(c.width, c.height, c.bus, None)
        }
        .map_err(|error| {
            eprintln!("windowd power: renderer construction: {error:#}");
            Failure {
                status: -12,
                state: State::Paused,
            }
        })?;
        eprintln!("windowd graphics: {}", renderer.device_name);
        self.renderer = Some(renderer);
        let channel = match sys::dup(self.display_channel, dross_abi::rights::ALL) {
            Ok(channel) => channel,
            Err(error) => {
                // No display request was sent. The newly constructed renderer
                // has submitted nothing and may be discarded safely.
                drop(self.renderer.take());
                eprintln!("windowd power: display endpoint duplicate: {error:?}");
                return Err(Failure {
                    status: -12,
                    state: State::Paused,
                });
            }
        };
        let output = match Scanout::acquire(channel) {
            Ok(output) => output,
            Err(error) => {
                // Acquire can fail after the driver accepted ownership. Its
                // reply/lease is then uncertain; never send a new acquisition
                // or claim a safe pause on this endpoint.
                self.unknown_lease = true;
                eprintln!("windowd power: display acquisition uncertain: {error:?}");
                return Err(Failure {
                    status: -5,
                    state: State::Uncertain,
                });
            }
        };
        self.scanout = Some(output);
        let output = self.scanout.as_ref().unwrap();
        if output.dimensions() != (c.width, c.height) {
            eprintln!("windowd power: reacquired display dimensions changed");
            return Err(Failure {
                status: -22,
                state: State::Uncertain,
            });
        }
        let (pointer, bytes, pitch) = output.shared_memory();
        unsafe {
            self.renderer
                .as_mut()
                .unwrap()
                .import_output(pointer, bytes, pitch)
        }
        .map_err(|error| {
            eprintln!("windowd power: scanout import: {error:#}");
            Failure {
                status: -5,
                state: State::Uncertain,
            }
        })?;
        eprintln!(
            "windowd scanout: CRTC{} starts at frame{}",
            output.index, output.frame
        );
        Ok(())
    }
    fn render(&mut self, server: &mut Server) -> Result<(), Failure> {
        self.frame.reset();
        server.paint(&mut self.frame).map_err(|error| {
            eprintln!("windowd power: scene recording: {error:?}");
            Failure {
                status: -22,
                state: State::Uncertain,
            }
        })?;
        self.renderer
            .as_mut()
            .unwrap()
            .render(&self.frame)
            .map_err(|error| {
                eprintln!("windowd graphics: {error:#}");
                Failure {
                    status: -5,
                    state: State::Uncertain,
                }
            })?;
        self.scanout
            .as_mut()
            .unwrap()
            .present_ready()
            .map_err(|error| {
                eprintln!("windowd power: scanout present: {error:?}");
                Failure {
                    status: -5,
                    state: State::Uncertain,
                }
            })?;
        Ok(())
    }
    fn pause(&mut self) -> Result<(), Failure> {
        if self.unknown_lease {
            return Err(Failure {
                status: protocol::BUSY,
                state: State::Uncertain,
            });
        }
        if let Some(renderer) = self.renderer.as_mut() {
            renderer.drain().map_err(|error| {
                eprintln!("windowd power: graphics completion uncertain: {error:#}");
                Failure {
                    status: -5,
                    state: State::Uncertain,
                }
            })?;
        }
        if let Some(output) = self.scanout.as_mut() {
            // Keep both Vulkan's imported alias and the original staging map
            // until copy/scanout completion and firmware restore are proven.
            output.release().map_err(|error| {
                eprintln!("windowd power: firmware restore uncertain: {error:?}");
                Failure {
                    status: -5,
                    state: State::Uncertain,
                }
            })?;
            eprintln!(
                "windowd scanout: CRTC{} ends at frame{}, {} completed flips",
                output.index, output.frame, output.presents
            );
        }
        drop(self.renderer.take());
        drop(self.scanout.take());
        eprintln!("windowd power: graphics drained, firmware restore acknowledged");
        Ok(())
    }
}
struct Call<'a> {
    output: &'a mut Output,
    server: &'a mut Server,
}
impl Lifecycle for Call<'_> {
    fn pause(&mut self) -> Result<(), Failure> {
        self.output.pause()
    }
    fn resume(&mut self) -> Result<(), Failure> {
        self.output.open()?;
        self.output.render(self.server)
    }
}
struct Control {
    channel: Option<Handle>,
    pending: Option<[u8; REPLY_BYTES]>,
    machine: Machine,
}
impl Control {
    fn detach(&mut self) {
        if let Some(channel) = self.channel.take() {
            let _ = sys::close(channel);
        }
        self.pending = None;
    }
    fn flush(&mut self) -> bool {
        let Some(packet) = self.pending else {
            return true;
        };
        let Some(channel) = self.channel else {
            return false;
        };
        match sys::channel_write(channel, &packet, &[]) {
            Ok(()) => {
                self.pending = None;
                true
            }
            Err(Error::ShouldWait) => false,
            Err(error) => {
                eprintln!("windowd power: acknowledgement channel closed: {error:?}");
                self.detach();
                false
            }
        }
    }
    fn step(
        &mut self,
        output: &mut Output,
        server: &mut Server,
        display: &mut Display,
    ) -> Result<(), Error> {
        if self.flush()
            && let Some(channel) = self.channel
        {
            let mut bytes = [0; 64];
            let mut handles = [Handle(0); dross_abi::MSG_HANDLES];
            match sys::channel_read(channel, &mut bytes, &mut handles, 0) {
                Ok((n, count)) => {
                    for &handle in &handles[..count] {
                        let _ = sys::close(handle);
                    }
                    let request = (count == 0).then(|| Request::decode(&bytes[..n])).flatten();
                    if let Some(request) = request {
                        let reply = self.machine.handle(request, &mut Call { output, server });
                        eprintln!(
                            "windowd power: seq {} {:?} -> {:?}, status {}, generation {}",
                            request.sequence,
                            request.operation,
                            reply.state,
                            reply.status,
                            reply.generation
                        );
                        self.pending = Some(reply.encode());
                        self.flush();
                    } else {
                        eprintln!("windowd power: invalid private request; channel detached");
                        self.detach();
                    }
                }
                Err(error) if oscar_desktop_native::idle(error) => {}
                Err(error) => {
                    eprintln!("windowd power: private channel detached: {error:?}");
                    self.detach();
                }
            }
        }
        if self.machine.state() == State::Running {
            let Output { renderer, scanout, frame, turns, .. } = output;
            let result = turns.run(renderer.as_mut().unwrap(), frame, server, |_| {
                scanout.as_mut().unwrap().present_ready().map(|_| ())
            });
            match result {
                Ok(turn) => turn.tell(display),
                Err(error) => {
                    eprintln!("windowd power: render failed, resources retained: {error:?}");
                    return Err(Error::NoResources);
                }
            }
        } else {
            // Nothing reaches the screen while paused, and clients keep running: see POWER.md.
            display.scene_taken();
            display.scene_shown();
        }
        Ok(())
    }
}

pub fn run(b: Bootstrap, width: u32, height: u32, bus: Option<u32>, clockwise: bool) -> i32 {
    let Some(display_channel) = b.handle("scanout") else {
        eprintln!("windowd power: private lifecycle requires native scanout");
        return 1;
    };
    let channel = b.handle("power").expect("private power channel");
    let logical = if clockwise {
        (height, width)
    } else {
        (width, height)
    };
    let frame = match Frame::new(logical.0, logical.1) {
        Ok(frame) => frame,
        Err(error) => {
            eprintln!("windowd power: frame: {error:#}");
            return 1;
        }
    };
    let mut output = Output {
        config: Config {
            width,
            height,
            logical,
            bus,
            clockwise,
        },
        display_channel,
        renderer: None,
        scanout: None,
        frame,
        turns: Turns::default(),
        unknown_lease: false,
    };
    if output.open().is_err() {
        if output.pause().is_err() {
            core::mem::forget(output);
        }
        return 1;
    }
    let mut control = Control {
        channel: Some(channel),
        pending: None,
        machine: Machine::new(),
    };
    let code = oscar_desktop_native::windowd::run_with_dimensions_step(
        b,
        TOTAL_PIXELS,
        logical,
        |server, display| control.step(&mut output, server, display),
    );
    control.detach();
    if output.pause().is_err() {
        // Do not run Vulkan/scanout destructors on uncertain GPU access.
        core::mem::forget(output);
        return 1;
    }
    let _ = sys::close(display_channel);
    code
}
