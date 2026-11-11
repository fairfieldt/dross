use apple_agx::{
    identity::Identity,
    params::{Calibration, Parameters},
};
fn main() {
    let id = Identity::decode(0x05021000, 10, 4 << 16, 1 << 12, [0x3fa, 0]).unwrap();
    let p = Parameters::new(
        id,
        Calibration {
            max_frequency_khz: 1398000,
            shader_soft_faults: true,
        },
    )
    .unwrap();
    for v in p.bytes() {
        print!("{v:02x}");
    }
    println!();
}
