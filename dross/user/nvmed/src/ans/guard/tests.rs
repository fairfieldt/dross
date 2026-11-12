use super::*;
use crate::ans::capsule::decode as capsule;
fn binding() -> Binding {
    Binding {
        boot: 1,
        custody: 2,
        fdt: [3; 4],
        adt: [4; 4],
    }
}
struct Model;
impl Source for Model {
    fn snapshot(
        &mut self,
        binding: Binding,
        sequence: u64,
        deadline: u64,
    ) -> Result<Snapshot, Error> {
        Ok(Snapshot {
            binding,
            sequence,
            observed_ms: 1,
            expires_ms: deadline,
            clock_scope: CLOCK_SCOPE,
            owner_epoch: binding.custody,
            power: [255; 5],
        })
    }
}
#[test]
fn raw_power_and_identity_checks_are_terminal() {
    for i in 0..5 {
        for bit in [0, 4, 10, 11, 28, 31] {
            let mut g = Gate::new(binding(), 1, 100).unwrap();
            let mut s = g.fetch(&mut Model).unwrap();
            s.power[i] ^= 1 << bit;
            assert_eq!(g.check(s, 1), Err(Error::Power));
            assert!(g.fetch(&mut Model).is_err());
        }
    }
    for which in 0..7 {
        let mut g = Gate::new(binding(), 1, 100).unwrap();
        let mut s = g.fetch(&mut Model).unwrap();
        match which {
            0 => s.binding.boot += 1,
            1 => s.binding.adt[0] += 1,
            2 => s.binding.fdt[0] += 1,
            3 => s.sequence += 1,
            4 => s.owner_epoch += 1,
            5 => s.clock_scope = 0,
            _ => s.expires_ms = 1,
        }
        assert!(g.check(s, 1).is_err());
        assert!(g.fetch(&mut Model).is_err());
    }
    let mut g = Gate::new(binding(), 1, 100).unwrap();
    let mut s = g.fetch(&mut Model).unwrap();
    s.power = [0x3ff; 5];
    assert_eq!(g.check(s, 1), Ok(()));
    assert_eq!(g.check(s, 1), Err(Error::Sequence));
}
#[test]
fn wire_sizes_endianness_and_replay() {
    let mut g = Gate::new(binding(), 1, 100).unwrap();
    let s = g.fetch(&mut Model).unwrap();
    let d = s.encode();
    assert_eq!(Snapshot::decode(&d), Ok(s));
    for n in 0..REPLY_BYTES {
        assert_eq!(Snapshot::decode(&d[..n]), Err(Error::Transport));
    }
    let mut bad = d;
    bad[0] ^= 1;
    assert_eq!(Snapshot::decode(&bad), Err(Error::Transport));
    let mut bad = d;
    bad[16 * 8 + 7] = 1;
    assert_eq!(Snapshot::decode(&bad), Err(Error::Transport));
    assert_eq!(request(binding(), 1, 101).len(), REQUEST_BYTES);
    g.check(s, 1).unwrap();
    let _fresh = g.fetch(&mut Model).unwrap();
    assert_eq!(g.check(s, 1), Err(Error::Sequence));
}
#[test]
fn capsule_rejects_legacy_missing_or_duplicate_lanes() {
    use dross_rt::{Handle, bootstrap::Bootstrap};
    let text = "@control\n@boot\n@asc\n@sart\n@guard\nprofile 0x8112067c\nversion 2\nboot 1\ncustody 2\nfdt0 3\nfdt1 3\nfdt2 3\nfdt3 3\nadt0 4\nadt1 4\nadt2 4\nadt3 4\n";
    let parse = |v: &str| {
        Bootstrap::parse(
            v.as_bytes(),
            &[Handle(1), Handle(2), Handle(3), Handle(4), Handle(5)],
        )
    };
    assert_eq!(capsule(&parse(text)), Ok(binding()));
    for (a, b) in [
        ("version 2", "version 1"),
        ("@guard", "@sart"),
        ("adt3 4", "adt2 4"),
        ("fdt3 3", "fdt3 bad"),
        ("boot 1", "boot 0"),
    ] {
        assert_eq!(capsule(&parse(&text.replace(a, b))), Err(Error::Binding));
    }
}

#[test]
fn stable_guard_words_and_single_pending_request() {
    let mut g = Gate::new(binding(), 1, 100).unwrap();
    let mut s = g.fetch(&mut Model).unwrap();
    s.power = [0x3ff; 5];
    g.check(s, 1).unwrap();
    let s = g.fetch(&mut Model).unwrap();
    assert_eq!(g.check(s, 1), Err(Error::Power));
    let mut g = Gate::new(binding(), 1, 100).unwrap();
    let first = g.fetch(&mut Model).unwrap();
    assert_eq!(g.fetch(&mut Model), Err(Error::Sequence));
    assert!(g.check(first, 1).is_err());
}
