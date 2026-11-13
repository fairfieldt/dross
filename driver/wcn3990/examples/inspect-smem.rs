//! Inspect only GLINK item metadata in a protected, already captured SMEM snapshot.
use std::fs;
use wcn3990::smem::Smem;
fn main() {
    let input = std::env::args().nth(1).expect("protected SMEM snapshot path");
    let bytes = fs::read(input).expect("read snapshot");
    let smem = Smem::parse(&bytes).expect("validated SMEM v11/v12");
    println!("modem partition: {:?}", smem.partition(1).expect("partition bounds"));
    for id in [478, 479, 480] {
        println!("item {id}: {:?}", smem.item(1, id).expect("item bounds"));
    }
}
