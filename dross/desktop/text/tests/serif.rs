use oscar_text::{Family, Style, TextSystem};

#[test]
fn serif_selects_termes_with_sans_registered_after_it() {
    let mut text = TextSystem::new(1 << 20);
    let serif = text.register(include_bytes!("../../fonts/texgyretermes-regular.otf"));
    text.register(include_bytes!("../../fonts/NotoSans-Regular.ttf"));
    let layout = text.layout(
        "abcdefgh 12345678",
        &Style {
            family: Family::Serif,
            ..Style::default()
        },
        None,
    );
    assert!(
        layout
            .runs()
            .iter()
            .all(|run| serif.contains(&run.font) && run.missing == 0)
    );
}
