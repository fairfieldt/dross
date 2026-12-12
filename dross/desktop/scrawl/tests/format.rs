//! What the file says, what the page shows, and that changing one changes the other only as it should.
use oscar_scrawl::{
    doc::{Alignment, Attr, Kind, Length, Marker, parse, to_source},
    model::{Level, Model},
};
use oscar_ui::widgets::Place;

fn at(block: usize, byte: usize) -> Place {
    Place { block, byte }
}
fn shown(model: &Model) -> Vec<String> {
    model.doc().blocks.iter().map(|b| b.text()).collect()
}

#[test]
fn inline_styles_show_without_their_markup() {
    let doc = parse("plain **bold** and *it* ~~gone~~ `code` [u]{.underline}\n");
    let block = &doc.blocks[0];
    assert_eq!(block.text(), "plain bold and it gone code u");
    let style = |word: &str| {
        block.runs.iter().find(|r| r.text == word).map(|r| r.style.clone()).unwrap()
    };
    assert!(style("bold").bold);
    assert!(style("it").italic);
    assert!(style("gone").strike);
    assert!(style("code").code);
    assert!(style("u").underline);
}

#[test]
fn a_span_sets_a_font_and_size_and_may_hold_emphasis() {
    let doc = parse("x [a **b**]{font=\"TeX Gyre Heros\" size=14} y");
    let block = &doc.blocks[0];
    assert_eq!(block.text(), "x a b y");
    let b = block.runs.iter().find(|r| r.text == "b").unwrap();
    assert!(b.style.bold);
    assert_eq!(b.style.font.as_deref(), Some("TeX Gyre Heros"));
    assert_eq!(b.style.size, Some(14));
    let a = block.runs.iter().find(|r| r.text == "a ").unwrap();
    assert!(!a.style.bold);
    assert_eq!(a.style.size, Some(14));
}

#[test]
fn brackets_that_are_not_spans_stay() {
    for text in ["a [b] c", "a [b]{ c", "a [b]{nope} c", "\\[a]{.underline}"] {
        let doc = parse(text);
        assert!(doc.blocks[0].text().contains(']'), "{text}");
    }
}

#[test]
fn every_kind_of_block() {
    let doc = parse(
        "# One\n\nbody\n\n- a\n- b\n\n3. c\n\n> quoted\n\n```\ncode\n\nmore\n```\n\n---\n\n![Can](can.png){width=2in}\n",
    );
    let kinds: Vec<_> = doc.blocks.iter().map(|b| b.kind.clone()).collect();
    assert_eq!(kinds[0], Kind::Heading(1));
    assert_eq!(doc.blocks[2].marker, Some(Marker::Bullet));
    assert_eq!(doc.blocks[3].marker, Some(Marker::Bullet));
    assert_eq!(doc.blocks[4].marker, Some(Marker::Number(3)));
    assert_eq!(doc.blocks[5].quote, 1);
    assert_eq!(kinds[6], Kind::Code);
    assert_eq!(doc.blocks[6].text(), "code\n\nmore");
    assert_eq!(kinds[7], Kind::Rule);
    assert_eq!(
        kinds[8],
        Kind::Picture {
            dest: "can.png".into(),
            alt: "Can".into(),
            width: Some(Length::Mils(2000)),
        }
    );
}

#[test]
fn the_metadata_block_sets_the_page_and_font_and_doesnt_show() {
    let doc = parse("---\nfont: TeX Gyre Termes 11\npage: { size: a4, margins: 1.5in, left: 2in }\nother: kept\n---\n\nText\n");
    let front = doc.front.as_ref().unwrap();
    assert_eq!(front.font, Some(("TeX Gyre Termes".into(), 11)));
    assert_eq!(front.page.width, 8268);
    assert_eq!(front.page.left, 2000);
    assert_eq!(front.page.right, 1500);
    assert_eq!(doc.blocks.len(), 1);
    assert_eq!(doc.blocks[0].text(), "Text");
}

