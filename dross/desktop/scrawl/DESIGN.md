# Scrawl

A word processor for one person, on Oscar. It edits Markdown files and looks like a word processor while doing it.

## Decisions

| Question | Decision |
|---|---|
| File format | Markdown with Pandoc's attribute syntax |
| Pages | One continuous page with paper edges, margin guides and page-break lines |
| Printing, PDF | Not now. Page settings are still kept in the file |
| Markdown view | A split pane below the page, editable, showing the file's real text, on the terminal's colors |
| Tables | Later. A table in a file shows as its source and survives saving |
| Footnotes | At the end of the document |
| Saving | Atomic save, autosave to a sidecar file, one backup of the last save |
| Document fonts | TeX Gyre Termes (Times-like), TeX Gyre Heros (Helvetica-like), IBM Plex Mono |

## File format

```markdown
---
font: TeX Gyre Termes 12
page: { size: letter, margins: 1in }
---

# Heading

Plain **bold**, *italic*, [underlined]{.underline},
and [another font]{font="TeX Gyre Heros" size=14}. A note.[^1]

![Can](letter.assets/can.png){width=1in}

::: {align=center}
Centered text
:::

[^1]: The note.
```

- The base is CommonMark with footnotes and strikethrough, from the vendored `pulldown-cmark`.
- From Pandoc: bracketed spans, image attributes, fenced divs and the metadata block. `src/doc.rs` handles these on top
  of the parser: fence and metadata lines are blanked out before parsing, keeping every offset, and spans are found among
  the parsed runs. Pandoc parses all of it. `font`, `size` and `align` are our own keys, so Pandoc keeps them and doesn't
  apply them.
- The metadata block's `font` and `page` lines are read and written. Other lines are kept.
- Pictures are copied into `NAME.assets/` beside the file and linked relatively. A picture inside a paragraph draws on a
  line of its own: nothing wraps around pictures.
- A font the system doesn't have draws in the default font. Its name stays in the file.
- Blank lines beyond the one between paragraphs are empty paragraphs, two lines each, since pressing Enter twice means one.
- Left out because Markdown has nowhere good to put them: tab stops, per-paragraph indents, line spacing, columns and
  text wrapped around images. The ruler sets the document's margins only.

## Editing model

The file's text is the document. There is no separate tree that gets written out on save.

- **One buffer.** `src/model.rs` holds one UTF-8 string with one undo history. The page and the Markdown pane are two
  views of it.
- **Parse, then draw.** `src/doc.rs` turns the text into blocks of styled runs, each mapped back to its source bytes, and
  everything that isn't in a run is markup. The pane dims exactly that.
- **Typing changes bytes.** Text goes in at the mapped byte, between runs after the left one, so that it takes on the style
  before it. The result is parsed, and if the paragraph no longer shows what it should, because `*` or `1. ` meant something
  after all, the paragraph is written out again with what it needs escaped. So the file stays clean, and what's typed always
  shows as typed.
- **Formatting rewrites only what it touches.** Bold across a selection changes the runs of those paragraphs and writes
  those paragraphs back in canonical form. Other text keeps its exact bytes, so a hand-edited file stays as written. If
  CommonMark's rules about what may touch a `*` would misread the result, it uses span attributes (`{.bold}`) for that one.
- **Anything unrecognized stays.** Raw HTML, tables and unknown attributes show as source text and are saved unchanged.
- **Cost.** A keystroke reparses the document and reshapes only the blocks that changed, keeping the layouts of the rest.

## The window

Top to bottom, in Oscar's theme: menu bar with Alt access letters; toolbar; formatting row; ruler with draggable margins;
page; optional Markdown pane; status bar with sunken cells for page, line and words, and what just happened at its far
end. A selection also shows its word count. The toolbar's buttons say what they are when the pointer rests on them. Shortcuts are
Cmd-based like the rest of Oscar. Alt plus a letter opens a menu, and the arrow keys and letters work it from there.

The default window is 800x600.

A page is 84 logical pixels to the inch, so letter paper fits an 800-pixel window with its scrollbar and twelve-point text
comes out at fourteen pixels.

## Features

- **Choosing files:** Open, Save As and Insert Picture show the document's folder in a window: folders first, hidden files left
  out, and for pictures only PNG and JPEG. A double-click goes into a folder or takes a file, and a name can be typed. Save As
  starts with the name selected without its extension, keeps the name when moving between folders, and asks before replacing a
  file shown in the list. Open asks about unsaved changes once a file's chosen.
- **Word count:** visible text by the segmenter's word boundaries, never markup. Tools > Word Count opens a window of its
  own with the document's pages, paragraphs, words and characters, and the words selected, which follow the document.
