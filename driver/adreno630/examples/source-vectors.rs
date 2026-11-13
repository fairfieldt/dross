fn main() {
    print!("BW 00000000");
    for word in adreno630::hfi::bandwidth_table() {
        print!(" {word:08x}");
    }
    println!();
    let buffer = adreno630::pm4::Buffer::new(0x100000, 1 << 20).unwrap();
    for count in [1, 2, 3, 7, 16, 31, 64, 127, 128, 255, 256, 511, 512, 1013, 1024, 16381] {
        let values = vec![0; count];
        let mut out = vec![0; count + 3];
        adreno630::pm4::write(buffer, 0, &values, &mut out).unwrap();
        println!("PM4 {count} {:08x}", out[0]);
    }
    for (base,words) in [(0x1_12345ff8,2),(0x2000000,0xfffff)] {
        let mut out = [0;4];
        adreno630::pm4::indirect(adreno630::pm4::Buffer::new(base, u64::from(words)*4).unwrap(),0,words,&mut out).unwrap();
        print!("IB");for word in out {print!(" {word:08x}");}println!();
    }
}
