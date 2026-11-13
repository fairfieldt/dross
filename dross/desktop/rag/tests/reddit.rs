//! The table in 1.7, row by row, and where an address leads. Everything is a string in,
//! a value out: nothing here opens a window.

use oscar_intl::Intl;
use oscar_rag::reddit::{self, Link};

/// The words are English; the marks are what's being tested.
fn words(source: &str) -> String {
    reddit::text(source, "t1_c1", &Intl::new(&[])).source
}

fn hidden(source: &str) -> Vec<String> {
    reddit::text(source, "t1_c1", &Intl::new(&[])).hidden
}

/// A group or a user, written as a link Rag opens itself.
fn opens(written: &str, to: &str) -> String {
    format!("[{written}](rag:{to})")
}

#[test]
fn a_group_named_in_plain_text_is_a_link() {
    // 1.7: `r/name`, `/r/name`, `u/name`, `/u/name` in plain text.
    assert_eq!(
        words("ask in r/rust"),
        format!("ask in {}", opens("r/rust", "r/rust"))
    );
    assert_eq!(
        words("ask in /r/rust"),
        format!("ask in {}", opens("/r/rust", "r/rust"))
    );
    assert_eq!(
        words("ask u/seaofbroccoli"),
        format!("ask {}", opens("u/seaofbroccoli", "u/seaofbroccoli"))
    );
    assert_eq!(
        words("ask /u/seaofbroccoli"),
        format!("ask {}", opens("/u/seaofbroccoli", "u/seaofbroccoli"))
    );
    // At the start and the end of a line, and between marks.
    assert_eq!(words("r/rust"), opens("r/rust", "r/rust"));
    assert_eq!(
        words("see r/rust."),
        format!("see {}.", opens("r/rust", "r/rust"))
    );
    assert_eq!(
        words("(r/rust)"),
        format!("({})", opens("r/rust", "r/rust"))
    );
    assert_eq!(
        words("**r/rust**"),
        format!("**{}**", opens("r/rust", "r/rust"))
    );
    // Two in one line, and the same one twice.
    assert_eq!(
        words("r/rust and r/programming, then r/rust again"),
        format!(
            "{} and {}, then {} again",
            opens("r/rust", "r/rust"),
            opens("r/programming", "r/programming"),
            opens("r/rust", "r/rust")
        )
    );
}

#[test]
fn a_name_that_isn_t_one_is_left_as_it_was_written() {
    // Not a group's or a user's name: something else, with an `r/` in the middle of it.
    for left in [
        "look at example.com/r/rust",
        "a/path/r/rust",
        "the r_rust crate",
        "or/r/rust",
        "see Xr/rust",
        "an r/ name",
        "r/ and u/",
        "self/r/rust",
        "r/verylonggroupnamethatcouldneverbeone",
    ] {
        assert_eq!(words(left), left, "{left} should be left alone");
    }
    // A name stops where the name stops, and the rest of what was written is written on.
    assert_eq!(
        words("u/has space"),
        format!("{} space", opens("u/has", "u/has"))
    );
    assert_eq!(words("u/a-b"), opens("u/a-b", "u/a-b"));
    assert_eq!(
        words("r/rust-lang"),
        format!("{}-lang", opens("r/rust", "r/rust"))
    );
}

#[test]
fn nothing_inside_code_is_rewritten() {
    // 1.7's rows are about plain text. A group named in a command is a group named in
    // a command, and a fenced block is the same at any length.
    for left in [
        "run `r/rust` first",
        "run ``u/name`` first",
        "`see r/rust and >!hidden!< and ^word`",
        "```\nr/rust\n```",
        "```sh\ncd /r/rust\n```",
        "    r/indented",
        "~~~\nu/name\n~~~",
    ] {
        assert_eq!(words(left), left, "{left} should be left alone");
    }
    // Around it, still.
    assert_eq!(
        words("use `r/rust` in r/rust"),
        format!("use `r/rust` in {}", opens("r/rust", "r/rust"))
    );
    assert_eq!(
        words("a\n\n```\nr/rust\n```\n\nr/rust"),
        format!("a\n\n```\nr/rust\n```\n\n{}", opens("r/rust", "r/rust"))
    );
}

