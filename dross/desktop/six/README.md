# Six

A code editor with Vim's keys, native to Oscar. It's a `no_std + alloc` program on `oscar-ui` and `oscar-text`, with no Linux
compatibility for itself. A small Linux helper, `six-run`, reaches `cargo`, `git` and `rust-analyzer`, which are Linux programs.

| Part | What it is |
|---|---|
| `src/vim/` | The editor: buffers, windows, modes, registers, marks, patterns, Ex commands. No toolkit in it |
| `src/buffer.rs` | A rope with an undo tree, marks, lexer states and the rules for a file's bytes |
| `src/view.rs` | `CodeEditor`, the control that shows a window, and `Ruler` |
| `src/lex/` | Line-at-a-time lexers: Rust, C, TOML, Markdown, Python, shell |
| `src/project.rs` | `.gitignore`, the finder's ranking, text search, the configuration file |
| `src/lsp.rs` | Diagnostics from a language server |
| `src/lib.rs` | The window: tabs, panes, menus, panel, file pane, status |
| `src/bin/oscar-six.rs` | The native program, with threads for the disk and for search |
| `../six-run/` | The Linux helper, and the messages it speaks |

Tool availability is profile-specific. x86 full images add compiler/Git/LSP
tools with `--six`; AArch64 `--profile 6t` includes real Git, while the regular
ARM desktop does not. The 6T builder also prepares
[on-disk Rust/Cargo/analyzer](../../aarch64/TOOLS.md); actual guest build/run and
Six diagnostic checks remain separate from packaging.
The RV64 `--six-tools` profile adds pinned Rust/Cargo, Git and rust-analyzer,
with RAM-backed programs and projects on the existing NVMe home filesystem. See
[RV64 tools](../../rv64/TOOLS.md) for its storage contract, commands and qualification. Repeated file
access uses fresh broker connections; see [current boundaries](../../STATUS.md).

## Keys

Ctrl is Vim's and Super is the desktop's.

| Keys | Do |
|---|---|
| Super-S, Super-Shift-S | Save, save as |
| Super-O, Super-T or Super-N, Super-W, Super-Q | Open, new tab, close tab, quit |
| Super-C, Super-X, Super-V | The system clipboard in any mode, as `"+` is. With nothing selected, the line |
| Super-Z, Super-Shift-Z | Undo and redo, the same tree as `u` and `Ctrl-R` |
| Super-F, Super-G | `/` and `n` |
| Super-P | Find a file |
| Super-Shift-F | Find in the project |
| Super-B | The file pane |
| Super-Shift-B | `:make` |
| `gt`, `gT`, Ctrl-PageDown, Ctrl-PageUp | Next and last tab |
| Ctrl-Tab | Out of the code view, to the next control |
| A pointer drag | Visual mode |

### Vim's keys

**Modes:** Normal, Insert, Replace, Visual by character, line and block, and the command line.

