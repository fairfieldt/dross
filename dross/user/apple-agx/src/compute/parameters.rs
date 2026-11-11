// SPDX-License-Identifier: GPL-2.0-or-later
//! Complete qualified Mesa64B compute request; source queue/compute.rs.
//! Geometry checks do not establish VM ownership or mapped resource custody.
use super::*;
use crate::render::{Helper, TimestampBinding, TimestampBindings, TimestampObject};

pub const MESA_COMPUTE_BYTES: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ParameterError {
    Length,
    Flags,
    Address,
    Overflow,
    Timestamp,
    Wire(Error),
}
impl From<Error> for ParameterError {
    fn from(error: Error) -> Self {
        Self::Wire(error)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Parameters {
    pub sampler_count: u32,
    pub cdm_base: u64,
    pub cdm_end: u64,
    pub sampler_heap: u64,
    pub helper: Helper,
    pub timestamps: TimestampBindings,
}
impl Parameters {
    pub fn decode_qualified_mesa(bytes: &[u8]) -> Result<Self, ParameterError> {
        if bytes.len() != MESA_COMPUTE_BYTES {
            return Err(ParameterError::Length);
        }
        let w = |at| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
        let d = |at| u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap());
        if w(0) != 0 {
            return Err(ParameterError::Flags);
        }
        let parameters = Self {
            sampler_count: w(4),
            cdm_base: d(8),
            cdm_end: d(16),
            sampler_heap: d(24),
            helper: Helper {
                binary: w(32),
                cfg: w(36),
                data: d(40),
            },
            timestamps: TimestampBindings {
                start: TimestampBinding {
                    handle: w(48),
                    offset: w(52),
                },
                end: TimestampBinding {
                    handle: w(56),
                    offset: w(60),
                },
            },
        };
        parameters.validate()?;
        Ok(parameters)
    }
    pub fn validate(&self) -> Result<(), ParameterError> {
        if self.sampler_count == u32::MAX {
            return Err(ParameterError::Overflow);
        }
        for address in [self.cdm_base, self.cdm_end, self.sampler_heap] {
            if address != 0 && GpuVa::new(address)?.raw() >= HALF_SIZE {
                return Err(ParameterError::Address);
            }
        }
        if self.cdm_base == 0
            || self.cdm_end < self.cdm_base
            || (self.cdm_base | self.cdm_end) & 3 != 0
            || self.sampler_count > 0 && self.sampler_heap == 0
        {
            return Err(ParameterError::Address);
        }
        Ok(())
    }
}

fn user_timestamp(
    binding: TimestampBinding,
    object: Option<TimestampObject>,
) -> Result<u64, ParameterError> {
    if binding.handle == 0 {
        return if object.is_none() {
            Ok(0)
        } else {
            Err(ParameterError::Timestamp)
        };
    }
    let object = object.ok_or(ParameterError::Timestamp)?;
    let offset = u64::from(binding.offset);
    if object.handle != binding.handle
        || offset
            .checked_add(8)
            .is_none_or(|end| end > object.firmware_mapping.size())
    {
        return Err(ParameterError::Timestamp);
    }
    let address = object
        .firmware_mapping
        .address()
        .canonical()
        .checked_add(offset)
        .ok_or(ParameterError::Overflow)?;
    if address < 0xffffffae10000000
        || address
            .checked_add(8)
            .is_none_or(|end| end > 0xffffffae14000000)
    {
        return Err(ParameterError::Timestamp);
    }
    Ok(address)
}

/// Uses the same source microsequence as the qualified fill path, with every
/// helper/sampler/timestamp field retained. Caller resolves nonzero timestamp
/// IDs to this connection's live objects and attests the complete mapped ranges.
pub struct FullJob<'a> {
    pub job: Job<'a>,
    pub parameters: Parameters,
    pub user_timestamps: [Option<TimestampObject>; 2],
    pub flush_stamps: bool,
}
impl FullJob<'_> {
    pub fn encode(&self) -> Result<EncodedJob, ParameterError> {
        let p = self.parameters;
        p.validate()?;
        if self.job.cdm.address().raw() != p.cdm_base || self.job.cdm_end.raw() != p.cdm_end {
            return Err(ParameterError::Address);
        }
        // Resolve both fallible references before mutating the command image.
        let times = [
            user_timestamp(p.timestamps.start, self.user_timestamps[0])?,
            user_timestamp(p.timestamps.end, self.user_timestamps[1])?,
        ];
        let mut encoded = self.job.encode()?;
        let c = &mut encoded.command;
        let p1 = JOB_PARAMETERS1_OFFSET;
        word(c, p1 + 0x40, p.helper.binary);
        wide(c, p1 + 0x48, p.helper.data);
        word(c, p1 + 0x50, p.helper.cfg);
        wide(c, 0x25c + 0x18, p.sampler_heap);
        word(c, 0x25c + 0x20, p.sampler_count);
        word(c, 0x25c + 0x24, p.sampler_count + 1);
        word(c, 0x284 + 0x20, u32::from(self.flush_stamps));
        wide(c, USER_TIMESTAMP_POINTERS_OFFSET, times[0]);
        wide(c, USER_TIMESTAMP_POINTERS_OFFSET + 8, times[1]);
        Ok(encoded)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn qualified_compute_rejects_flags_extent_address_and_counter_overflow() {
        let mut bytes = [0; 64];
        bytes[8..16].copy_from_slice(&0x1500000000u64.to_le_bytes());
        bytes[16..24].copy_from_slice(&0x150000002cu64.to_le_bytes());
        assert!(Parameters::decode_qualified_mesa(&bytes).is_ok());
        assert_eq!(
            Parameters::decode_qualified_mesa(&bytes[..63]),
            Err(ParameterError::Length)
        );
        bytes[0] = 1;
        assert_eq!(
            Parameters::decode_qualified_mesa(&bytes),
            Err(ParameterError::Flags)
        );
        bytes[0] = 0;
        bytes[4..8].copy_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(
            Parameters::decode_qualified_mesa(&bytes),
            Err(ParameterError::Overflow)
        );
        bytes[4..8].copy_from_slice(&1u32.to_le_bytes());
        assert_eq!(
            Parameters::decode_qualified_mesa(&bytes),
            Err(ParameterError::Address)
        );
        // UAPI helper.data is opaque sideband, not a firmware pointer. The
        // helper's own memory accesses remain subject to its application UAT.
        bytes[4..8].copy_from_slice(&0u32.to_le_bytes());
        bytes[40..48].copy_from_slice(&u64::MAX.to_le_bytes());
        assert_eq!(
            Parameters::decode_qualified_mesa(&bytes)
                .unwrap()
                .helper
                .data,
            u64::MAX
        );
    }
    #[test]
    fn requested_time_needs_matching_bounded_firmware_alias() {
        let binding = TimestampBinding {
            handle: 3,
            offset: 16,
        };
        assert_eq!(
            user_timestamp(binding, None),
            Err(ParameterError::Timestamp)
        );
        let mapping = Region::new(GpuVa::new(0xffffffae10000000).unwrap(), 24).unwrap();
        let object = TimestampObject {
            handle: 3,
            firmware_mapping: mapping,
        };
        assert_eq!(
            user_timestamp(binding, Some(object)),
            Ok(0xffffffae10000010)
        );
        assert_eq!(
            user_timestamp(
                TimestampBinding {
                    handle: 4,
                    offset: 16
                },
                Some(object)
            ),
            Err(ParameterError::Timestamp)
        );
        assert_eq!(
            user_timestamp(
                TimestampBinding {
                    handle: 3,
                    offset: 17
                },
                Some(object)
            ),
            Err(ParameterError::Timestamp)
        );
    }
}