#[test]
fn a_link_already_says_where_it_leads() {
    // A name in a link's words or address is part of that link.
    for left in [
        "[r/rust](https://example.test)",
        "[see this](/r/rust)",
        "[u/name](https://reddit.com/u/name)",
        "![r/rust](https://i.redd.it/x.jpg)",
    ] {
        assert_eq!(words(left), left, "{left} should be left alone");
    }
}

#[test]
fn raw_html_is_left_for_the_reader_to_show_as_text() {
    // 1.7's last row: a whole block of it is shown as words, so there is nothing there
    // to rewrite. A tag here and there leaves the words around it to be read.
    for left in [
        "<div>\nsee r/rust\n</div>",
        "<table>\n<tr>r/rust</tr>\n</table>",
    ] {
        assert_eq!(words(left), left, "{left} should be left alone");
    }
    // A tag in the middle of a line leaves the rest of the line to be read.
    assert_eq!(
        words("see <b>bold</b> in r/rust"),
        format!("see <b>bold</b> in {}", opens("r/rust", "r/rust"))
    );
}

#[test]
fn a_superscript_is_only_its_words() {
    // 1.7: `^word`, `^(several words)`. There is no superscript.
    assert_eq!(words("this^note"), "thisnote");
    assert_eq!(words("^note"), "note");
    assert_eq!(
        words("this ^(several words) here"),
        "this several words here"
    );
    assert_eq!(words("^one ^two"), "one two");
    // Marks inside it are read after it, as words.
    assert_eq!(
        words("^(see r/rust)"),
        format!("see {}", opens("r/rust", "r/rust"))
    );
}

#[test]
fn a_caret_that_is_not_one_is_a_caret() {
    for left in ["a ^ b", "^", "^ ", "^^", "^(", "a ^ b", "10 ^ 2"] {
        // A caret with nothing to hold is kept; `^(` with no end is not a mark.
        let out = words(left);
        assert!(!out.contains("rag:"), "{left} became {out}");
        assert!(!out.is_empty() || left.is_empty());
    }
    // A caret with nothing after it, or one that never closes, is a caret.
    assert_eq!(words("a^"), "a^");
    assert_eq!(words("^^"), "^^");
    assert_eq!(words("^("), "^(");
}

#[test]
fn a_hidden_passage_becomes_a_link_and_keeps_its_words() {
    // 1.7: `>!hidden!<` shows `Spoiler` as a link; the words come back from the model.
    assert_eq!(
        words("the answer is >!42!<"),
        "the answer is [Spoiler](rag:spoiler/t1_c1/0)"
    );
    assert_eq!(hidden("the answer is >!42!<"), ["42"]);
    // Several, in the order they come, each with its own place.
    assert_eq!(
        words(">!one!< then >!two!<"),
        "[Spoiler](rag:spoiler/t1_c1/0) then [Spoiler](rag:spoiler/t1_c1/1)"
    );
    assert_eq!(hidden(">!one!< then >!two!<"), ["one", "two"]);
    // Its words can be a whole paragraph, and hold marks of their own.
    assert_eq!(
        hidden(">!a whole **paragraph** of it!<"),
        ["a whole **paragraph** of it"]
    );
}

#[test]
fn a_spoiler_that_never_ends_is_words() {
    for left in [">!never ends", ">!", "see >!<!", "a !< b"] {
        let out = words(left);
        assert!(!out.contains("rag:"), "{left} became {out}");
        assert!(hidden(left).is_empty(), "{left} hid something");
    }
}

#[test]
fn a_group_or_a_user_address_opens_in_rag() {
    // 1.7: a link to Reddit that Rag can show.
    use Link::*;
    for href in [
        "https://reddit.com/r/rust",
        "https://reddit.com/r/rust/",
        "https://www.reddit.com/r/rust",
        "https://old.reddit.com/r/rust/",
        "https://new.reddit.com/r/rust/new",
        "http://reddit.com/r/rust",
        "//reddit.com/r/rust",
    ] {
        assert_eq!(reddit::link(href), Group("rust".into()), "{href}");
    }
    for (href, name) in [
        ("https://reddit.com/user/seaofbroccoli", "seaofbroccoli"),
        ("https://reddit.com/u/seaofbroccoli/", "seaofbroccoli"),
        ("https://old.reddit.com/user/a-b", "a-b"),
    ] {
        assert_eq!(reddit::link(href), User(name.into()), "{href}");
    }
}

