// SPDX-License-Identifier: GPL-2.0-only
//! Fixed ADSP proxy/PAS bandwidth plan. No mailbox, RSC, registers or lease.
//!
//! Stock ADSP CX proxy385 is a regulator consumer level. The matched R11 ARC
//! regulator adds consumer offset1 to raw firmware levels:385 maps raw384.
//! See CX-REGULATOR.json and its compiled original mapping/selector oracle.
//! R11 subsys-pil-tz.c selects CryptoCore0->EBI for PAS. The stock FDT and
//! Linux SDM845 graph agree on these six BCMs; see primary
//! results/oneplus-6/port-20261111/audio/adsp-pas-bandwidth-stock-1.json
//! and adsp-pas-bandwidth-source-1.json there. Encoded maxima retain unknown
//! inherited boot floors; these words are not a throughput measurement.
use qcom_platform::{
    Error, Result,
    cmd_db::{ARC, Database, Resource},
    ledger::{BcmEncoding, Ledger},
    rpmh::Command,
};
pub const CX_PROXY_CONSUMER_LEVEL: u16 = 385;
// Exact qcom,rpmh-arc-regulator consumer encoding, not a clamp to firmware max.
const ARC_CONSUMER_OFFSET: u16 = 1;
pub const CX_PROXY_RAW_ARC_LEVEL: u16 = CX_PROXY_CONSUMER_LEVEL - ARC_CONSUMER_OFFSET;
const BCM_NAMES: [&str; 6] = ["CE0", "SN11", "SN0", "SH0", "MC0", "ACV"];
pub struct Plan {
    rails: [Command; 2],
    buses: [Command; 6],
}
impl Plan {
    pub fn prepare(db: &Database<'_>) -> Result<Self> {
        Self::resources(
            db.find("cx.lvl")?,
            db.find("xo.lvl")?,
            [db.find("CE0")?, db.find("SN11")?, db.find("SN0")?, db.find("SH0")?, db.find("MC0")?, db.find("ACV")?],
        )
    }
    fn resources(cx: Resource<'_>, xo: Resource<'_>, buses: [Resource<'_>; 6]) -> Result<Self> {
        let cx = cx.require(ARC)?;
        let xo = xo.require(ARC)?;
        // The driver lists each raw CMDDB level plus1 as its consumer value.
        // Validate the exact board requirement in raw units; retain the maximum
        // corner below so an unknown inherited floor is never lowered.
        let _required = cx.arc_corner(CX_PROXY_RAW_ARC_LEVEL)?;
        let rails =
            [Command { address: cx.address, data: cx.arc_max_corner()? }, Command { address: xo.address, data: 3 }];
        if rails[0].address == rails[1].address {
            return Err(Error::MalformedDb);
        }
        let mut ordered = [(0u8, Command::default()); 6];
        for (index, resource) in buses.into_iter().enumerate() {
            let aux = resource.bcm_aux()?;
            if rails.iter().any(|c| c.address == resource.address)
                || ordered[..index].iter().any(|(_, c)| c.address == resource.address)
            {
                return Err(Error::MalformedDb);
            }
            let data = if BCM_NAMES[index] == "ACV" { aux.enable_vote(8)? } else { aux.scalar_boot_vote()? };
            ordered[index] = (aux.vcd, Command { address: resource.address, data });
        }
        ordered.sort_unstable_by_key(|(vcd, c)| (*vcd, c.address));
        let mut buses = [Command::default(); 6];
        for (index, &(vcd, mut command)) in ordered.iter().enumerate() {
            if index + 1 == ordered.len() || vcd != ordered[index + 1].0 {
                command.data |= 1 << 30;
            }
            buses[index] = command;
        }
        Ok(Self { rails, buses })
    }
    /// Data only. Applying it belongs exclusively to the acknowledged kernel
    /// broker after the separately ACKed ADSP AOP On and live recovery guard.
    pub fn rails(&self) -> &[Command; 2] {
        &self.rails
    }
    /// One batch: never split the last COMMIT from its VCD group's earlier words.
    pub fn buses(&self) -> &[Command; 6] {
        &self.buses
    }
    /// Optional registration is atomic: a missing/malformed ADSP resource must
    /// leave existing GPU/UFS/Touch profiles' policies unchanged. Caller installs
    /// the merged ledger once, before any send through the sole APSS owner.
    pub fn register_boot_policy(&self, db: &Database<'_>, ledger: &mut Ledger) -> Result<()> {
        let current = Self::prepare(db)?;
        if current.rails != self.rails || current.buses != self.buses {
            return Err(Error::MalformedDb);
        }
        ledger.register_profile(|candidate| {
            for c in self.rails {
                candidate.register_fixed(c)?;
            }
            for name in BCM_NAMES {
                candidate.register_bcm(
                    db.find(name)?,
                    if name == "ACV" { BcmEncoding::EnableMask(8) } else { BcmEncoding::Scalar },
                )?;
            }
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const CX: &[u8] = &[0, 0, 16, 0, 48, 0, 64, 0, 128, 0, 192, 0, 0, 1, 128, 1, 160, 1, 0, 0];
    const AUX: [&[u8]; 6] = [
        &[1, 0, 0, 0, 8, 0, 5, 0],
        &[1, 0, 0, 0, 16, 0, 2, 0],
        &[1, 0, 0, 0, 16, 0, 2, 0],
        &[1, 0, 0, 0, 16, 0, 1, 0],
        &[1, 0, 0, 0, 16, 0, 0, 0],
        &[0x40, 0x42, 0x0f, 0, 0, 0, 11, 0],
    ];
    fn resources() -> (Resource<'static>, Resource<'static>, [Resource<'static>; 6]) {
        (
            Resource { address: 0x30010, kind: ARC, auxiliary: CX },
            Resource { address: 0x30020, kind: ARC, auxiliary: &[0, 0, 1, 0, 2, 0, 3, 0] },
            core::array::from_fn(|i| Resource { address: 0x50010 + i as u32 * 4, kind: 5, auxiliary: AUX[i] }),
        )
    }
    fn database_fixture() -> std::vec::Vec<u8> {
        let (cx, xo, buses) = resources();
        let groups =
            [(ARC, std::vec![("cx.lvl", cx), ("xo.lvl", xo)]), (5, BCM_NAMES.into_iter().zip(buses).collect())];
        let mut bytes = std::vec![0; 1024];
        bytes[..4].copy_from_slice(&1u32.to_le_bytes());
        bytes[4..8].copy_from_slice(&[0xdb, 0x30, 3, 12]);
        let mut at = 144;
        for (index, (kind, entries)) in groups.into_iter().enumerate() {
            let h = 8 + index * 16;
            bytes[h..h + 2].copy_from_slice(&kind.to_le_bytes());
            bytes[h + 2..h + 4].copy_from_slice(&((at - 144) as u16).to_le_bytes());
            let aux = at + entries.len() * 24;
            bytes[h + 4..h + 6].copy_from_slice(&((aux - 144) as u16).to_le_bytes());
            bytes[h + 6..h + 8].copy_from_slice(&(entries.len() as u16).to_le_bytes());
            let mut next = aux;
            for (i, (name, r)) in entries.into_iter().enumerate() {
                let h = at + i * 24;
                bytes[h..h + name.len()].copy_from_slice(name.as_bytes());
                bytes[h + 16..h + 20].copy_from_slice(&r.address.to_le_bytes());
                bytes[h + 20..h + 22].copy_from_slice(&(r.auxiliary.len() as u16).to_le_bytes());
                bytes[h + 22..h + 24].copy_from_slice(&((next - aux) as u16).to_le_bytes());
                bytes[next..next + r.auxiliary.len()].copy_from_slice(r.auxiliary);
                next += r.auxiliary.len();
            }
            at = next;
        }
        bytes
    }
    #[test]
    fn real_parser_and_atomic_registration_preserve_prior_profiles_on_failure() {
        let bytes = database_fixture();
        let db = Database::parse(&bytes).unwrap();
        let plan = Plan::prepare(&db).unwrap();
        let mut ledger = Ledger::new();
        plan.register_boot_policy(&db, &mut ledger).unwrap();
        assert_eq!(ledger.entries().len(), 8);
        ledger.validate(plan.buses()).unwrap();
        for command in plan.rails() {
            ledger.validate(&[*command]).unwrap();
        }
        // An incompatible inherited ACV policy must roll back every preceding
        // rail/scalar declaration from this optional profile's merge.
        let mut previous = Ledger::new();
        previous.register_bcm(db.find("ACV").unwrap(), BcmEncoding::EnableMask(4)).unwrap();
        assert!(plan.register_boot_policy(&db, &mut previous).is_err());
        assert_eq!(previous.entries().len(), 1);
        assert_eq!(previous.entries()[0].retained, 0x20000004);
        let mut changed_plan = Plan::prepare(&db).unwrap();
        changed_plan.rails[0].address += 4;
        assert!(changed_plan.register_boot_policy(&db, &mut previous).is_err());
        assert_eq!(previous.entries().len(), 1);
    }
    #[test]
    fn source_floor_words_mask_and_group_commits_pass_real_ledger() {
        let (cx, xo, buses) = resources();
        let p = Plan::resources(cx, xo, buses).unwrap();
        assert_eq!(p.rails(), &[Command { address: 0x30010, data: 8 }, Command { address: 0x30020, data: 3 }]);
        let mut ledger = Ledger::new();
        for c in *p.rails() {
            ledger.register_fixed(c).unwrap();
        }
        for (i, r) in buses.into_iter().enumerate() {
            ledger.register_bcm(r, if i == 5 { BcmEncoding::EnableMask(8) } else { BcmEncoding::Scalar }).unwrap();
        }
        ledger.validate(p.buses()).unwrap();
        assert_eq!(p.buses().iter().filter(|c| c.data & (1 << 30) != 0).count(), 5);
        for c in p.buses() {
            assert_eq!(c.data & !(1 << 30), if c.address == 0x50024 { 0x20000008 } else { 0x2fffffff });
        }
        let mut missing_commit = *p.buses();
        missing_commit.last_mut().unwrap().data &= !(1 << 30);
        assert!(ledger.validate(&missing_commit).is_err());
        let mut lowered = *p.buses();
        lowered[0].data = (lowered[0].data & (1 << 30)) | 0x20000001;
        assert!(ledger.validate(&lowered).is_err());
    }
    #[test]
    fn unsupported_cx_proxy_or_scalar_zero_width_is_not_a_plan() {
        let (mut cx, xo, mut b) = resources();
        cx.auxiliary = &[0, 0, 128, 0, 0, 1];
        assert!(matches!(Plan::resources(cx, xo, b), Err(Error::Unsupported)));
        let (cx, _, _) = resources();
        b[0].auxiliary = AUX[5];
        assert!(matches!(Plan::resources(cx, xo, b), Err(Error::MalformedDb)));
    }
    #[test]
    fn captured_cx_consumer385_maps_raw384_without_clamping() {
        // Actual inventory2 words00100000,00400030,00c00080,01800100,
        // followed by four zero words. Original R11 compiled oracle selects7.
        const CAPTURED: &[u8] = &[0,0,16,0,48,0,64,0,128,0,192,0,0,1,128,1,
            0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0];
        let (mut cx, xo, buses) = resources(); cx.auxiliary = CAPTURED;
        assert_eq!((CX_PROXY_CONSUMER_LEVEL, CX_PROXY_RAW_ARC_LEVEL), (385,384));
        assert_eq!(cx.arc_corner(CX_PROXY_RAW_ARC_LEVEL).unwrap(), 7);
        assert!(matches!(cx.arc_corner(386 - ARC_CONSUMER_OFFSET), Err(Error::Unsupported)));
        let plan = Plan::resources(cx, xo, buses).unwrap();
        assert_eq!(plan.rails[0], Command { address: cx.address, data: 7 });
        // A map whose maximum raw level is256 cannot satisfy consumer385.
        cx.auxiliary = &[0,0,16,0,48,0,64,0,128,0,192,0,0,1,0,0];
        assert!(matches!(Plan::resources(cx, xo, buses), Err(Error::Unsupported)));
    }
    #[test]
    fn aliased_addresses_and_wrong_types_are_refused() {
        let (cx, mut xo, mut b) = resources();
        xo.address = cx.address;
        assert!(Plan::resources(cx, xo, b).is_err());
        let (_, xo, _) = resources();
        b[1].address = b[0].address;
        assert!(Plan::resources(cx, xo, b).is_err());
        let (_, _, mut b) = resources();
        b[0].kind = ARC;
        assert!(Plan::resources(cx, xo, b).is_err());
    }
}
