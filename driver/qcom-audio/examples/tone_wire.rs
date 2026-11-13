//! Host-only: print every APR packet of the speaker tone sequence, answered as
//! the ADSP answers, for tools/check-tone.py to compare with the compiled C
//! structs. Writes the PCM mapping to the given file. No hardware.
use qcom_audio::tone::{self, Action, Tone};
fn word(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(b[at..at + 4].try_into().unwrap())
}
/// A reply with the phone ADSP's version 1, 8-word header.
fn reply(request: &[u8], kind: u16, token: u32, opcode: u32, payload: &[u8]) -> Vec<u8> {
    let mut p = vec![0u8; 32];
    p[0..2].copy_from_slice(&(0x0081 | kind << 8).to_le_bytes());
    p[2..4].copy_from_slice(&((32 + payload.len()) as u16).to_le_bytes());
    p[4] = request[8];
    p[5] = 4;
    p[6..8].copy_from_slice(&request[10..12]);
    p[8] = request[4];
    p[9] = 5;
    p[10..12].copy_from_slice(&request[6..8]);
    p[12..16].copy_from_slice(&token.to_le_bytes());
    p[16..20].copy_from_slice(&opcode.to_le_bytes());
    p.extend_from_slice(payload);
    p
}
fn main() {
    let pcm_out = std::env::args_os().nth(1).expect("PCM output path");
    let mut t = Tone::new(100).unwrap();
    let mut now = 1;
    while !t.done() {
        now += 10;
        let Some(action) = t.next(now).unwrap() else { panic!("stalled at {:?}", t.stage()) };
        let stage = t.stage();
        match action {
            Action::AmpOn | Action::AmpOff => {
                println!("AMP|{stage:?}|");
                t.amplifier(Ok(()));
            }
            Action::Send(packet) => {
                let b = packet.bytes().to_vec();
                println!("TX|{stage:?}|{}", b.iter().map(|x| format!("{x:02x}")).collect::<String>());
                t.sent(now).unwrap();
                let op = word(&b, 16);
                let token = word(&b, 12);
                let mut basic = op.to_le_bytes().to_vec();
                basic.extend_from_slice(&0u32.to_le_bytes());
                let r = match op {
                    0x0001_0d92 => reply(&b, 1, token, 0x0001_0d93, &0x7654_3210u32.to_le_bytes()),
                    0x0001_0326 => reply(&b, 1, token, 0x0001_0329, &[0, 0, 0, 0, 2, 0, 0, 0]),
                    0x0001_0dab => {
                        let mut p = b[20..32].to_vec();
                        p.extend_from_slice(&[0; 4]);
                        reply(&b, 0, token, 0x0001_0d99, &p)
                    }
                    0x0001_0bdb => reply(&b, 0, 0, 0x0001_0c1c, &[]),
                    _ => reply(&b, 1, token, 0x0001_10e8, &basic),
                };
                t.reply(&r, now).unwrap();
            }
        }
    }
    assert!(t.failure().is_none() && t.rendered() && t.writes_done() as usize == tone::PERIODS);
    let mut pcm = vec![0u8; tone::MAPPING_BYTES];
    tone::fill_pcm(&mut pcm).unwrap();
    std::fs::write(pcm_out, pcm).unwrap();
}