- **Spelling:** `data/en-words.txt`, passed as a read-only `file/en-words.txt`, searched where it lies, plus the user's own
  words in `.scrawl-words` in the program's directory. It checks visible text in paragraphs and headings, skipping code and
  links. Suggestions come from single edits, swapped letters first, then a scan for two edits. English only. Without the
  file, nothing is marked. Tools > Spelling opens a window that goes through the document from its start, selecting each word
  on the page, with a replacement to edit, suggestions, and Skip Once, Skip Always and Add. If the page was edited under the
  word it's asking about, it doesn't replace anything, and moves on from there.
- **Autosave:** five seconds after the last change, to `.NAME.autosave`, never the real file. A save or a clean close
  removes it. If it exists at open and differs, the program asks whether to restore it, as an edit that can be undone.
- **Save:** temp file, sync, rename, sync, as Notepad does. The last-saved text goes to `.NAME.bak` the same way first.

The tool windows are children of the page, from `Ui::open_child`. File windows are modal to it. Word count and spelling stay
above it and leave it working: word count opens over the page, and spelling beside it if there's room, as it's about the words
there. The app opens each for the driver, which holds it and waits on it with the page's. Only one tool window is open at a time.
Questions, such as unsaved changes and restoring an autosave, are `Alert`s.

- **Research notes:** View > Research Notes opens a panel on the right of the page and the Markdown pane. It scrolls, and
  the bar between it and the page drags. The user writes what the draft is about in its brief and presses Research; the
  document, its digest and the brief go to the driver as a `research::Ask`, and nothing is rewritten. What comes back
  is a list of grammar and clarity notes, facts with their sources, and placeholders still to fill. Applying a note is
  the user's explicit act, and only the note's own anchor changes: the exact text quoted from the file, with the words
  around it, must still be there exactly once. A reply for another snapshot is refused as stale, and a note whose
  anchor is gone or no longer unique applies nothing. Everything else in the file keeps its bytes. Notes and the brief
  are kept in `.NAME.scrawl-notes` beside the document, with the digest they go with: never the document itself, and
  never a credential.
  Research is optional and needs a backend. Scrawl's own state holds only what the driver passes with
  `Scrawl::set_research_config`: endpoint, machine, project, brief, harness, model and effort, never a key. The driver
  implements `Files::research_start` and `Files::research_poll`; a driver without them says research isn't available and
  the panel says where its `webb3.json` goes (macOS `~/Library/Application Support/Scrawl`, Windows
  `%APPDATA%\Scrawl`; endpoint, machine, project and device_key, then restart Scrawl). `src/research.rs` is the whole
  interface, with no platform or transport in it.

## What it added to the toolkit

`ui/`: `RichEditor` (styled text in blocks that the user edits, with an optional sheet of paper), `Select`, `Split`,
`Ruler`, `ToolButton` with `Icon`, `Separator`, tooltips, `FileDialog`, double clicks on `List`, rules on `Row` and `Column`, access letters and keyboard use in `MenuBar`,
`open_context_menu`. `text/`: fonts and sizes in `Span`, a caret API on `RichLayout`, `TextLayout::rects`, `clean::words`.
`core/`: `Input::SecondaryPress`, for the mouse's other button, from usbd through windowd to `InputEvent::SecondaryPress`;
`Message::Connect`, which gives a program another connection to the window server, for another window.
`image/`: PNG and JPEG decoding, moved out of webb3 and shared.

## Limits

- 512 KiB per file. Undo keeps up to 1024 steps and 4 MiB.
- With no room for another window, Scrawl says so, or for files asks for a path in the foot of its window.
- Save As only asks before replacing a file in the folder shown, so a typed path into another folder replaces without asking.
- Save As doesn't move a document's pictures. Their links are relative, so a document saved to another directory loses them
  until they're copied.
- Paper size is set in the file; there's no dialog for it.
- Alt letters could clash with keyboard layouts that use Alt as a level key, which `TOOLKIT.md` reserves it for. The US
  layout is fine.
- Keystroke latency on the Mac Pro isn't measured yet.

## Verifying

```sh
cargo test -p oscar-scrawl        # the format, including random edits, and the window on a pretend disk
ui-native/test-qemu.py --scrawl   # types, formats, uses the menus and saves, on dross in QEMU
```

## Data

`data/en-words.txt` is SCOWL 2020.12.07 (`data/en-words-COPYRIGHT.txt`), sizes 10 to 70 of the English and American word,
capitalized word and contraction lists, plus the hacker list and the first level of variants, lowercased, unique and sorted
by bytes. Its 153,070 words take 1.5 MiB.
