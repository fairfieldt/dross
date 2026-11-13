//! The pictures a session has looked at are kept while there's room (2.7), and what goes is
//! the one that was looked at longest ago. A picture is pixels, not state: fetching one again
//! costs a request and nothing else, so what's kept is only ever what saves a person that.

use oscar_rag::window::picture::Cache;
use oscar_ui::widgets::Picture;
use std::sync::Arc;

/// The most all of them may take, which is what the cache is written with (2.7).
const MOST: usize = 24 << 20;

fn flat(width: u32, height: u32) -> Arc<Picture> {
    Arc::new(Picture::new(width, height, vec![0x33_66_99; (width * height) as usize]).unwrap())
}

fn at(n: usize) -> String {
    format!("https://preview.redd.it/{n}.jpg")
}

/// A picture this many pixels square, which is a little under a twelfth of what's allowed.
const EACH: u32 = 724;

#[test]
fn the_oldest_shown_is_what_goes_when_there_is_no_room() {
    let mut kept = Cache::default();
    // Thirteen of them is more than the bound, so something has to have been let go.
    for n in 0..13 {
        kept.put(&at(n), flat(EACH, EACH));
    }
    assert!(kept.bytes() <= MOST, "{} bytes kept", kept.bytes());
    let where_ = kept.kept().collect::<Vec<_>>();
    assert!(
        !where_.iter().any(|url| *url == at(0)),
        "the first one shown was still kept: {where_:?}"
    );
    assert!(
        where_.iter().any(|url| *url == at(12)),
        "the one just shown wasn't: {where_:?}"
    );
    // Newest first, so what a person is looking at now is the last thing to go.
    assert_eq!(where_.first().copied(), Some(at(12).as_str()));
}

#[test]
fn asking_for_one_keeps_it_from_being_the_next_to_go() {
    let mut kept = Cache::default();
    for n in 0..12 {
        kept.put(&at(n), flat(EACH, EACH));
    }
    // The oldest, which is the one that would go next: asking for it is saying it's being
    // looked at again.
    assert!(kept.get(&at(0)).is_some());
    kept.put(&at(12), flat(EACH, EACH));
    assert!(
        kept.get(&at(0)).is_some(),
        "the one just looked at was dropped for a new one"
    );
    assert!(kept.bytes() <= MOST);
}

#[test]
fn a_picture_bigger_than_the_whole_cache_is_not_kept() {
    let mut kept = Cache::default();
    kept.put(&at(0), flat(700, 700));
    // 3000×3000 is more than everything that's allowed together: keeping it would mean
    // keeping nothing else, and it would be gone by the next picture anyway.
    kept.put("https://preview.redd.it/huge.jpg", flat(3_000, 3_000));
    assert_eq!(kept.bytes(), 700 * 700 * 4);
    assert_eq!(kept.kept().collect::<Vec<_>>(), vec![at(0).as_str()]);
}

#[test]
fn a_picture_that_isnt_there_has_nothing_to_take_out() {
    let mut kept = Cache::default();
    kept.put(&at(0), flat(EACH, EACH));
    // Bytes that didn't decode: there was never anything kept, and saying so changes nothing.
    let before = kept.bytes();
    kept.drop("https://preview.redd.it/never-was.jpg");
    assert_eq!(kept.bytes(), before);
    // And what is there goes when it's said to.
    kept.drop(&at(0));
    assert_eq!(kept.bytes(), 0);
    assert!(kept.get(&at(0)).is_none());
}