#[test]
fn a_div_aligns_what_is_in_it_and_its_fences_dont_show() {
    let doc = parse("before\n\n::: {align=center}\nmiddle\n\nalso\n:::\n\nafter\n");
    let found: Vec<_> = doc.blocks.iter().map(|b| (b.text(), b.align)).collect();
    assert_eq!(
        found,
        [
            ("before".to_string(), Alignment::Left),
            ("middle".to_string(), Alignment::Center),
            ("also".to_string(), Alignment::Center),
            ("after".to_string(), Alignment::Left),
        ]
    );
}

#[test]
fn a_fence_in_code_is_code() {
    let doc = parse("```\n::: {align=center}\n```\n");
    assert_eq!(doc.divs.len(), 0);
    assert_eq!(doc.blocks[0].text(), "::: {align=center}");
}

#[test]
fn footnotes_go_to_the_end_numbered_as_mentioned() {
    let doc = parse("[^b]: second note\n\nfirst[^a] then[^b]\n\n[^a]: first note\n\nlast\n");
    let texts: Vec<_> = doc.blocks.iter().map(|b| b.text()).collect();
    assert_eq!(texts, ["first¹ then²", "last", "first note", "second note"]);
    assert_eq!(doc.blocks[2].footnote, Some(1));
    assert_eq!(doc.blocks[3].footnote, Some(2));
}

#[test]
fn blank_lines_beyond_the_first_are_empty_paragraphs() {
    let texts = |source: &str| -> Vec<String> { parse(source).blocks.iter().map(|b| b.text()).collect() };
    assert_eq!(texts(""), [""]);
    assert_eq!(texts("a\n"), ["a"]);
    assert_eq!(texts("a\n\n"), ["a", ""]);
    assert_eq!(texts("a\n\nb"), ["a", "b"]);
    assert_eq!(texts("a\n\n\n\nb"), ["a", "", "b"]);
    assert_eq!(texts("a\n\n\n\n"), ["a", "", ""]);
    assert_eq!(texts("\n\nb"), ["", "b"]);
}

#[test]
fn typing_changes_only_those_bytes() {
    let source = "# Keep  this #\n\nOne *two*  three\n\n* odd   list\n";
    let mut model = Model::new(source);
    let block = 1;
    let end = model.doc().blocks[block].len();
    let selection = model.replace(at(block, end), at(block, end), "!", None);
    assert_eq!(selection.1, at(block, end + 1));
    assert_eq!(model.source(), "# Keep  this #\n\nOne *two*  three!\n\n* odd   list\n");
}

#[test]
fn what_is_typed_takes_the_style_before_it() {
    let mut model = Model::new("a **bold** c");
    // After "bold", before the closing markers.
    model.replace(at(0, 6), at(0, 6), "er", None);
    assert_eq!(model.source(), "a **bolder** c");
    assert_eq!(shown(&model), ["a bolder c"]);
}

#[test]
fn typing_markup_stays_what_was_typed() {
    for typed in ["*", "**x**", "# ", "- ", "1. ", "`", "[a](b)", "> ", "_x_", "<b>", "&amp;", "---", "```", "[a]: b", ":::", "    x", "\\", "[^1]"] {
        let mut model = Model::new("");
        let mut byte = 0;
        for c in typed.chars() {
            let text = c.to_string();
            model.replace(at(0, byte), at(0, byte), &text, None);
            byte += text.len();
            let blocks = shown(&model);
            assert_eq!(blocks, [&typed[..byte]], "typing {typed:?} wrote {:?}", model.source());
        }
    }
}

#[test]
fn trailing_spaces_move_the_caret() {
    let mut model = Model::new("");
    let mut byte = 0;
    for c in "two words ".chars() {
        let text = c.to_string();
        let selection = model.replace(at(0, byte), at(0, byte), &text, None);
        byte += 1;
        assert_eq!(selection.1, at(0, byte));
        assert_eq!(model.doc().blocks[0].len(), byte, "after {:?}", model.source());
    }
    model.replace(at(0, byte), at(0, byte), "x", None);
    assert_eq!(model.source(), "two words x");
}

