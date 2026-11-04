use oscar_ui::widgets::Block;
use oscar_text::Align;
use oscar_webb3::markdown::{blocks, blocks_with, plain_text};
use oscar_webb3::tags::{self, Segment, Source};

fn texts(source: &str) -> Vec<String> {
    blocks(source).into_iter().map(|b| b.text).collect()
}
fn one(source: &str) -> Block {
    let mut list = blocks(source);
    assert_eq!(list.len(), 1, "{list:?}");
    list.remove(0)
}

#[test]
fn paragraphs_and_breaks() {
    assert_eq!(texts("one\ntwo\n\nthree  \nfour"), ["one two", "three\nfour"]);
    let list = blocks("a\n\nb");
    assert_eq!((list[0].above, list[1].above > 0), (0, true));
}

#[test]
fn emphasis_and_inline_code_are_spans_over_the_right_words() {
    let b = one("plain **bold** *it* ~~old~~ `code`");
    assert_eq!(b.text, "plain bold it old code");
    let span = |word: &str| b.spans.iter().find(|s| &b.text[s.range.clone()] == word).unwrap_or_else(|| panic!("{word}"));
    assert!(span("bold").bold);
    assert!(span("it").italic);
    assert!(span("old").strike);
    assert!(span("code").mono);
    assert_eq!(b.fills.len(), 1);
    assert_eq!(&b.text[b.fills[0].0.clone()], "code");
}

#[test]
fn headings_are_large_and_bold() {
    let list = blocks("# One\n\n### Three\n\n###### Six");
    assert!(list[0].size > list[1].size);
    assert!(list[0].spans[0].bold && list[2].spans[0].bold);
    assert_eq!(list[2].size, None);
}

#[test]
fn lists_nest_and_number_from_where_they_start() {
    let list = blocks("- one\n- two\n  - inner\n\n3. three\n4. four");
    let got: Vec<(&str, &str, u32)> = list.iter().map(|b| (b.marker.as_str(), b.text.as_str(), b.indent)).collect();
    assert_eq!(got, [("•", "one", 1), ("•", "two", 1), ("•", "inner", 2), ("3.", "three", 1), ("4.", "four", 1)]);
    assert_eq!(texts("- [x] done\n- [ ] not"), ["[x] done", "[ ] not"]);
}

#[test]
fn a_second_paragraph_in_an_item_has_no_marker() {
    let list = blocks("- first\n\n  second\n- third");
    let got: Vec<(&str, &str)> = list.iter().map(|b| (b.marker.as_str(), b.text.as_str())).collect();
    assert_eq!(got, [("•", "first"), ("", "second"), ("•", "third")]);
}

#[test]
fn quotes_count_their_depth() {
    let list = blocks("> one\n>\n> > two\n\nthree");
    let got: Vec<(&str, u32)> = list.iter().map(|b| (b.text.as_str(), b.quote)).collect();
    assert_eq!(got, [("one", 1), ("two", 2), ("three", 0)]);
}

#[test]
fn code_blocks_keep_their_lines_and_copy_as_written() {
    let b = one("```rust\nfn main() {\n    let x = \"a\";\n}\n```");
    assert_eq!(b.text, "fn main() {\n    let x = \"a\";\n}");
    assert!(b.mono && b.background.is_some());
    assert_eq!(b.copy.as_deref(), Some(b.text.as_str()));
    assert_eq!(one("    indented").text, "indented");
    // What's still arriving is code too.
    assert_eq!(one("```\nnot closed").text, "not closed");
    // No font draws a tab, so it shows as spaces and copies as it was.
    let b = one("```\na\tb\n```");
    assert_eq!((b.text.as_str(), b.copy.as_deref()), ("a    b", Some("a\tb")));
    // A control character shows as a placeholder and copies as it was.
    let b = one("```\na\u{7}b\n```");
    assert_eq!((b.text.as_str(), b.copy.as_deref()), ("a\u{fffd}b", Some("a\u{7}b")));
}

