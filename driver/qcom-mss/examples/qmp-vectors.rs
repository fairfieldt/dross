use qcom_mss::{Result, qmp::*};
use std::{cell::RefCell, path::PathBuf, rc::Rc};
struct Io(Rc<RefCell<Vec<u32>>>);
impl Registers for Io {
    fn read32(&mut self, o: u32) -> Result<u32> {
        Ok(self.0.borrow()[o as usize / 4])
    }
    fn write32(&mut self, o: u32, v: u32) -> Result<()> {
        self.0.borrow_mut()[o as usize / 4] = v;
        Ok(())
    }
    fn barrier(&mut self) {}
    fn kick(&mut self) -> Result<()> {
        Ok(())
    }
}
fn main() {
    let out = PathBuf::from(std::env::args().nth(1).unwrap());
    let b = Rc::new(RefCell::new(vec![0u32; 0x400 / 4]));
    b.borrow_mut()[..16]
        .copy_from_slice(&[MAGIC, 1, 0, UP, DOWN, UP, DOWN, 128, 0x80, DOWN, DOWN, DOWN, DOWN, 128, 0x100, 0]);
    let mut m = unsafe { Mailbox::new(Io(b.clone())) };
    m.step(0).unwrap();
    let bytes: Vec<_> = b.borrow()[0x24 / 4..0x3c / 4].iter().flat_map(|w| w.to_le_bytes()).collect();
    std::fs::write(out.join("rust-init.bin"), bytes).unwrap();
    b.borrow_mut()[0x28 / 4] = UP;
    m.step(1).unwrap();
    b.borrow_mut()[0x30 / 4] = UP;
    m.step(2).unwrap();
    m.step(3).unwrap();
    let bytes: Vec<_> = b.borrow()[0x100 / 4..0x164 / 4].iter().flat_map(|w| w.to_le_bytes()).collect();
    std::fs::write(out.join("rust-packet.bin"), bytes).unwrap();
    // Complete the real first transaction before the second typed client.
    b.borrow_mut()[0x100 / 4] = 0;
    m.step(4).unwrap();
    m.begin_checked(Load::AdspLoadOn,5,||Ok(())).unwrap();
    m.step(6).unwrap();
    let bytes: Vec<_> = b.borrow()[0x100 / 4..0x164 / 4].iter().flat_map(|w| w.to_le_bytes()).collect();
    std::fs::write(out.join("rust-adsp-packet.bin"),bytes).unwrap();
}