#[test]
fn deleting_across_markup_keeps_it_balanced() {
    let mut model = Model::new("one **two three** four");
    model.replace(at(0, 7), at(0, 13), "", None);
    assert_eq!(shown(&model), ["one two four"]);
    let bold = model.doc().blocks[0].runs.iter().find(|r| r.style.bold).unwrap();
    assert_eq!(bold.text, "two");
}

#[test]
fn enter_splits_and_backspace_joins() {
    let mut model = Model::new("hello world");
    let selection = model.break_at(at(0, 6), at(0, 6), false);
    assert_eq!(selection.1, at(1, 0));
    assert_eq!(shown(&model), ["hello ", "world"]);
    let selection = model.replace(at(0, 6), at(1, 0), "", None);
    assert_eq!(selection.1, at(0, 6));
    assert_eq!(model.source(), "hello world");
}

#[test]
fn enter_twice_makes_an_empty_paragraph_you_can_type_in() {
    let mut model = Model::new("a");
    let one = model.break_at(at(0, 1), at(0, 1), false).1;
    assert_eq!(one, at(1, 0));
    let two = model.break_at(one, one, false).1;
    assert_eq!(two, at(2, 0));
    assert_eq!(shown(&model), ["a", "", ""]);
    model.replace(two, two, "b", None);
    assert_eq!(shown(&model), ["a", "", "b"]);
}

#[test]
fn enter_inside_bold_keeps_both_halves_bold() {
    let mut model = Model::new("**bold text**");
    let selection = model.break_at(at(0, 5), at(0, 5), false);
    assert_eq!(selection.1, at(1, 0));
    assert_eq!(shown(&model), ["bold ", "text"]);
    assert!(model.doc().blocks[1].runs[0].style.bold);
}

#[test]
fn lists_continue_and_end() {
    let mut model = Model::new("- one");
    let next = model.break_at(at(0, 3), at(0, 3), false).1;
    assert_eq!(model.source(), "- one\n- ");
    assert_eq!(next, at(1, 0));
    assert_eq!(model.doc().blocks[1].marker, Some(Marker::Bullet));
    let typed = model.replace(next, next, "two", None).1;
    assert_eq!(model.source(), "- one\n- two");
    let next = model.break_at(typed, typed, false).1;
    // Enter again, on the empty item, leaves the list.
    let out = model.break_at(next, next, false).1;
    assert_eq!(model.doc().blocks[out.block].marker, None);
    assert_eq!(model.doc().blocks[0].marker, Some(Marker::Bullet));
}

#[test]
fn numbered_lists_count() {
    let mut model = Model::new("1. one");
    model.break_at(at(0, 3), at(0, 3), false);
    assert_eq!(model.source(), "1. one\n2. ");
}

#[test]
fn backspace_at_the_start_of_a_heading_or_item_takes_that_away_first() {
    let mut model = Model::new("x\n\n# head");
    model.replace(at(0, 1), at(1, 0), "", None);
    assert_eq!(model.source(), "x\n\nhead");
    let mut model = Model::new("x\n\n- item");
    model.replace(at(0, 1), at(1, 0), "", None);
    assert_eq!(model.source(), "x\n\nitem");
    assert_eq!(model.doc().blocks[1].marker, None);
}

#[test]
fn formatting_rewrites_only_its_paragraph() {
    let source = "*odd*   spacing   here\n\nplain text\n\n__other__ kept\n";
    let mut model = Model::new(source);
    model.format(at(1, 0), at(1, 5), &Attr::Bold);
    assert_eq!(model.source(), "*odd*   spacing   here\n\n**plain** text\n\n__other__ kept\n");
    model.format(at(1, 0), at(1, 5), &Attr::Bold);
    assert_eq!(model.source(), "*odd*   spacing   here\n\nplain text\n\n__other__ kept\n");
}

