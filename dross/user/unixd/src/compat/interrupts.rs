#[derive(Clone, Copy, Default, Debug)]
#[repr(C)]
pub struct Frame {
    pub r15: u64,
    pub r14: u64,
    pub r13: u64,
    pub r12: u64,
    pub r11: u64,
    pub r10: u64,
    pub r9: u64,
    pub r8: u64,
    pub rbp: u64,
    pub rdi: u64,
    pub rsi: u64,
    pub rdx: u64,
    pub rcx: u64,
    pub rbx: u64,
    pub rax: u64,
    pub vector: u64,
    pub error: u64,
    pub rip: u64,
    pub cs: u64,
    pub rflags: u64,
    pub rsp: u64,
    pub ss: u64,
}
impl Frame {
    pub fn from_words(words: &[u64; 23]) -> Self {
        let mut frame = Frame::default();
        // SAFETY: an initialized repr(C) Frame is exactly 22 u64 words.
        unsafe { core::ptr::copy_nonoverlapping(words.as_ptr(), &mut frame as *mut Frame as *mut u64, 22) };
        frame
    }
    pub fn words(&self) -> &[u64; 22] {
        // SAFETY: an initialized repr(C) Frame is exactly 22 u64 words.
        unsafe { &*(self as *const Frame as *const [u64; 22]) }
    }
}
