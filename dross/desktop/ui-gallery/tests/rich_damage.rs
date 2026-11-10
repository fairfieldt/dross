mod harness;
use oscar_intl::Intl;
use oscar_ui::{Headless, Ui, UiOptions, widgets::{Place, RichBlock, RichContent, RichEditor, Sheet}};
use oscar_ui_gallery::m;

#[test]
fn changed_block_damage_matches_full_redraw_including_overhangs_and_reflow() {
    for scale in [1, 2] {
        let mut ui = Ui::open(Headless::default(), UiOptions {
            width: 600, height: 500, scale, text: harness::text(), intl: Intl::new(&["en"]),
        }).unwrap();
        let id = ui.add(ui.root(), RichEditor::new(m::notes()).sheet(Sheet {
            width: 250, height: 220, left: 12, right: 12, top: 12, bottom: 12,
        }));
        let blocks = |first: &str| vec![RichBlock::text(first, 16), RichBlock::text("unchanged lower paragraph", 16)];
        ui.update(id, |editor, _| editor.set_blocks(blocks("e\u{301} אבג مرحبا")));
        ui.focus(id);
        ui.frame().unwrap();
        let check = |ui: &mut Ui<Headless>| {
            ui.frame().unwrap();
            let partial = ui.backend().pixels.clone();
            ui.update(id, |_, _| {});
            ui.frame().unwrap();
            assert_eq!(partial, ui.backend().pixels, "scale {scale}");
        };
        for first in ["e\u{301} אבג مرحبا x", "e\u{301} אבג مرحبا", "word word word word word word word word word", "short"] {
            ui.update_in_place(id, |editor, cx| {
                editor.replace_blocks(cx, blocks(first));
                editor.select_in_place(cx, Place { block: 0, byte: first.len() }, Place { block: 0, byte: first.len() });
            });
            check(&mut ui);
        }
        ui.update_in_place(id, |editor, cx| editor.select_in_place(cx, Place { block: 0, byte: 0 }, Place { block: 1, byte: 8 }));
        check(&mut ui);
        ui.update_in_place(id, |editor, cx| editor.replace_blocks(cx, vec![RichBlock::text("selection replaced", 30)]));
        check(&mut ui);
        ui.update_in_place(id, |editor, cx| editor.replace_blocks(cx, vec![RichBlock::text("", 30)]));
        check(&mut ui);
        for name in ["caption", "changed caption"] {
            let mut block = RichBlock::text("", 16);
            block.content = RichContent::Picture { picture: None, width: 40, height: 8, name: name.into() };
            ui.update_in_place(id, |editor, cx| editor.replace_blocks(cx, vec![block]));
            check(&mut ui);
        }
    }
}