#[test]
fn format_then_undo_restores_the_exact_bytes() {
    let source = "*odd*   spacing\n\n__bold__ and _em_ here\n";
    let mut model = Model::new(source);
    model.format(at(1, 2), at(1, 9), &Attr::Italic);
    assert_ne!(model.source(), source);
    model.undo();
    assert_eq!(model.source(), source);
    model.redo();
    assert_ne!(model.source(), source);
}

#[test]
fn every_attribute_survives_writing_and_reading() {
    let attrs = [
        Attr::Bold,
        Attr::Italic,
        Attr::Underline,
        Attr::Strike,
        Attr::Font("TeX Gyre Heros".into()),
        Attr::Size(18),
    ];
    for attr in &attrs {
        let mut model = Model::new("one two three");
        model.format(at(0, 4), at(0, 7), attr);
        let block = &model.doc().blocks[0];
        assert_eq!(block.text(), "one two three", "{}", model.source());
        let run = block.runs.iter().find(|r| r.text == "two").unwrap_or_else(|| panic!("{}", model.source()));
        assert!(attr.is_on(&run.style), "{}", model.source());
    }
}

#[test]
fn formatting_stacks_and_overlaps() {
    let mut model = Model::new("one two three four");
    model.format(at(0, 0), at(0, 7), &Attr::Bold);
    model.format(at(0, 4), at(0, 13), &Attr::Italic);
    model.format(at(0, 8), at(0, 18), &Attr::Underline);
    let block = &model.doc().blocks[0];
    assert_eq!(block.text(), "one two three four", "{}", model.source());
    let of = |word: &str| block.runs.iter().find(|r| r.text.contains(word)).map(|r| r.style.clone()).unwrap();
    assert!(of("one").bold && !of("one").italic);
    assert!(of("two").bold && of("two").italic, "{}", model.source());
    assert!(of("three").italic && of("three").underline, "{}", model.source());
    assert!(of("four").underline && !of("four").italic, "{}", model.source());
}

#[test]
fn emphasis_cant_touch_a_space_so_those_stay_outside() {
    let mut model = Model::new("one two three");
    model.format(at(0, 3), at(0, 8), &Attr::Bold);
    assert_eq!(model.source(), "one **two** three");
}

#[test]
fn emphasis_next_to_punctuation_still_reads_back() {
    for source in ["a(b)c", "x.y", "(word)", "don't", "\"quoted\"", "a*b"] {
        let mut model = Model::new(source);
        let len = source.len();
        // The middle of it, then all of it.
        model.format(at(0, 1), at(0, len - 1), &Attr::Bold);
        let block = &model.doc().blocks[0];
        assert_eq!(block.text(), source, "wrote {}", model.source());
        assert!(block.runs.iter().any(|r| r.style.bold), "wrote {}", model.source());
    }
}

#[test]
fn levels_and_lists_change_what_marks_a_paragraph() {
    let mut model = Model::new("title\n\nbody");
    model.set_level(at(0, 0), at(0, 0), Level::Heading(2));
    assert_eq!(model.source(), "## title\n\nbody");
    model.set_level(at(0, 0), at(0, 0), Level::Body);
    assert_eq!(model.source(), "title\n\nbody");
    model.toggle_list(at(0, 0), at(1, 0), false);
    assert_eq!(model.source(), "- title\n\n- body");
    model.toggle_list(at(0, 0), at(1, 0), false);
    assert_eq!(model.source(), "title\n\nbody");
    model.toggle_list(at(0, 0), at(1, 0), true);
    assert_eq!(model.source(), "1. title\n\n2. body");
}

