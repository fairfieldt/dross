use std::io::{self,BufRead};
fn main() {
    for line in io::stdin().lock().lines() {
        let hex=line.unwrap(); let b:Vec<u8>=hex.as_bytes().chunks_exact(2).map(|h|u8::from_str_radix(std::str::from_utf8(h).unwrap(),16).unwrap()).collect();
        match oscar_ip_link::decode(&b) {
            Ok(m)=>{let mut out=vec![0;oscar_ip_link::MAX_COALESCED];let encoded=oscar_ip_link::encode(m,&mut out).unwrap();assert_eq!(encoded,b);println!("ok");},
            Err(_)=>println!("invalid"),
        }
    }
}
