extern crate dross_host;

use ak::Zone;
use libjs_parser::base::{Mode, Parser, SOURCE_PADDING};
use libjs_parser::intern::Interner;
use icu_properties::{CodePointMapData, CodePointSetData};
use icu_properties::props::{GeneralCategory, IdContinue, IdStart};

fn check_reservation(size: usize) {
    use core::ffi::c_void;
    unsafe extern "C" {
        fn dross_vm_address_limit() -> u64;
        fn dross_vm_reserve(hint: *mut c_void, length: usize) -> *mut c_void;
        fn dross_vm_commit(address: *mut c_void, length: usize, protection: u32) -> i32;
        fn dross_vm_decommit(address: *mut c_void, length: usize) -> i32;
        fn dross_vm_release(address: *mut c_void, length: usize) -> i32;
    }
    // Check separate large aligned reservations using only two backing pages,
    // including discard and zeroed recommit. LibGC's simultaneous guarded
    // heap/cage layout is a separate integration test.
    unsafe {
        assert!(dross_vm_address_limit() > (size * 2) as u64);
        let raw = dross_vm_reserve(core::ptr::null_mut(), size * 2);
        assert!(!raw.is_null());
        let start = raw.addr().next_multiple_of(size);
        let prefix = start - raw.addr();
        let suffix = size - prefix;
        if prefix != 0 { assert_eq!(dross_vm_release(raw, prefix), 0); }
        if suffix != 0 {
            assert_eq!(dross_vm_release(core::ptr::with_exposed_provenance_mut(start + size), suffix), 0);
        }
        let low: *mut u8 = core::ptr::with_exposed_provenance_mut(start);
        let high = low.add(size - 4096);
        assert_eq!(dross_vm_commit(low.cast(), 4096, 3), 0);
        assert_eq!(dross_vm_commit(high.cast(), 4096, 3), 0);
        low.write_volatile(41);
        high.write_volatile(42);
        assert_eq!(low.read_volatile(), 41);
        assert_eq!(high.read_volatile(), 42);
        assert_eq!(dross_vm_decommit(low.cast(), 4096), 0);
        assert_eq!(dross_vm_commit(low.cast(), 4096, 3), 0);
        assert_eq!(low.read_volatile(), 0);
        assert_eq!(dross_vm_release(low.cast(), size), 0);
    }
}

// The parser's three Unicode predicates use pinned ICU4X data. They do not
// substitute ASCII-only guesses for JavaScript's Unicode identifier rules.
#[unsafe(no_mangle)]
extern "C" fn unicode_code_point_has_identifier_start_property(cp: u32) -> bool {
    CodePointSetData::new::<IdStart>().contains32(cp)
}
#[unsafe(no_mangle)]
extern "C" fn unicode_code_point_has_identifier_continue_property(cp: u32) -> bool {
    CodePointSetData::new::<IdContinue>().contains32(cp)
}
#[unsafe(no_mangle)]
extern "C" fn unicode_code_point_has_space_separator_general_category(cp: u32) -> bool {
    CodePointMapData::<GeneralCategory>::new().get32(cp) == GeneralCategory::SpaceSeparator
}

fn no_regex<'z>(_: &'z Zone, _: &[u16], _: &[u16]) -> Result<(), &'z str> {
    // These parser fixtures contain no regular expressions. A new fixture must
    // bring the actual LibRegex validator before it can test that syntax.
    panic!("regular expression fixture requires the LibRegex validator")
}

fn parse(source: &str, module: bool, accepted: bool) {
    let zone = Zone::new(64 * 1024 * 1024, c"ladybird-parser");
    let initial = Interner::initial(&zone);
    let mut source: Vec<u16> = source.encode_utf16().collect();
    let length = source.len();
    source.resize(length + SOURCE_PADDING, 0);
    // SAFETY: The source slice has SOURCE_PADDING zero units in its allocation.
    let mut parser = unsafe {
        Parser::new(&zone, &source[..length], module, Mode::Full, &initial.tables(),
                    no_regex, ak::stack::lowest_address_of_this_thread())
    };
    parser.parse_program();
    if let Some(error) = &parser.err {
        assert!(!accepted, "valid fixture rejected: {}", error.message);
    } else {
        assert!(accepted, "invalid fixture accepted");
    }
}

fn main() {
    dross_c_runtime::link();
    check_reservation(32 * 1024 * 1024 * 1024);
    check_reservation(4 * 1024 * 1024 * 1024 * 1024);
    println!("ladybird-parser: 32 GiB and 4 TiB aligned reservation checks passed");
    assert!(ak::stack::lowest_address_of_this_thread().is_some());
    for _ in 0..16 {
        parse("function add(a, b) { return a + b; } const answer = add(20, 22);", false, true);
        parse("const café = 1; let \u{3b4} = café + 2; let \u{10400} = \u{3b4};", false, true);
        parse("const\u{2003}name = `hello ${1 + 2}`; class C { #x = 1; get() { return this.#x; } }", false, true);
        parse("export const twice = x => x * 2;", true, true);
        parse("const = ;", false, false);
        parse("let duplicate = 1; let duplicate = 2;", false, false);
        parse("return 1;", false, false);
        parse("let \u{1f600} = 1;", false, false);
        parse("export const value = 1;", false, false);
    }
    std::thread::spawn(|| parse("const worker = { value: 42 };", false, true)).join().unwrap();
    dross_c_runtime::finish();
    println!("ladybird-parser: native syntax, Unicode, errors and worker stack passed");
}