#[test]
fn alignment_writes_and_removes_fences() {
    let mut model = Model::new("a\n\nb\n\nc\n");
    model.set_alignment(at(1, 0), at(1, 0), Alignment::Center);
    assert_eq!(model.source(), "a\n\n::: {align=center}\nb\n:::\n\nc\n");
    assert_eq!(model.doc().blocks[1].align, Alignment::Center);
    assert_eq!(model.doc().blocks.len(), 3);
    model.set_alignment(at(1, 0), at(1, 0), Alignment::Right);
    assert_eq!(model.source(), "a\n\n::: {align=right}\nb\n:::\n\nc\n");
    model.set_alignment(at(1, 0), at(1, 0), Alignment::Left);
    assert_eq!(model.source(), "a\n\nb\n\nc\n");
}

#[test]
fn realigning_part_of_a_div_splits_it() {
    let mut model = Model::new("::: {align=center}\na\n\nb\n:::\n");
    model.set_alignment(at(1, 0), at(1, 0), Alignment::Left);
    let found: Vec<_> = model.doc().blocks.iter().map(|b| (b.text(), b.align)).collect();
    assert_eq!(found, [("a".to_string(), Alignment::Center), ("b".to_string(), Alignment::Left)], "{}", model.source());
}

#[test]
fn margins_go_in_the_metadata_block() {
    let mut model = Model::new("Text\n");
    let s = (at(0, 0), at(0, 0));
    model.set_margins(1250, 750, s);
    let page = model.doc().front.as_ref().unwrap().page;
    assert_eq!((page.left, page.right), (1250, 750));
    assert_eq!(shown(&model), ["Text"]);
    model.set_margins(1000, 1000, s);
    let page = model.doc().front.as_ref().unwrap().page;
    assert_eq!((page.left, page.right), (1000, 1000));
    model.set_default_font("TeX Gyre Heros", 11, s);
    assert_eq!(model.doc().front.as_ref().unwrap().font, Some(("TeX Gyre Heros".into(), 11)));
    assert_eq!(shown(&model), ["Text"]);
}

#[test]
fn a_new_footnote_is_there_to_type_in() {
    let mut model = Model::new("words");
    let selection = model.insert_footnote(at(0, 5));
    assert_eq!(model.source(), "words[^1]\n\n[^1]: ");
    assert_eq!(selection.1.block, 1);
    assert_eq!(model.doc().blocks[1].footnote, Some(1));
    let typed = model.replace(selection.1, selection.1, "a note", None);
    assert_eq!(model.source(), "words[^1]\n\n[^1]: a note");
    assert_eq!(shown(&model), ["words¹", "a note"]);
    assert_eq!(typed.1, at(1, 6));
    // After the first mention, so it's the second note.
    let second = model.insert_footnote(at(0, 7));
    assert_eq!(second.1.block, 2);
    assert_eq!(model.doc().blocks[2].footnote, Some(2));
}

#[test]
fn a_picture_inside_text_gets_its_own_line() {
    let doc = parse("before ![a](a.png) after\n");
    let texts: Vec<_> = doc.blocks.iter().map(|b| (b.text(), matches!(b.kind, Kind::Picture { .. }))).collect();
    assert_eq!(
        texts,
        [
            ("before ".to_string(), false),
            (String::new(), true),
            (" after".to_string(), false)
        ]
    );
}

#[test]
fn deleting_a_picture_takes_its_blank_line() {
    let mut model = Model::new("a\n\n![p](p.png)\n\nb\n");
    model.replace(at(1, 0), at(1, 1), "", None);
    assert_eq!(model.source(), "a\n\nb\n");
}

#[test]
fn places_and_bytes_agree() {
    let source = "# Head\n\none **two** three\nnext\n\n- item\n\n```\ncode\n```\n\n[^1]: note\n";
    let model = Model::new(source);
    for (index, block) in model.doc().blocks.iter().enumerate() {
        let text = block.text();
        for byte in (0..=text.len()).filter(|b| text.is_char_boundary(*b)) {
            let offset = to_source(block, byte);
            let place = model.place_of(offset);
            assert_eq!(place.block, index, "{text:?} at {byte}");
            // Between runs there's more than one byte of the file, and any is the same place.
            assert!(place.byte <= byte + 1 && byte <= place.byte + 1, "{text:?} at {byte} came back {}", place.byte);
        }
    }
}