#[test]
fn links_lead_only_where_they_may() {
    let b = one("[ok](https://a.example/x) [mail](mailto:a@b.c) [own](#/s/1) [bad](javascript:alert(1)) [rel](/a/b)");
    let got: Vec<(&str, &str)> = b.links.iter().map(|(r, u)| (&b.text[r.clone()], u.as_str())).collect();
    assert_eq!(got, [("ok", "https://a.example/x"), ("mail", "mailto:a@b.c"), ("own", "#/s/1")]);
    assert_eq!(b.text, "ok mail own bad rel");
}

#[test]
fn bare_addresses_become_links_without_the_end_of_the_sentence() {
    let b = one("See https://a.example/x_y. Or (http://b.example/), not xhttp://c.example nor http://.");
    let got: Vec<&str> = b.links.iter().map(|(_, u)| u.as_str()).collect();
    assert_eq!(got, ["https://a.example/x_y", "http://b.example/"]);
    assert_eq!(b.text, "See https://a.example/x_y. Or (http://b.example/), not xhttp://c.example nor http://.");
    assert!(one("`https://a.example`").links.is_empty());
    assert!(one("```\nhttps://a.example\n```").links.is_empty());
}

#[test]
fn raw_html_is_only_text() {
    assert_eq!(one("a <b>c</b> d").text, "a <b>c</b> d");
    assert_eq!(one("<script>alert(1)</script>").text, "<script>alert(1)</script>");
    assert!(one("<img src=x onerror=y>").links.is_empty());
}

#[test]
fn pictures_show_their_words_and_lead_to_their_address() {
    let b = one("![a cat](https://a.example/cat.png)");
    assert_eq!(b.text, "a cat");
    assert_eq!(b.links[0].1, "https://a.example/cat.png");
    let b = one("![](https://a.example/cat.png)");
    assert_eq!(b.text, "https://a.example/cat.png");
    assert_eq!(one("![a cat](file:///etc/passwd)").links.len(), 0);
}

#[test]
fn a_table_is_cells_in_equal_columns() {
    let list = blocks("before\n\n| a | **b** |\n|:--|--:|\n| 1 | `2` |\n| | x y |\n\nafter");
    let cells: Vec<(&str, Option<(u32, u32)>)> = list.iter().map(|b| (b.text.as_str(), b.cell.map(|c| (c.column, c.columns)))).collect();
    assert_eq!(
        cells,
        [
            ("before", None),
            ("a", Some((0, 2))),
            ("b", Some((1, 2))),
            ("1", Some((0, 2))),
            ("2", Some((1, 2))),
            ("", Some((0, 2))),
            ("x y", Some((1, 2))),
            ("after", None),
        ]
    );
    // Headings are strong, columns align as they ask, and inline marks work in cells.
    assert!(list[1].spans[0].bold && list[2].spans.iter().any(|s| s.bold));
    assert_eq!((list[1].align, list[2].align, list[3].align, list[4].align), (Align::Start, Align::End, Align::Start, Align::End));
    assert!(list[4].spans[0].mono);
    // Only the first cell has space above it, and what follows the table has its own.
    assert!(list[1].above > 0 && list[2..7].iter().all(|b| b.above == 0) && list[7].above > 0);
}

#[test]
fn a_heading_with_no_alignment_is_centered_as_in_a_browser() {
    let list = blocks("| a | b |\n|---|---|\n| 1 | 2 |\n");
    assert_eq!((list[0].align, list[2].align), (Align::Center, Align::Start));
}

