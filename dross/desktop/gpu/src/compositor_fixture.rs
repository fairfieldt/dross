//! Finite fixture scene shared by the phone checker and CPU protocol tests.
use anyhow::{Result, anyhow, ensure};
use oscar_desktop::{
    protocol::{Input, Message, Packet},
    server::{Delivery, Server},
};
pub struct Scene {
    pub server: Server,
    first: u32,
    second: u32,
    before: (i32, i32, u32, u32),
    other: (i32, i32, u32, u32),
}
fn request(server: &mut Server, client: u32, packet: Packet) -> Result<Vec<Delivery>> {
    // Exercise the actual bounded OSCR wire codec, although this finite fixture
    // runs clients/server in one process and does not claim native-channel IPC.
    let encoded = packet.encode().map_err(|e| anyhow!("encode {e:?}"))?;
    let decoded = Packet::decode(&encoded).map_err(|e| anyhow!("decode {e:?}"))?;
    let replies = server.request(client, decoded);
    ensure!(
        !replies
            .iter()
            .any(|d| matches!(d.packet.message, Message::Error(_))),
        "OSCR request refused"
    );
    Ok(replies)
}
impl Scene {
    pub fn new(width: u32, height: u32) -> Result<Self> {
        let mut server = Server::new(width, height).map_err(|e| anyhow!("server {e:?}"))?;
        let mut windows = Vec::new();
        for (client, title, width, height) in
            [(1, "Notes", 320u32, 240u32), (2, "Terminal", 160, 96)]
        {
            let replies = request(
                &mut server,
                client,
                Packet::new(
                    1,
                    0,
                    Message::Create {
                        width,
                        height,
                        title: title.into(),
                    },
                ),
            )?;
            let id = replies
                .iter()
                .find(|d| matches!(d.packet.message, Message::Created { .. }))
                .ok_or_else(|| anyhow!("window not created"))?
                .packet
                .window;
            let pixels: Vec<u32> = (0..width * height)
                .map(|i| {
                    if ((i % width) / 16 + (i / width) / 16) & 1 == 0 {
                        0x2468ac
                    } else {
                        0xe0d090
                    }
                })
                .collect();
            let mut serial = 2;
            for (index, part) in pixels.chunks(4096).enumerate() {
                request(
                    &mut server,
                    client,
                    Packet::new(
                        serial,
                        id,
                        Message::Upload {
                            offset: (index * 4096) as u32,
                            pixels: part.to_vec(),
                        },
                    ),
                )?;
                serial += 1;
            }
            let replies = request(
                &mut server,
                client,
                Packet::new(serial, id, Message::Present),
            )?;
            ensure!(
                replies.iter().any(
                    |d| d.packet.window == id && matches!(d.packet.message, Message::FrameDone)
                ),
                "window present not acknowledged"
            );
            windows.push(id);
        }
        let first = windows[0];
        let second = windows[1];
        let before = server
            .window_rect(first)
            .ok_or_else(|| anyhow!("first window geometry"))?;
        let other = server
            .window_rect(second)
            .ok_or_else(|| anyhow!("second window geometry"))?;
        Ok(Self {
            server,
            first,
            second,
            before,
            other,
        })
    }
    pub fn actions(&self) -> [Option<Input>; 4] {
        let (x, y, _, _) = self.before;
        let (other_x, other_y, _, _) = self.other;
        [
            None,
            Some(Input::Pointer {
                x: x + 40,
                y: y + 8,
                down: true,
            }),
            Some(Input::Pointer {
                x: other_x + 40,
                y: other_y + 40,
                down: true,
            }),
            Some(Input::Pointer {
                x: other_x + 40,
                y: other_y + 40,
                down: false,
            }),
        ]
    }
    pub fn check_final(&self) -> Result<()> {
        ensure!(
            self.server.window_count() == 2 && self.server.focused() == Some(self.first),
            "focus/window count mismatch"
        );
        let moved = self
            .server
            .window_rect(self.first)
            .ok_or_else(|| anyhow!("moved window missing"))?;
        let other = self
            .server
            .window_rect(self.second)
            .ok_or_else(|| anyhow!("second window missing"))?;
        ensure!(moved != self.before, "title drag did not move window");
        ensure!(
            moved.0 < other.0 + other.2 as i32
                && other.0 < moved.0 + moved.2 as i32
                && moved.1 < other.1 + other.3 as i32
                && other.1 < moved.1 + moved.3 as i32,
            "windows did not overlap"
        );
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn actual_wire_windows_upload_present_focus_drag_overlap() {
        let mut scene = Scene::new(1080, 2280).unwrap();
        for action in scene.actions().into_iter().flatten() {
            scene.server.input(action);
        }
        scene.check_final().unwrap();
        let image = scene.server.render();
        for color in [0x2468ac, 0xe0d090] {
            assert!(image.pixels().iter().any(|p| p & 0xffffff == color));
        }
    }
}
