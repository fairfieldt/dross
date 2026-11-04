fn main() {
    // The catalog intl's own tests use; the library has no messages of its own.
    oscar_msgc::build("intltest", "tests/locale");
}