#[test]
fn a_selection_copies_as_markdown() {
    let model = Model::new("one **two** three");
    assert_eq!(model.markdown_of(at(0, 4), at(0, 13)), "**two** three");
}

#[test]
fn undo_takes_a_typed_word_at_a_time() {
    let mut model = Model::new("");
    for (byte, c) in "one two".chars().enumerate() {
        model.replace(at(0, byte), at(0, byte), &c.to_string(), None);
    }
    model.undo();
    assert_eq!(model.source(), "one ");
    model.undo();
    assert_eq!(model.source(), "");
    model.redo();
    assert_eq!(model.source(), "one ");
}

#[test]
fn random_edits_cant_break_it() {
    let mut seed = 0x2545_f491_4f6c_dd1du64;
    let mut next = move |limit: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed as usize % limit.max(1)
    };
    let pieces = [
        "a", " ", "word", "*", "**", "_", "`", "[", "]", "{", "}", "(", ")", "#", "- ", "1. ", "> ", "\\", "&", "é", "日本", "---",
        "```", "[^1]", "![", ":::", "|",
    ];
    for round in 0..40 {
        let mut model = Model::new(["", "# t\n\none **two**\n\n- a\n- b\n", "x[^1]\n\n[^1]: n\n", "---\nfont: A 12\n---\n\n::: {align=right}\nq\n:::\n"][round % 4]);
        for _ in 0..200 {
            let blocks = model.doc().blocks.len();
            let place = |model: &Model, next: &mut dyn FnMut(usize) -> usize| {
                let block = next(blocks);
                let len = model.doc().blocks[block].len();
                let text = model.doc().blocks[block].text();
                let mut byte = next(len + 1);
                while !text.is_empty() && !text.is_char_boundary(byte) {
                    byte -= 1;
                }
                Place { block, byte: byte.min(len) }
            };
            let a = place(&model, &mut next);
            let b = place(&model, &mut next);
            let (from, to) = (a.min(b), a.max(b));
            match next(9) {
                0..=3 => {
                    model.replace(a, a, pieces[next(pieces.len())], None);
                }
                4 => {
                    model.replace(from, to, "", None);
                }
                5 => {
                    model.break_at(a, a, next(4) == 0);
                }
                6 => {
                    let attrs = [Attr::Bold, Attr::Italic, Attr::Underline, Attr::Size(14)];
                    model.format(from, to, &attrs[next(attrs.len())]);
                }
                7 => {
                    model.undo();
                }
                _ => {
                    model.redo();
                }
            }
            // Whatever it is now, it reads, and every place in it maps to a byte of it.
            let source = model.source().to_string();
            for block in &model.doc().blocks {
                assert!(block.source.end <= source.len());
                for byte in [0, block.len()] {
                    assert!(to_source(block, byte) <= source.len());
                }
            }
        }
    }
}

#[test]
fn lengths_are_the_f32_product_cut_to_mils() {
    assert_eq!(Length::parse("0.7in"), Some(Length::Mils(700)));
    assert_eq!(Length::parse("2.54cm"), Some(Length::Mils(999)));
    assert_eq!(Length::parse("0in"), Some(Length::Mils(0)));
    assert_eq!(Length::parse("-0in"), Some(Length::Mils(0)));
    let units = [("in", 1000.0f32), ("cm", 393.7), ("mm", 39.37), ("pt", 1000.0 / 72.0), ("px", 1000.0 / 96.0)];
    for (unit, per_inch) in units {
        for thousandths in (0..1_000_000).step_by(7) {
            let number = format!("{}.{:03}", thousandths / 1000, thousandths % 1000);
            let cut = (number.parse::<f32>().unwrap() * per_inch) as u32;
            assert_eq!(Length::parse(&format!("{number}{unit}")), Some(Length::Mils(cut)), "{number}{unit}");
        }
    }
}
