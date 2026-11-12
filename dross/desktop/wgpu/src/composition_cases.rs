//! Deterministic headless scene input shared by CPU/model and Root-only GPU probes.
use anyhow::{Result, ensure};
use oscar_desktop::{
    canvas::{Canvas, Rect},
    protocol::{Input, Message, Packet},
    server::Server,
};
pub struct Cases {
    root: u32,
    other: Option<u32>,
    width: u32,
    height: u32,
    pixels: Vec<u32>,
}
fn create(server: &mut Server, client: u32, w: u32, h: u32) -> Result<u32> {
    server
        .request(
            client,
            Packet::new(
                1,
                0,
                Message::CreateShared {
                    width: w,
                    height: h,
                    title: "Probe café 🦀".into(),
                },
            ),
        )
        .iter()
        .find(|d| matches!(d.packet.message, Message::CreatedShared { .. }))
        .map(|d| d.packet.window)
        .ok_or_else(|| anyhow::anyhow!("create"))
}
fn pattern(w: u32, h: u32, seed: u32) -> Vec<u32> {
    (0..w * h)
        .map(|i| 0xa5000000 | (i.wrapping_mul(7919).wrapping_add(seed) & 0xffffff))
        .collect()
}
impl Cases {
    pub fn new(server: &mut Server) -> Result<Self> {
        let root = create(server, 1, 241, 201)?;
        server.request(
            1,
            Packet::new(
                2,
                root,
                Message::SetResizable {
                    min_width: 120,
                    min_height: 80,
                },
            ),
        );
        Ok(Self {
            root,
            other: None,
            width: 241,
            height: 201,
            pixels: pattern(241, 201, 0),
        })
    }
    pub fn advance(&mut self, server: &mut Server, step: u32) -> Result<()> {
        if step == 2 || step == 8 || step == 17 {
            if let Some(id) = self.other.take() {
                server.request(2, Packet::new(step, id, Message::Close));
            }
            let (w, h) = if step == 17 { (145, 113) } else { (180, 120) };
            let id = create(server, 2, w, h)?;
            let words = pattern(w, h, step);
            server
                .present_shared(2, id, step, |p| p.copy_from_slice(&words))
                .map_err(|e| anyhow::anyhow!("other {e:?}"))?;
            self.other = Some(id);
        }
        if step == 4 {
            server.request(
                1,
                Packet::new(
                    step,
                    self.root,
                    Message::SetTitleMask {
                        title: "Coverage".into(),
                        width: 32,
                        height: 8,
                        mask: (0..=255).collect(),
                    },
                ),
            );
        }
        if step == 5 {
            if let Some(id) = self.other.take() {
                server.request(2, Packet::new(step, id, Message::Close));
            }
        }
        if step == 6 {
            let (x, y, w, _) = server.window_rect(self.root).unwrap();
            server.input(Input::Pointer {
                x: x + w as i32 - 1,
                y: y + 50,
                down: false,
            });
            server.input(Input::Pointer {
                x: x + w as i32 - 1,
                y: y + 50,
                down: true,
            });
            let out = server.input(Input::Pointer {
                x: x + w as i32 + 23,
                y: y + 50,
                down: true,
            });
            let offer = out
                .iter()
                .find_map(|d| {
                    if let Message::Configure {
                        generation,
                        width,
                        height,
                    } = d.packet.message
                    {
                        Some((generation, width, height))
                    } else {
                        None
                    }
                })
                .ok_or_else(|| anyhow::anyhow!("resize offer"))?;
            self.width = offer.1;
            self.height = offer.2;
            self.pixels = pattern(self.width, self.height, step);
            server
                .present_configured(1, self.root, step, offer.0, |p| {
                    p.copy_from_slice(&self.pixels)
                })
                .map_err(|e| anyhow::anyhow!("resize {e:?}"))?;
            server.input(Input::Pointer {
                x: x + w as i32 + 23,
                y: y + 50,
                down: false,
            });
        }
        if step == 7 {
            let (x, y, _, _) = server.window_rect(self.root).unwrap();
            server.input(Input::Pointer {
                x: x + 20,
                y: y + 8,
                down: false,
            });
            server.input(Input::Pointer {
                x: x + 20,
                y: y + 8,
                down: true,
            });
            server.input(Input::Pointer {
                x: 0,
                y: 0,
                down: true,
            });
            server.input(Input::Pointer {
                x: 0,
                y: 0,
                down: false,
            });
        }
        if step == 11 {
            server.input(Input::Pointer {
                x: server.dimensions().0 as i32 - 1,
                y: 0,
                down: false,
            });
        }
        if step == 0 {
            server
                .present_shared(1, self.root, step, |p| p.copy_from_slice(&self.pixels))
                .map_err(|e| anyhow::anyhow!("first {e:?}"))?;
        } else {
            // Overlapping, clipped and empty damage deliberately exercise union
            // readback without changing any pixel outside the advertised union.
            let x = (step * 13 % (self.width - 12)) as i32;
            let y = (step * 7 % (self.height - 16)) as i32;
            let rects = [
                Rect::new(x, y, 8, 16),
                Rect::new(x + 4, y + 3, 8, 10),
                Rect::new(-3, -2, 6, 5),
                Rect::new(i32::MAX, 0, 2, 2),
            ];
            for rect in rects {
                let r = rect.intersect(Rect::new(0, 0, self.width, self.height));
                for py in r.y..r.y + r.h as i32 {
                    for px in r.x..r.x + r.w as i32 {
                        self.pixels[(py as u32 * self.width + px as u32) as usize] =
                            0xa5000000 | (step * 12345 & 0xffffff);
                    }
                }
            }
            server
                .present_damage(1, self.root, step, &rects, |at, out| {
                    out.copy_from_slice(&self.pixels[at..at + out.len()])
                })
                .map_err(|e| anyhow::anyhow!("cell {e:?}"))?;
        }
        ensure!(
            self.pixels.len() == (self.width * self.height) as usize,
            "fixture source size"
        );
        Ok(())
    }
}
pub fn reference(server: &Server) -> Canvas {
    let (w, h) = server.dimensions();
    let mut c = Canvas::new(w, h).unwrap();
    server.paint_reference(&mut c);
    c
}