#[test]
fn a_post_or_a_comment_address_opens_in_rag() {
    use Link::*;
    let post = |group: &str, link: &str, at: Option<&str>| Post {
        group: group.into(),
        link: link.into(),
        at: at.map(str::to_string),
    };
    for href in [
        "https://reddit.com/r/rust/comments/z1/a_title",
        "https://reddit.com/r/rust/comments/z1/",
        "https://reddit.com/r/rust/comments/z1",
        "https://old.reddit.com/r/rust/comments/z1/a_title/",
        "https://reddit.com/r/rust/comments/z1/a_title?context=3",
    ] {
        assert_eq!(reddit::link(href), post("rust", "z1", None), "{href}");
    }
    // A comment's own address names the comment, in its path or as a question.
    for href in [
        "https://reddit.com/r/rust/comments/z1/a_title/t1_c3/",
        "https://reddit.com/r/rust/comments/z1/a_title/?comment=t1_c3",
        "https://reddit.com/r/rust/comments/z1/#t1_c3",
    ] {
        assert_eq!(
            reddit::link(href),
            post("rust", "z1", Some("t1_c3")),
            "{href}"
        );
    }
}

#[test]
fn an_address_that_only_looks_like_reddit_is_not() {
    // The look-alikes: a host that ends with the words, a host that starts with them,
    // a host that is nearly one, an address with no host at all.
    for href in [
        "https://reddit.com.evil.test/r/rust",
        "https://notreddit.com/r/rust",
        "https://reddit.co/r/rust",
        "https://reddit.com@evil.test/r/rust",
        "https://evil.test/?to=https://reddit.com/r/rust",
        "https://reddit.community/r/rust",
        "https://www.reddit.com.evil.test",
        "reddit.com/r/rust",
        "/r/rust",
        "r/rust",
        "https://redd.it/z1",
        "https://i.redd.it/x.jpg",
        "https://reddit.com",
        "https://reddit.com/r/rust/comments",
        "https://reddit.com/r//",
        "mailto:someone@reddit.com",
    ] {
        assert_eq!(reddit::link(href), Link::Outside(href.into()), "{href}");
    }
}

#[test]
fn rag_s_own_targets_are_read_back() {
    // What [reddit::text] writes, and what the reading pane's own links carry (2.7).
    assert_eq!(reddit::link("rag:r/rust"), Link::Group("rust".into()));
    assert_eq!(
        reddit::link("rag:u/seaofbroccoli"),
        Link::User("seaofbroccoli".into())
    );
    assert_eq!(
        reddit::link("rag:post/rust/z1"),
        Link::Post {
            group: "rust".into(),
            link: "z1".into(),
            at: None
        }
    );
    assert_eq!(
        reddit::link("rag:post/rust/z1#t1_c3"),
        Link::Post {
            group: "rust".into(),
            link: "z1".into(),
            at: Some("t1_c3".into())
        }
    );
    assert_eq!(
        reddit::link("rag:spoiler/t1_c1/2"),
        Link::Spoiler {
            id: "t1_c1".into(),
            at: 2
        }
    );
    assert_eq!(reddit::link("rag:sort"), Link::Sort);

    // One that isn't shaped right is shown as the address it is.
    for href in [
        "rag:nothing",
        "rag:r/",
        "rag:r/not a group",
        "rag:u/",
        "rag:post/rust",
        "rag:post/rust/z1/extra",
        "rag:post//z1",
        "rag:spoiler/t1_c1",
        "rag:spoiler/t1_c1/x",
        "rag:spoiler/nope/0",
        "rag:sort/extra",
    ] {
        assert_eq!(reddit::link(href), Link::Outside(href.into()), "{href}");
    }
}

