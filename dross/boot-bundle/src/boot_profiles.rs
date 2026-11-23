//! The kernel-only `boot-profiles` bundle member. V1 names fixed J413
//! profiles. It carries no addresses, device rights, or process names.

pub const MODULE: &str = "boot-profiles";
const V1: &[u8; 8] = b"DRPROF\x01\x00";

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Sid2 {
    #[default]
    Unrequested,
    Playback,
    Deny,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct J413 {
    pub aop: bool,
    pub jack: bool,
    pub sid2: Sid2,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    Missing,
    Format,
    WrongBoard,
    Unknown(u8),
    Duplicate(u8),
    Sid2Conflict,
}

impl J413 {
    pub fn decode(member: Option<&[u8]>, is_j413_t8112: bool) -> Result<Self, Error> {
        let bytes = member.ok_or(Error::Missing)?;
        if !is_j413_t8112 {
            return Err(Error::WrongBoard);
        }
        let Some((&count, records)) = bytes.strip_prefix(V1).and_then(<[u8]>::split_first) else {
            return Err(Error::Format);
        };
        if records.len() != usize::from(count) || count > 4 {
            return Err(Error::Format);
        }
        let mut result = Self::default();
        let mut seen = 0u8;
        for &record in records {
            if !(1..=4).contains(&record) {
                return Err(Error::Unknown(record));
            }
            let bit = 1 << record;
            if seen & bit != 0 {
                return Err(Error::Duplicate(record));
            }
            seen |= bit;
            match record {
                1 => result.aop = true,
                2 => result.jack = true,
                3 if result.sid2 == Sid2::Unrequested => result.sid2 = Sid2::Playback,
                4 if result.sid2 == Sid2::Unrequested => result.sid2 = Sid2::Deny,
                _ => return Err(Error::Sid2Conflict),
            }
        }
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn complete_profiles_and_record_order() {
        assert_eq!(
            J413::decode(Some(b"DRPROF\x01\x00\x00"), true),
            Ok(J413::default())
        );
        let playback = Ok(J413 {
            aop: true,
            jack: true,
            sid2: Sid2::Playback,
        });
        assert_eq!(
            J413::decode(Some(b"DRPROF\x01\x00\x03\x01\x02\x03"), true),
            playback
        );
        assert_eq!(
            J413::decode(Some(b"DRPROF\x01\x00\x03\x03\x02\x01"), true),
            playback
        );
        assert_eq!(
            J413::decode(Some(b"DRPROF\x01\x00\x01\x04"), true),
            Ok(J413 {
                sid2: Sid2::Deny,
                ..J413::default()
            }),
        );
    }

    #[test]
    fn invalid_members_return_no_partial_plan() {
        assert_eq!(J413::decode(None, true), Err(Error::Missing));
        assert_eq!(
            J413::decode(Some(b"DRPROF\x01\x00\x01\x03"), false),
            Err(Error::WrongBoard)
        );
        for bytes in [
            b"".as_slice(),
            b"DRPROF\x02\x00\x00",
            b"DRPROF\x01\x01\x00",
            b"DRPROF\x01\x00\x00\x03",
            b"DRPROF\x01\x00\x01",
        ] {
            assert_eq!(J413::decode(Some(bytes), true), Err(Error::Format));
        }
        for (bytes, error) in [
            (b"DRPROF\x01\x00\x02\x01\x09", Error::Unknown(9)),
            (b"DRPROF\x01\x00\x02\x03\x03", Error::Duplicate(3)),
            (b"DRPROF\x01\x00\x02\x03\x04", Error::Sid2Conflict),
            (b"DRPROF\x01\x00\x02\x04\x03", Error::Sid2Conflict),
        ] {
            assert_eq!(J413::decode(Some(bytes), true), Err(error));
        }
    }
}
