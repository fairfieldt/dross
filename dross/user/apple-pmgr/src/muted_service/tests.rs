use super::*;
struct R {
    stores: usize,
}
impl Registers for R {
    fn now(&mut self) -> u64 {
        100
    }
    fn read(&mut self, _: usize) -> Result<u32, crate::engine::Fault> {
        Ok(255)
    }
    fn write(&mut self, _: usize, _: u32) -> Result<(), crate::engine::Fault> {
        self.stores += 1;
        Ok(())
    }
    fn wait(&mut self) {}
}
struct B {
    failure: Fault,
    opens: usize,
    retained: [u64; 3],
}
impl Backend<R> for B {
    type Owner = ();
    fn open(&mut self, _: Request) -> Result<(), Fault> {
        self.opens += 1;
        self.retained = [7, 8, 9];
        Err(self.failure)
    }
    fn run(
        &mut self,
        _: &mut (),
        _: &mut Engine<R>,
        _: Request,
    ) -> (Result<[u32; 2], Fault>, bool, Capture) {
        panic!("no run after failed open")
    }
}
#[test]
fn failed_initialization_consumes_attempt_retains_custody_and_keeps_read_controls() {
    for failure in [Fault::Binding, Fault::Deadline] {
        let mut a = Attempt::new();
        let mut b = B {
            failure,
            opens: 0,
            retained: [0; 3],
        };
        let mut e = Engine::new(R { stores: 0 });
        let r = Request {
            boot: 7,
            session: 1,
            deadline: 1000,
        };
        assert_eq!(a.execute(&mut b, &mut e, r).0, Err(failure));
        assert!(a.used());
        assert_eq!(b.retained, [7, 8, 9]);
        assert_eq!(b.opens, 1);
        assert_eq!(a.execute(&mut b, &mut e, r).0, Err(Fault::Reused));
        assert_eq!(b.opens, 1);
        for domain in [
            crate::Domain::Gpio,
            crate::Domain::I2c1,
            crate::Domain::PcieGp,
        ] {
            let observation = e.read(domain).unwrap();
            assert_eq!(observation.raw, 255);
            assert!(observation.uncertain);
            assert!(e.ensure_on(domain, 1000).is_err());
        }
        assert_eq!(e.registers().stores, 0);
    }
}
