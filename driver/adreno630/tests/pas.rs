//! CPU-only PAS envelope/lifecycle tests. Synthetic metadata is not a signature,
//! and no secure-world instruction or hardware authentication runs here.
#[path = "../../../dross/kernel/src/platform/aarch64/qcom_pas_model.rs"]
mod pas;
use dross_abi::Error;
use qcom_mdt::{
    Plan,
    scm::{Outcome, Request},
};
fn image() -> Vec<u8> {
    let mut b = vec![0u8; pas::ELF_BYTES];
    b[..7].copy_from_slice(b"\x7fELF\x01\x01\x01");
    b[16..20].copy_from_slice(&[2, 0, 0xa4, 0]);
    for (at, value) in [(20, 1u32), (24, 0x5000), (28, 52), (36, 3)] {
        b[at..at + 4].copy_from_slice(&value.to_le_bytes());
    }
    for (at, value) in [(40, 52u16), (42, 32), (44, 3)] {
        b[at..at + 2].copy_from_slice(&value.to_le_bytes());
    }
    for (i, words) in [
        [0u32, 0, 0, 0, 0x94, 0, 0x07000000, 0],
        [0, 0x1000, 0x6000, 0x6000, 0x1988, 0x2000, 0x02200000, 0x1000],
        [1, 0x3000, 0x5000, 0x5000, 0x7b0, 0x7b0, 0x08000007, 0x100000],
    ]
    .iter()
    .enumerate()
    {
        for (j, word) in words.iter().enumerate() {
            let at = 52 + i * 32 + j * 4;
            b[at..at + 4].copy_from_slice(&word.to_le_bytes());
        }
    }
    b[0x1000..0x2988].fill(0x42);
    for (i, v) in b[0x3000..].iter_mut().enumerate() {
        *v = i as u8;
    }
    b
}
#[derive(Default)]
struct Ops {
    calls: Vec<Request>,
    stage: bool,
    fail: Option<usize>,
    probe: Option<u64>,
    completed: bool,
    hook_fail: bool,
}
impl pas::Operations for Ops {
    fn call(&mut self, r: Request) -> Result<Outcome, Error> {
        self.calls.push(r);
        if self.fail == Some(self.calls.len()) {
            return Ok(Outcome::Rejected(-1));
        }
        let result = match r {
            Request::Probe64 => self.probe.unwrap_or(1),
            Request::Supported => 1,
            _ => 0,
        };
        Ok(Outcome::Returned { results: [result, 0, 0] })
    }
    fn stage(&mut self, plan: &Plan) -> Result<(), Error> {
        assert_eq!(self.calls.len(), 4);
        assert!(matches!(self.calls[3], Request::MemSetup { image_bytes: 4096 }));
        assert_eq!(plan.segments[0].destination, 0x8c415000);
        self.stage = true;
        Ok(())
    }
    fn complete_after_definitive_auth(&mut self) -> Result<(), Error> {
        assert!(matches!(self.calls.last(), Some(Request::AuthAndReset)));
        self.completed = true;
        if self.hook_fail { Err(Error::AccessDenied) } else { Ok(()) }
    }
}
#[test]
fn source_matched_plan_preserves_original_metadata_and_code() {
    let b = image();
    let p = pas::validate_elf(&b).unwrap();
    assert_eq!(p.metadata.len(), pas::METADATA_BYTES);
    assert_eq!(&p.metadata[..0x94], &b[..0x94]);
    assert_eq!(&p.metadata[0x94..], &b[0x1000..0x2988]);
    assert_eq!(p.segments[0].data, b[0x3000..]);
    assert_eq!(p.footprint, 4096);
    assert!(p.metadata.len() as u64 <= pas::METADATA_ALLOCATION);
}
#[test]
fn unrelated_or_truncated_elf_never_reaches_lifecycle() {
    let b = image();
    for at in [7, 16, 18, 24, 32, 36, 46, 52 + 32 + 4, 52 + 64 + 8, 52 + 64 + 12, 52 + 64 + 24] {
        let mut bad = b.clone();
        bad[at] ^= 1;
        assert!(pas::validate_elf(&bad).is_err(), "{at}");
    }
    for end in [0, 52, 148, 4096, pas::ELF_BYTES - 1] {
        assert!(pas::validate_elf(&b[..end]).is_err());
    }
}
#[test]
fn fixed_order_uses_parsed_footprint_and_authenticates_after_staging() {
    let p = pas::validate_elf(&image()).unwrap();
    let mut o = Ops::default();
    pas::execute(&mut o, &p, 0x91000000).unwrap();
    assert!(o.stage);
    assert!(o.completed);
    assert_eq!(
        o.calls,
        [
            Request::Probe64,
            Request::Supported,
            Request::InitImage { metadata_address: 0x91000000, metadata_bytes: 6684 },
            Request::MemSetup { image_bytes: 4096 },
            Request::AuthAndReset
        ]
    );
}
#[test]
fn unavailable_convention_and_memsetup_rejection_never_stage() {
    let p = pas::validate_elf(&image()).unwrap();
    let mut o = Ops { probe: Some(0), ..Default::default() };
    assert_eq!(pas::execute(&mut o, &p, 0x91000000), Err(Error::NotSupported));
    assert_eq!(o.calls.len(), 1);
    assert!(!o.stage);
    for fail in 2..=4 {
        let mut o = Ops { fail: Some(fail), ..Default::default() };
        assert_eq!(pas::execute(&mut o, &p, 0x91000000), Err(Error::AccessDenied));
        assert_eq!(o.calls.len(), fail);
        assert!(!o.stage);
    }
}
#[test]
fn signature_rejection_is_not_reported_as_authenticated() {
    let p = pas::validate_elf(&image()).unwrap();
    let mut o = Ops { fail: Some(5), ..Default::default() };
    assert_eq!(pas::execute(&mut o, &p, 0x91000000), Err(Error::AccessDenied));
    assert!(o.stage);
    assert!(!o.completed);
}

#[test]
fn watchdog_handoff_failure_cannot_be_reported_as_auth_success() {
    let p = pas::validate_elf(&image()).unwrap();
    let mut o = Ops { hook_fail: true, ..Default::default() };
    assert_eq!(pas::execute(&mut o, &p, 0x91000000), Err(Error::AccessDenied));
    assert!(o.stage && o.completed);
    assert_eq!(o.calls.len(), 5);
}
