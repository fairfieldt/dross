//! Selects functions whose type-0 BARs follow the standard probe protocol.

/// AMD's exact 1022:790e/rev51 LPC function has a write-only internal IOAPIC
/// base at0x10 which reads zero. Writing all ones and then the read value
/// changes that base rather than discovering a BAR.
///
/// AMD PPR55772-A1 Rev3.08, D14F3x000/008/010, printed436-437:
/// https://docs.amd.com/v/u/en-US/55772-A1-PUB_3.08
/// Primary document and observed identity: results/deck-20261104/lpc-dma-reference/.
/// This changes only enumeration writes; it grants no ownership or DMA exemption.
pub fn standard_bars<T>(id: u32, class_revision: u32, header: u8,
    probe: impl FnOnce() -> T) -> Option<T>
{
    if header & 0x7f != 0 || (id == 0x790e_1022 && class_revision == 0x0601_0051) {
        None
    } else {
        Some(probe())
    }
}

#[cfg(test)]
mod tests {
    use super::standard_bars;
    use alloc::vec::Vec;

    struct WriteOnlyBar {
        internal_apic_base: u32,
        command: u16,
        writes: Vec<(u16, u32)>,
    }
    impl WriteOnlyBar {
        fn probe(&mut self) -> u32 {
            let saved_command = self.command;
            self.command &= !3;
            self.writes.push((4, self.command as u32));
            // The register reads zero regardless of its hidden value.
            let saved_bar = 0;
            self.internal_apic_base = u32::MAX;
            self.writes.push((0x10, u32::MAX));
            let mask = 0;
            self.internal_apic_base = saved_bar;
            self.writes.push((0x10, saved_bar));
            self.command = saved_command;
            self.writes.push((4, saved_command as u32));
            mask
        }
    }

    #[test]
    fn exact_lpc_never_executes_destructive_write_only_bar_probe() {
        let mut fake = WriteOnlyBar {
            internal_apic_base: 0xfec0_0000, command: 0xf, writes: Vec::new(),
        };
        assert_eq!(standard_bars(0x790e_1022, 0x0601_0051, 0x80,
            || fake.probe()), None);
        assert_eq!(fake.internal_apic_base, 0xfec0_0000);
        assert_eq!(fake.command, 0xf);
        assert!(fake.writes.is_empty());
        // Demonstrate that the modeled standard probe would corrupt this register.
        fake.probe();
        assert_eq!(fake.internal_apic_base, 0);
        assert_eq!(fake.writes[1], (0x10, u32::MAX));
    }

    #[test]
    fn exception_does_not_expand_to_other_ids_revisions_or_classes() {
        for (id, class_revision) in [
            (0x790e_1023, 0x0601_0051),
            (0x790d_1022, 0x0601_0051),
            (0x790e_1022, 0x0601_0050),
            (0x790e_1022, 0x0601_0151),
            (0x790e_1022, 0x0600_0051),
        ] {
            let mut calls = 0;
            assert_eq!(standard_bars(id, class_revision, 0, || { calls += 1; 7 }), Some(7));
            assert_eq!(calls, 1);
        }
        for header in [1, 2, 0x81] {
            assert_eq!(standard_bars(0x1111_1234, 0x0300_0001, header,
                || panic!("non-type-0 probe")), None::<()>);
        }
    }
}