**Motions:** `h j k l` and the arrows, `w W b B e E ge gE`, `0 ^ $ g_ |`, `f F t T ; ,`, `G gg go N%`, `{ } ( )`, `[[ ]] [] ][`, `%`,
`[( [{ ]) ]}`, `+ - _` and Enter, `H M L`, `gj gk g0 g^ g$ gm`, `n N * # g* g#`, `/ ?` with offsets, marks by `'` and `` ` ``.

**Operators:** `d c y > < = g~ gu gU g? gq gw`, on any motion, a text object or doubled, with `v`, `V` or Ctrl-V between to force the
kind, and counts on either side.

**Text objects:** `iw aw iW aW is as ip ap`, `i( a( ib ab`, `i[ a[`, `i{ a{ iB aB`, `i< a<`, `i" a"`, `i' a'`, `` i` a` ``, `it at`.

**Commands:** `i a I A gi gI o O R`, `x X D C s S Y`, `r`, `J gJ`, `~`, `p P gp gP`, `u Ctrl-R U g- g+`, `.`, `q @ @@ @:`, `m`, `v V Ctrl-V gv`,
`Ctrl-A Ctrl-X`, in Visual mode `g Ctrl-A`, `g Ctrl-X`, `o O I A`, `& g&`, `zz zt zb z. z- z<CR>`, `Ctrl-E Ctrl-Y Ctrl-D Ctrl-U Ctrl-F Ctrl-B`,
`Ctrl-O Tab` for the jump list, `g; g,`, `Ctrl-G`, `gd gD`, `ZZ ZQ`, `Ctrl-^`, `Ctrl-W` with `s v w W p h j k l t b q c o n`.

**Insert mode:** Backspace, Delete, `Ctrl-W Ctrl-U Ctrl-T Ctrl-D`, `Ctrl-R` and a register, `Ctrl-O`, `Ctrl-V`, `Ctrl-E Ctrl-Y`, `Ctrl-A Ctrl-@`, the
arrows, Insert for Replace.

**Registers:** `a`-`z`, `A`-`Z` to add, `0`-`9`, `-`, `"`, `.`, `:`, `/`, `%`, `_`, `+` and `*`.

**Marks:** `a`-`z`, `A`-`Z` across files, `` ' ` [ ] < > . ^ " ``.

**Patterns:** `\v \m \M \V`, `\c \C`, `. * \+ \= \? \{n,m} \{-n,m}`, `\( \) \%( \|`, `^ $ \< \>`, `\zs \ze`, `\d \w \s \a \l \u \x \h \i \k \f \p` and
their capitals, `[...]` with classes, `\n \t \r \e`, `\_x`, `\%d123 \%x41 \%u20AC`.

**Ex:** `:w :wq :x :q :qa :wa :wqa :e :e! :enew :tabnew :tabe :tabn :tabp :tabfirst :tablast :tabclose :tabonly :sp :vs :new :vnew :close :only :bd :bn :bp :b
:set :noh :u :redo :s :& :&& :~ :g :v :d :y :j :> :< :m :t :co :pu :normal :k :ma :sort` and a line number, with ranges of `. $ % N 'm /pat/ ?pat? +N -N`.

**Six's own Ex:** `:Files` the finder, `:Tree` the file pane, `:grep` or `:Grep` a search of the project, `:cn` and `:cp` through what it or a build
found, `:make` and `:!` in the terminal under the code, `:cclose` to hide that, `:Git` the changed files, `:Problems` what the language server says.

## Options

`:set` knows `tabstop shiftwidth softtabstop expandtab autoindent shiftround ignorecase smartcase wrapscan hlsearch incsearch number relativenumber
startofline gdefault joinspaces tildeop scrolloff`, with their usual short names, and `makeprg`, `rundir` (where Linux programs run), `rootdir` (the Linux path of
the directory the program is given) and `lsp` (start `rust-analyzer` for Rust files).

On indite, Six is given `/src`, where code is, rather than the `/home` that Notepad and Scrawl get. `%source-root` in `oscar/boot-indite.conf` and `%source-path` in
`oscar/desktop-indite.conf` say where. A file outside that directory can't be opened from Six. `.config/six/config.toml`, under the directory it's given, sets the same names as `:set` at
each start:

```toml
tabstop = 2
expandtab = false
makeprg = "cargo test"
rundir = "/src/dross"
lsp = true
```

## With less than that

Six also runs with profiles that omit Linux tools. The RV64 editor-only profile has no Rust toolchain, Git or language server; the separate `--six-tools` profile supplies them. It opens, highlights, edits and saves, and what needs them says so in the
status row: `That program isn't installed here.`, `Git isn't available here.`, `rust-analyzer isn't available here.`, or with no helper at all, `Linux programs aren't available here.`
With no disk, it starts with an empty buffer and says `Files aren't available here.` when asked to open or save. `rv64/test-six.py` checks each of these under QEMU.

## What isn't supported

Vimscript, plugins and `:map`. `:s` with `c`, across line breaks, or with `\=`. Backreferences and lookaround in patterns: `\1`, `\@=` and the like, which the
regular expression engine doesn't have. `gq` fills to 79 columns, as there's no `textwidth`. `=` indents by how deep brackets go rather than by Vim's C indenter. `%`
doesn't pair `#if` with `#endif`. No folds, no `:terminal`, no wrapped lines, and there's one font size. From a language server only its diagnostics are used: no completion, hover or
go-to. A file over 256 KiB tells it what changed only when it's saved. `git`, `cargo` and `rust-analyzer` have to be on the Linux root's path, built for musl; `linux/selfhost/fetch.py` prepares the x86 tools and `aarch64/fetch_tools.py`
prepares the 6T tools. RV64 uses `rv64/fetch_tools.py` with the `rv64/build-desktop.py --six-tools` profile.

## Where it differs from Vim on purpose

`tests/oracle.rs` runs what real Vim answered (`tests/oracle/generate.py`), comparing the buffer, the cursor and the registers: `corpus.txt` is 3000 runs of random keys, and
`bindings.txt` has a case for each key above. Vim isn't needed to run it. What differs on purpose:

- **A character is a grapheme.** `x`, `l` and `h` go over a whole grapheme, where Vim goes over a base and its composing marks. They differ on a flag, a joined emoji or a
  Hangul sequence.
- **The `.` register is what went in**, where Vim's is the keys typed for it, Backspace and control keys among them.
- **A line ending is the file's.** Vim adds a missing last line ending by default. Six keeps a file as it found it, as it does CRLF.
- **Defaults.** Six starts with `number autoindent hlsearch incsearch ignorecase smartcase tabstop=4 shiftwidth=4 expandtab`. The corpus runs with Vim's defaults and with some of
  these.
- **Backspace in Visual mode** goes left, as Vim does on Linux. Vim on a Mac deletes the selection.
- **`` `. ``, `g;` and `g,` after typing** go by the last character typed. They aren't compared: Vim given many keys at once inserts them as one run, and marks that run's start.
- **Motions that depend on the window's height** aren't compared with Vim: `H M L`, Ctrl-D, Ctrl-U, Ctrl-F, Ctrl-B, Ctrl-E, Ctrl-Y, `zz zt zb`. They have tests of their own in `tests/keys.rs`.

`tests/oracle/known.txt` lists the corpus cases that still differ without meaning to: corners, none traced through Vim yet. One that starts to match has to come off that list.