#[test]
fn above_six_columns_each_value_stacks_under_its_heading() {
    let head = "| a | b | c | d | e | f | g |\n|---|---|---|---|---|---|---|\n";
    let list = blocks(&format!("{head}| 1 | | 3 | 4 | 5 | 6 | **7** |\n| 8 | 9 | 10 | 11 | 12 | 13 | 14 |\n"));
    assert!(list.iter().all(|b| b.cell.is_none()));
    let text: Vec<&str> = list.iter().map(|b| b.text.as_str()).collect();
    assert_eq!(&text[..5], ["a", "1", "b", "c", "3"]);
    assert_eq!(&text[11..13], ["g", "7"]);
    assert_eq!(&text[13..15], ["a", "8"]);
    assert!(list[0].spans[0].bold && list[13].spans[0].bold && list[12].spans[0].bold);
    assert!(list[13].above > list[2].above, "rows stand apart");
    // Six still fit as columns.
    let six = blocks("| a | b | c | d | e | f |\n|---|---|---|---|---|---|\n| 1 | 2 | 3 | 4 | 5 | 6 |\n");
    assert!(six.iter().all(|b| b.cell.is_some_and(|c| c.columns == 6)));
    // With no rows it still says what its headings said.
    assert_eq!(one(head).text, "a · b · c · d · e · f · g");
}

#[test]
fn an_image_tag_naming_a_file_is_that_file_in_place() {
    let files = |path: &str, words: &str| (path == "/shot.png").then(|| Block::plain(format!("picture:{words}")));
    let list = blocks_with("Before ![a *cat*](/shot.png) after ![b](/other.png)", Some(&files));
    let text: Vec<&str> = list.iter().map(|b| b.text.as_str()).collect();
    assert_eq!(text, ["Before", "picture:a cat", "after b"]);
    assert!(list[2].links.is_empty());
}

#[test]
fn a_rule_is_a_rule() {
    let list = blocks("a\n\n---\n\nb");
    assert!(list[1].rule && list[1].text.is_empty());
}

#[test]
fn titles_are_plain() {
    assert_eq!(plain_text("**Fix** the `build`"), "Fix the build");
}

/// Random Markdown: ranges must stay inside the text, on character boundaries.
#[test]
fn nothing_written_can_break_it() {
    const BITS: &[&str] = &[
        "**", "*", "_", "~~", "`", "```\n", "\n", "\n\n", "- ", "1. ", "> ", "# ", "[", "](", ")", "![", "|", "---", "<b>", "</b>", "<!--", "\\", "&amp;",
        "https://a.b/", " ", "word", "|---|---|\n", "| a | b |\n", "|:-:|\n", "|",  "é", "日本語", "مرحبا", "\t", "    ", "[x] ", "\u{7}", "\u{202e}", "[1]: http://a\n",
    ];
    let mut state = 0x2545_f491_4f6c_dd1du64;
    let mut next = move |limit: usize| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state % limit as u64) as usize
    };
    for _ in 0..3000 {
        let source: String = (0..next(40)).map(|_| BITS[next(BITS.len())]).collect();
        for b in blocks(&source) {
            for (range, _) in &b.links {
                assert!(b.text.get(range.clone()).is_some(), "{source:?}: {range:?} of {:?}", b.text);
            }
            for (range, _) in &b.fills {
                assert!(b.text.get(range.clone()).is_some(), "{source:?}");
            }
            for span in &b.spans {
                assert!(b.text.get(span.range.clone()).is_some(), "{source:?}");
            }
            assert!(b.indent <= 8 && b.quote <= 8);
            if let Some(cell) = b.cell {
                assert!(cell.column < cell.columns, "{source:?}");
            }
        }
    }
    // Nesting beyond what fits still reads.
    let deep = format!("{}deep", "> ".repeat(500));
    assert!(blocks(&deep).iter().any(|b| b.text == "deep" && b.quote <= 8));
}

