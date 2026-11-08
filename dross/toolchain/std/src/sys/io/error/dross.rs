pub fn errno() -> i32 {
    0
}
pub fn is_interrupted(_: i32) -> bool {
    false
}
pub fn decode_error_kind(_: i32) -> crate::io::ErrorKind {
    crate::io::ErrorKind::Uncategorized
}
pub fn error_string(code: i32) -> String {
    format!("dross error {code}")
}
