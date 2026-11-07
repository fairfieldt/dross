//! What decides which files count, and how the finder ranks them.
use oscar_six::{project::{Ignore, IgnoreStack, best_matches, fuzzy_score, glob, parse_config, search_bytes}, vim::Pattern};

#[test]
fn globs_match_as_gitignore_says() {
    assert!(glob("*.o", "a.o"));
    assert!(!glob("*.o", "a.c"));
    assert!(!glob("a/*", "a/b/c"));
    assert!(glob("a/**", "a/b/c"));
    assert!(glob("**/x", "a/b/x"));
    assert!(glob("**/x", "x"));
    assert!(glob("a/**/z", "a/b/c/z"));
    assert!(glob("a/**/z", "a/z"));
    assert!(glob("?.txt", "a.txt"));
    assert!(!glob("?.txt", "/.txt"));
    assert!(glob("[abc]x", "bx"));
    assert!(glob("[a-c]x", "bx"));
    assert!(!glob("[!a-c]x", "bx"));
    assert!(glob("\\*x", "*x"));
}

#[test]
fn ignore_rules_go_by_place_and_order() {
    let mut stack = IgnoreStack::new();
    stack.add("", Ignore::parse("# build output\ntarget/\n*.o\n/only-top\n!keep.o\n"));
    assert!(stack.ignored("target", true));
    assert!(!stack.ignored("target", false), "a file by that name stays");
    assert!(stack.ignored("deep/target", true));
    assert!(stack.ignored("deep/a.o", false));
    assert!(!stack.ignored("deep/keep.o", false));
    assert!(stack.ignored("only-top", false));
    assert!(!stack.ignored("deep/only-top", false));
    assert!(stack.ignored(".git", true));
    // A deeper file has the last word below it, and it's gone once the walk has left.
    stack.add("deep", Ignore::parse("!a.o\n"));
    assert!(!stack.ignored("deep/a.o", false));
    assert!(stack.ignored("other/a.o", false));
    stack.leave("deep");
    assert!(stack.ignored("deep/a.o", false));
}

#[test]
fn the_finder_ranks_names_over_folders_and_runs_over_scatter() {
    assert!(fuzzy_score("xyz", "abc").is_none());
    let paths: Vec<String> = ["six/src/view.rs", "views/other.txt", "a/vxixexw.rs", "view.rs"].iter().map(|p| String::from(*p)).collect();
    let best = best_matches("view", &paths, 10);
    assert_eq!(best[0], "view.rs");
    assert_eq!(best[1], "six/src/view.rs");
    assert_eq!(best.len(), 4);
    assert_eq!(best_matches("VIEW", &paths, 10).len(), 0, "capitals are capitals");
}

#[test]
fn search_finds_a_line_once_and_skips_binary() {
    let pattern = Pattern::new("a\\+", false, false, false).unwrap();
    let hits = search_bytes(&pattern, "f", b"no\nbaa aa\n\nxa\n", 10);
    assert_eq!(hits.len(), 2);
    assert_eq!((hits[0].line, hits[0].col, hits[0].text.as_str()), (1, 1, "baa aa"));
    assert_eq!((hits[1].line, hits[1].col), (3, 1));
    assert!(search_bytes(&pattern, "f", b"\0aaa\n", 10).is_empty());
    assert!(search_bytes(&pattern, "f", &[0xff, b'a', b'\n'], 10).is_empty(), "what isn't text isn't searched");
    assert_eq!(search_bytes(&pattern, "f", b"a\na\na\n", 2).len(), 2);
}

#[test]
fn configuration_lines_become_option_words() {
    let (words, bad) = parse_config("# comment\n[editor]\nnumber = true\nai = false\nts = 4 # four\nnot a line\nmakeprg = \"cargo check\"\nname = what\n");
    assert_eq!(words, ["number", "noai", "ts=4", "makeprg=cargo check"]);
    assert_eq!(bad, [5, 7]);
}