#[test]
fn segments_split_what_this_source_can_write() {
    let human = Source::default();
    let webb3 = Source { webb3: true, ..Source::default() };
    let harness = Source { harness: true, ..Source::default() };
    let tag = |s: &Segment| match s {
        Segment::Tag(t) => t.name.clone(),
        Segment::Text(t) => format!("text:{t}"),
    };
    let names = |text: &str, source| tags::segments(text, source).iter().map(tag).collect::<Vec<_>>();
    assert_eq!(names("a<webb3-wake>b</webb3-wake>c", webb3), ["text:a", "webb3-wake", "text:c"]);
    assert_eq!(names("a<webb3-wake>b</webb3-wake>c", human), ["text:a<webb3-wake>b</webb3-wake>c"]);
    assert_eq!(names("<system-reminder>r</system-reminder>", human), ["system-reminder"]);
    assert_eq!(names("<task-notification>r</task-notification>", human), ["text:<task-notification>r</task-notification>"]);
    assert_eq!(names("<task-notification>r</task-notification>", harness), ["task-notification"]);
    // What isn't well formed stays text: it may be the user's.
    assert_eq!(names("<system-reminder>never closed", human), ["text:<system-reminder>never closed"]);
    assert_eq!(names("<system-reminder x=1>a</system-reminder>", human), ["text:<system-reminder x=1>a</system-reminder>"]);
    assert_eq!(names("<webb3->a</webb3->", webb3), ["text:<webb3->a</webb3->"]);
    assert_eq!(names("<webb3-Upper>a</webb3-Upper>", webb3), ["text:<webb3-Upper>a</webb3-Upper>"]);
    assert_eq!(names("1 < 2 <3", webb3), ["text:1 < 2 <3"]);
    // Any webb3 tag in webb3's text is read, known or not.
    assert_eq!(names("<webb3-new-thing>a</webb3-new-thing>", webb3), ["webb3-new-thing"]);
}

#[test]
fn attributes_and_closing_tags_read_as_they_are_written() {
    let source = Source { webb3: true, ..Source::default() };
    let [Segment::Tag(t)] = &tags::segments("<webb3-task name=\"a &amp; &quot;b&quot;\" n=\"\" >hi</webb3-task >", source)[..] else { panic!() };
    assert_eq!((t.attr("name"), t.attr("n"), t.attr("x"), t.body.as_str()), (Some("a & \"b\""), Some(""), None, "hi"));
    // The Claude app repeats the attributes on the closing tag of pasted content.
    let [Segment::Tag(t)] = &tags::segments("<pasted_content id=\"1\">p</pasted_content id=\"1\">", Source::default())[..] else { panic!() };
    assert_eq!(t.body, "p");
}

#[test]
fn tool_text_loses_only_what_wraps_all_of_it() {
    assert_eq!(tags::tool_text("<tool_use_error>x</tool_use_error>"), ("x".to_string(), vec![]));
    assert_eq!(tags::tool_text("a <tool_use_error>x</tool_use_error>").0, "a <tool_use_error>x</tool_use_error>");
    let (text, reminders) = tags::tool_text("out\n<system-reminder>one</system-reminder>\n<system-reminder>two</system-reminder>\n");
    assert_eq!((text.as_str(), reminders), ("out", vec!["one".to_string(), "two".to_string()]));
}

#[test]
fn first_sentences_end_where_the_next_begins() {
    assert_eq!(tags::first_sentence("One thing. Two things."), ("One thing.".to_string(), true));
    assert_eq!(tags::first_sentence("Version 1.2 of it"), ("Version 1.2 of it".to_string(), false));
    assert_eq!(tags::first_sentence("# Head\nmore"), ("Head".to_string(), true));
    assert_eq!(tags::first_sentence("- item"), ("item".to_string(), false));
    let (long, more) = tags::first_sentence(&"word ".repeat(100));
    assert!(more && long.ends_with('…') && long.len() < 170);
}

#[test]
fn heartbeats_and_fields() {
    assert_eq!(tags::trailing_heartbeat("hi\n<heartbeat>b</heartbeat>\n"), ("hi", Some("b")));
    assert_eq!(tags::trailing_heartbeat("<heartbeat>b</heartbeat> hi"), ("<heartbeat>b</heartbeat> hi", None));
    assert_eq!(tags::field("<a> x </a>", "a"), Some("x"));
    assert_eq!(tags::without_fields("keep <a>drop</a> this <b"), "keep  this <b");
}
