#![no_std]
/// Sparse fixture records: little-endian u32 block index followed by 4096 bytes.
/// Validate the complete stream before allowing any USB write.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FixtureError { Length, Bounds, Order }
pub struct Sparse<'a> { data: &'a [u8], at: usize }
impl<'a> Sparse<'a> {
    pub fn new(data: &'a [u8], logical_bytes: usize) -> Result<Self, FixtureError> {
        if logical_bytes == 0 || logical_bytes % 4096 != 0 || data.len() % 4100 != 0 { return Err(FixtureError::Length); }
        let mut last = None;
        for row in data.chunks_exact(4100) {
            let index = u32::from_le_bytes(row[..4].try_into().unwrap()) as usize;
            if index >= logical_bytes / 4096 { return Err(FixtureError::Bounds); }
            if last.is_some_and(|last| last >= index) { return Err(FixtureError::Order); }
            last = Some(index);
        }
        Ok(Self { data, at: 0 })
    }
}
impl<'a> Iterator for Sparse<'a> {
    type Item = (u64, &'a [u8; 4096]);
    fn next(&mut self) -> Option<Self::Item> {
        let row = self.data.get(self.at..self.at + 4100)?;
        self.at += 4100;
        Some((u32::from_le_bytes(row[..4].try_into().unwrap()) as u64, row[4..].try_into().unwrap()))
    }
}
#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    #[test]
    fn sparse_records_preserve_exact_block_data() {
        let mut data = std::vec![0xa5; 8200]; data[..4].copy_from_slice(&0u32.to_le_bytes()); data[4100..4104].copy_from_slice(&3u32.to_le_bytes());
        let rows: std::vec::Vec<_> = Sparse::new(&data, 16384).unwrap().collect();
        assert_eq!(rows.len(), 2); assert_eq!(rows[0], (0, &[0xa5; 4096])); assert_eq!(rows[1].0, 3);
    }
    #[test]
    fn malformed_stream_rejected_before_installation() {
        assert!(matches!(Sparse::new(&[0; 3],4096),Err(FixtureError::Length)));
        let mut data = [0; 8200]; data[..4].copy_from_slice(&1u32.to_le_bytes());
        assert!(matches!(Sparse::new(&data[..4100],4096),Err(FixtureError::Bounds)));
        assert!(matches!(Sparse::new(&data,8192),Err(FixtureError::Order)));
        data[..4].copy_from_slice(&0u32.to_le_bytes());
        assert!(matches!(Sparse::new(&data,8192),Err(FixtureError::Order)));
    }
}
