#![allow(dead_code)]
// Compile the exact unwired qcom-platform extension in its normal crate API.
pub use qcom_platform::*;
#[path = "../../../dross/user/qcom-platform/src/mss.rs"]
mod mss;
