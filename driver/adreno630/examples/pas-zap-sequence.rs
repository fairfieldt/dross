//! CPU-only comparison with the exact R11 PIL function bodies. No SMC.
#[path = "../../../dross/kernel/src/platform/aarch64/qcom_pas_model.rs"]
mod model;
use qcom_mdt::{Plan,scm::{Outcome,Request}};
use dross_abi::Error;
struct Recorder {calls:usize,fail:usize}
impl model::Operations for Recorder {
    fn call(&mut self,request:Request)->Result<Outcome,Error> {
        if request==Request::Probe64 {return Ok(Outcome::Returned{results:[1,0,0]});}
        print!("PAS");for r in request.registers().unwrap(){print!(" {r:016x}");}println!();
        self.calls+=1;
        Ok(Outcome::Returned{results:[if self.calls==self.fail{7}else{0},0,0]})
    }
    fn stage(&mut self,_:&Plan)->Result<(),Error>{println!("STAGE");Ok(())}
    fn complete_after_definitive_auth(&mut self)->Result<(),Error>{println!("AUTH_OK");Ok(())}
}
fn main(){let mut a=std::env::args().skip(1);let b=std::fs::read(a.next().unwrap()).unwrap();let p=model::validate_elf(&b).unwrap();
    let mut ops=Recorder{calls:0,fail:a.next().unwrap().parse().unwrap()};let _=model::execute(&mut ops,&p,0x88000000);
}
