//! Validate the fixed kernel PAS input envelope without issuing hardware calls.
#[path="../../../dross/kernel/src/platform/aarch64/qcom_pas_model.rs"]
mod pas;
fn main(){
    let path=std::env::args_os().nth(1).expect("full OEM a630_zap.elf path");
    let bytes=std::fs::read(path).expect("OEM image read");
    let plan=pas::validate_elf(&bytes).expect("fixed OEM PAS13 envelope");
    println!("PAS13 input: ELF={} metadata={} metadata_allocation={} footprint={}",bytes.len(),plan.metadata.len(),pas::METADATA_ALLOCATION,plan.footprint);
    for s in plan.segments{println!("segment{} destination={:#x} file={} memory={}",s.index,s.destination,s.data.len(),s.memory_size);}
    println!("Input validation only; no secure call or authentication performed");
}