#[test]
fn a_target_is_read_whatever_its_case_or_its_spaces() {
    assert_eq!(
        reddit::link("  https://REDDIT.com/r/rust  "),
        Link::Group("rust".into())
    );
    assert_eq!(reddit::link("RAG:r/rust"), Link::Group("rust".into()));
    assert_eq!(
        reddit::link("HTTPS://OLD.REDDIT.COM/r/rust/comments/z1/t/"),
        Link::Post {
            group: "rust".into(),
            link: "z1".into(),
            at: None,
        }
    );
}

#[test]
fn a_compound_or_a_reserved_group_is_its_own() {
    // 2.2's names are the ones that mean something: a compound, `all`, `front`.
    assert_eq!(
        reddit::link("https://reddit.com/r/all"),
        Link::Group("all".into())
    );
    assert_eq!(
        reddit::link("https://reddit.com/r/games+boards"),
        Link::Group("games+boards".into())
    );
    assert_eq!(
        reddit::link("https://reddit.com/r/games+boards/comments/z1/t/"),
        Link::Post {
            group: "games+boards".into(),
            link: "z1".into(),
            at: None
        }
    );
}

#[test]
fn a_whole_comment_keeps_everything_that_isnt_a_mark() {
    // A real comment: code, a link, a quote, a list, and marks between them.
    let source = concat!(
        "I use `cargo run` in r/rust for this.\n\n",
        "> quoted: see u/name\n\n",
        ">!and the punchline!<\n\n",
        "1. first, with r/programming\n",
        "2. second ^note\n\n",
        "```\n$ cd /r/rust\n```\n\n",
        "see [the docs](https://docs.rs/rust) or [r/rust](https://reddit.com/r/rust)\n",
    );
    let out = words(source);
    assert!(out.contains("`cargo run` in [r/rust](rag:r/rust)"), "{out}");
    assert!(out.contains("> quoted: see [u/name](rag:u/name)"), "{out}");
    assert!(out.contains("[Spoiler](rag:spoiler/t1_c1/0)"), "{out}");
    assert!(
        out.contains("1. first, with [r/programming](rag:r/programming)"),
        "{out}"
    );
    assert!(out.contains("2. second note\n"), "{out}");
    assert!(out.contains("```\n$ cd /r/rust\n```"), "{out}");
    assert!(out.contains("[the docs](https://docs.rs/rust)"), "{out}");
    assert!(out.contains("[r/rust](https://reddit.com/r/rust)"), "{out}");
    // One hidden passage, and it's the one from the spoiler.
    assert_eq!(hidden(source), ["and the punchline"]);
}

#[test]
fn nothing_written_can_break_it() {
    // A text of nothing but marks, in the wrong order, at any length.
    let mut long = String::from("r/");
    long.push_str(&"a".repeat(500));
    for source in [
        "",
        "^",
        ">",
        "!<",
        ">!",
        "^(",
        "^)",
        "r/",
        "/r/",
        "u/",
        "/u/",
        "^^^",
        ">!>!<!<!",
        "^(((((((((((((((",
        &long,
        &">!".repeat(200),
        &"r/rust ".repeat(200),
        &"`".repeat(50),
        &"^".repeat(100),
    ] {
        let text = reddit::text(source, "t3_z1", &Intl::new(&[]));
        // It says something, and every spoiler it hides is one it linked.
        assert_eq!(
            text.source.matches("rag:spoiler/").count(),
            text.hidden.len(),
            "{source:?} hid {} and linked {}",
            text.hidden.len(),
            text.source.matches("rag:spoiler/").count()
        );
    }
}

#[test]
fn a_spoiler_is_looked_up_by_the_thing_it_is_in() {
    // The id the words are given is the one the link carries, so two comments' spoilers
    // can't be confused.
    let one = reddit::text(">!mine!<", "t1_c1", &Intl::new(&[]));
    let other = reddit::text(">!mine!<", "t3_z2", &Intl::new(&[]));
    assert_eq!(one.source, "[Spoiler](rag:spoiler/t1_c1/0)");
    assert_eq!(other.source, "[Spoiler](rag:spoiler/t3_z2/0)");
    // The words it hid are the words the reading pane goes back to the body for.
    assert_eq!(one.hidden, ["mine"]);
    assert_eq!(other.hidden, ["mine"]);
}
