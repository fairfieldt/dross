//! Host wall intervals, never shader timestamps. Buffered until cohort shutdown.
#[derive(Clone, Copy, Debug, Default)]
pub struct Stages {
    pub pack_ns: u128,
    pub resources_ns: u128,
    pub upload_fill_ns: u128,
    pub encode_ns: u128,
    pub finish_ns: u128,
    pub submit_ns: u128,
    pub wait_ns: u128,
    pub map_ns: u128,
    pub decode_ns: u128,
    pub unmap_ns: u128,
    pub retire_ns: u128,
    pub total_ns: u128,
    pub submissions: u64,
    pub dispatches: u64,
    pub upload_bytes: u64,
    pub readback_bytes: u64,
    pub max_submission_ns: u128,
}
impl Stages {
    pub const HEADER: &str = "pack_ns,resources_ns,upload_fill_ns,encode_ns,finish_ns,submit_ns,wait_ns,map_ns,decode_ns,unmap_ns,retire_ns,renderer_total_ns,submissions,dispatches,upload_bytes,readback_bytes,max_submission_ns";
    pub fn csv(self) -> String {
        format!(
            "{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{}",
            self.pack_ns,
            self.resources_ns,
            self.upload_fill_ns,
            self.encode_ns,
            self.finish_ns,
            self.submit_ns,
            self.wait_ns,
            self.map_ns,
            self.decode_ns,
            self.unmap_ns,
            self.retire_ns,
            self.total_ns,
            self.submissions,
            self.dispatches,
            self.upload_bytes,
            self.readback_bytes,
            self.max_submission_ns
        )
    }
}
