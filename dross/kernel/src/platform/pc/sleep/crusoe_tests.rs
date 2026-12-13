use super::*;

const CTRL: u16 = 0x8086;
const SLEEP: u16 = 0x2c01;

struct Io {
    cfg: Option<Config>,
    byte: u8,
    reads: u8,
    writes: Vec<u8>,
    force_latch: Option<u8>,
    lose_decode_on_write: bool,
}

impl Default for Io {
    fn default() -> Self {
        Self {
            cfg: Some(Config {
                pm: 0x0058_8030,
                addr_mask: 0x3c00_8086,
                data_ctl: 0x0002_2c00,
            }),
            byte: 0,
            reads: 0,
            writes: Vec::new(),
            force_latch: None,
            lose_decode_on_write: false,
        }
    }
}
impl Registers for Io {
    fn config(&mut self) -> Option<Config> {
        self.cfg
    }
    fn read_pm2(&mut self) -> u8 {
        self.reads += 1;
        self.byte
    }
    fn write_pm2(&mut self, value: u8) {
        self.writes.push(value);
        self.byte = self.force_latch.unwrap_or(value);
        if self.lose_decode_on_write {
            self.cfg = None;
        }
    }
}

#[test]
fn no_pm2_access_without_decode_and_snooper_proof() {
    let valid = Io::default().cfg.unwrap();
    for cfg in [
        None,
        Some(Config {
            pm: 0x0058_0022,
            ..valid
        }), // Intel example
        Some(Config {
            pm: 0x4058_0030,
            ..valid
        }), // ALi example
        Some(Config {
            pm: valid.pm & !(1 << 22),
            ..valid
        }), // decoder off
        Some(Config {
            pm: valid.pm | 1 << 30,
            ..valid
        }), // forwarded write
        Some(Config {
            addr_mask: 0x3c00_8004,
            ..valid
        }),
        Some(Config {
            addr_mask: 0x1c00_8086,
            ..valid
        }), // no SLP_EN in mask
        Some(Config {
            data_ctl: 0x0002_2400,
            ..valid
        }), // wrong state
        Some(Config {
            data_ctl: 0x0001_2c00,
            ..valid
        }), // read-only
        Some(Config {
            data_ctl: 0x0003_2c00,
            ..valid
        }), // also snoops reads
    ] {
        let mut io = Io {
            cfg,
            ..Io::default()
        };
        let Err(ArmError::Refused(Refusal::Config(rejected))) = arm(&mut io, CTRL, SLEEP) else {
            panic!()
        };
        assert_eq!(rejected, cfg);
        assert_eq!((io.reads, io.writes.len()), (0, 0));
    }
}

#[test]
fn preflight_is_read_only_enter_rechecks_ownership_and_initial_byte() {
    let mut io = Io::default();
    check(&mut io, CTRL, SLEEP).unwrap();
    assert!(io.writes.is_empty());
    for initial in [1, 2, 0xff] {
        io.byte = initial;
        assert!(
            matches!(arm(&mut io, CTRL, SLEEP), Err(ArmError::Refused(Refusal::InitialByte(b))) if b == initial)
        );
    }
    io.cfg = None;
    assert!(arm(&mut io, CTRL, SLEEP).is_err());
    assert!(io.writes.is_empty());
}

#[test]
fn clean_rollback_and_facs_wake_restore_the_original_byte() {
    for already_restored in [false, true] {
        let mut io = Io::default();
        let held = arm(&mut io, CTRL, SLEEP).unwrap();
        assert_eq!((io.byte, io.reads), (1, 2)); // checked zero and confirmed one
        if already_restored {
            io.byte = 0;
        }
        assert!(held.restore(&mut io));
        assert_eq!(io.byte, 0);
        assert_eq!(
            &io.writes[..],
            if already_restored {
                &[1][..]
            } else {
                &[1, 0][..]
            }
        );
    }
}

#[test]
fn failed_latch_is_only_a_clean_refusal_with_proven_original_state() {
    for readback in [0, 2, 0xff] {
        let mut io = Io {
            force_latch: Some(readback),
            ..Io::default()
        };
        let err = arm(&mut io, CTRL, SLEEP).err().unwrap();
        assert!(matches!(
            (readback, err),
            (0, ArmError::Refused(Refusal::NotLatched)) | (2 | 0xff, ArmError::Uncertain)
        ));
    }
    let mut io = Io {
        lose_decode_on_write: true,
        ..Io::default()
    };
    assert!(matches!(
        arm(&mut io, CTRL, SLEEP),
        Err(ArmError::Uncertain)
    ));
    assert_eq!(io.reads, 1); // no readback through a changed mapping
}

#[test]
fn unproven_restore_never_succeeds_or_writes_reserved_bits() {
    let mut io = Io::default();
    let held = arm(&mut io, CTRL, SLEEP).unwrap();
    io.cfg.as_mut().unwrap().pm |= 1 << 30;
    assert!(!held.restore(&mut io));
    assert_eq!((io.reads, io.writes), (2, vec![1]));

    for byte in [1, 0xff] {
        let mut io = Io::default();
        let held = arm(&mut io, CTRL, SLEEP).unwrap();
        io.byte = byte;
        io.force_latch = Some(byte);
        assert!(!held.restore(&mut io));
        assert_eq!(io.writes.len(), if byte == 1 { 2 } else { 1 });
    }
}
