//! Markdown as webb3's messages use it. The reading itself is `oscar_markdown`'s; what is
//! here is this program's own: which addresses a link may lead to, and the colours its
//! transcripts are drawn with.

use alloc::vec::Vec;
pub use oscar_markdown::{Files, plain_lines, plain_text};
use oscar_ui::widgets::Block;

/// The background of a block of code, and of the plain blocks set beside one.
pub const CODE_BACKGROUND: u32 = 0xf1f1f1;
const INLINE_CODE: u32 = 0xe6e6e6;
const LINK: u32 = 0x1f5f9e;

/// Whether an address may be followed: http(s), mailto, and webb3's own routes.
fn safe(href: &str) -> bool {
    let href = href.trim();
    let starts = |scheme: &str| {
        href.get(..scheme.len())
            .is_some_and(|s| s.eq_ignore_ascii_case(scheme))
    };
    starts("http:") || starts("https:") || starts("mailto:") || href.starts_with("#/")
}

/// What this program reads Markdown with.
const POLICY: oscar_markdown::Policy = oscar_markdown::Policy {
    follow: safe,
    link: LINK,
    code: CODE_BACKGROUND,
    inline_code: INLINE_CODE,
};

/// The blocks of a Markdown text.
pub fn blocks(source: &str) -> Vec<Block> {
    oscar_markdown::blocks(source, POLICY)
}

/// The blocks of a Markdown text whose image tags may name files the message came with.
pub fn blocks_with(source: &str, files: Option<Files>) -> Vec<Block> {
    oscar_markdown::blocks_with(source, files, POLICY)
}
