#!/usr/bin/env python3
"""Makes the cases in corpus.txt by asking real Vim: random keys on sample text, and the buffer, cursor and registers that result.

    python3 six/tests/oracle/generate.py --cases 4000 --seed 1          writes corpus.txt
    python3 six/tests/oracle/generate.py --cases 500 --seed 7 --print   prints cases instead, to compare by hand
    python3 six/tests/oracle/generate.py --check                        runs corpus.txt again through Vim and says what changed
    python3 six/tests/oracle/generate.py --bindings                     writes bindings.txt, a case for each binding listed below

`cargo test -p oscar-six --test oracle` then runs the corpus through Six, with no Vim needed. Vim runs as
`vim -u NONE -i NONE -N -es`, so that it reads no one's registers from a viminfo file, and keys go through feedkeys(keys, 'tx') so that they count as typed, which decides where undo steps end.
Commands that depend on the window's height, or on what Six does differently on purpose, aren't generated: see six/README.md. Among those
are `` `. ``, `g;` and `g,`, as keys that arrive together are inserted together and put that mark at the start of the run, which typing doesn't.
"""
import argparse, concurrent.futures, json, os, random, re, shutil, subprocess, sys, tempfile
from pathlib import Path

here = Path(__file__).resolve().parent
VIM = shutil.which('vim') or '/usr/bin/vim'
REGISTERS = '"0123456789abcz-./'

TEXTS = [
    'one two three four five\nsix seven  eight nine\n\nten eleven\n   twelve thirteen\nfourteen\n',
    'fn main() {\n    let x = foo(a, b[1], "str(ing");\n    if x > 0 { bar(x); }\n    // done (really)\n}\n\nstruct S<T> { a: T }\n',
    'The quick brown fox. Jumps over! The lazy dog? Yes.\n\nA new paragraph here.  With two spaces. And more\ntext on the next line.\n\n\nLast one\n',
    '\tint a = 1;\n\tint b = 0x1f;\n\t\tif (a == -5) { return "x\\"y"; }\n  mixed\tindent\n\n#define FOO(x) (x + 1)\n',
    'a\nb\nc\nd\ne\nf\ng\n',
    '\n\n\n',
    '<html><body class="x">\n  <p>hello <b>big</b> world</p>\n  <br/>\n</body></html>\n',
    'café naïve 日本語 text\nüber étude x\nplain ascii line\nΔελτα αβγ end\n',
    'x = "hello world" + \'single\' + `tick`\nsay "a" and "b" here\n()[]{}\n((a)(b))\n[[c]]\n{{d}}\n',
    'alpha_beta gamma-delta epsilon.zeta\nfoo.bar(baz)->qux;\n123 45 0x7f -6 0b101\n',
]

SETTINGS = [[], [], [], ['sw=4', 'et'], ['sw=4', 'ts=4'], ['ai'], ['ai', 'sw=2', 'et'], ['ic'], ['ic', 'scs'], ['nows'], ['sts=4', 'sw=4', 'et'], ['sr', 'sw=4']]


def choice(rng, *items):
    return items[rng.randrange(len(items))]


def count(rng, chance=0.25):
    return str(rng.randrange(1, 5)) if rng.random() < chance else ''


def word(rng):
    return choice(rng, 'foo', 'x', 'bar baz', 'a(b)', '  ', 'tab\t', 'Z', '123', 'café', '日本', 'end.')


def register(rng, chance=0.15):
    return '"' + choice(rng, 'a', 'b', 'c', 'z', 'A', '_', '1', '2', '-') if rng.random() < chance else ''


def find_target(rng):
    return choice(rng, 'a', 'e', 'o', ' ', '(', ')', '"', '.', 'x', 't', ',')


def motion(rng):
    roll = rng.random()
    if roll < 0.45:
        return choice(rng, 'h', 'l', 'j', 'k', 'w', 'b', 'e', 'W', 'B', 'E', 'ge', 'gE', '0', '^', '$', 'g_', '<Left>', '<Right>', '<Up>', '<Down>', '<Space>', '<BS>', '<CR>', '+', '-', '_')
    if roll < 0.60:
        return choice(rng, 'f', 'F', 't', 'T') + find_target(rng)
    if roll < 0.66:
        return choice(rng, ';', ',')
    if roll < 0.76:
        return choice(rng, 'G', 'gg', '{', '}', '(', ')', '%', '|', '[(', '])', '[{', ']}')
    if roll < 0.82:
        return choice(rng, 'n', 'N', '*', '#', 'g*', 'g#')
    if roll < 0.88:
        return choice(rng, '/', '?') + choice(rng, 'e', 'on', 'x', 'the', 'a.c', 'foo', 'o\\+', '\\<t', '(', '[ab]', 'e$', '^t', '\\d\\+', 'a\\|e', 'o/e', 'e/+1', 'e/-1', 'n/s+1', 't/b-1') + '<CR>'
    if roll < 0.94:
        return choice(rng, "'", '`') + choice(rng, 'a', 'b', '[', ']', '<', '>', "'", '`', '^')
    return choice(rng, 'go', '5go', '50%', '2|', '4|', '5G', '2gg')


def text_object(rng):
    return choice(rng, 'i', 'a') + choice(rng, 'w', 'W', 's', 'p', '(', ')', 'b', '[', ']', '{', '}', 'B', '<', '>', '"', "'", '`', 't')


def operator(rng):
    return choice(rng, 'd', 'd', 'd', 'c', 'c', 'y', 'y', '>', '<', 'g~', 'gu', 'gU', 'g?')


def insert_text(rng):
    parts = []
    for _ in range(rng.randrange(1, 4)):
        roll = rng.random()
        if roll < 0.70:
            parts.append(word(rng))
        elif roll < 0.82:
            parts.append('<CR>')
        elif roll < 0.92:
            parts.append(choice(rng, '<BS>', '<C-w>', '<C-u>', '<Del>'))
        elif roll < 0.95:
            parts.append(choice(rng, '<C-t>', '<C-d>'))
        elif roll < 0.98:
            parts.append('<C-r>' + choice(rng, 'a', '"', '0', '-', '.'))
        else:
            parts.append(choice(rng, '<Left>', '<Right>', '<Up>', '<Down>', '<C-o>x', '<C-o>$', '<C-e>', '<C-y>'))
    return ''.join(parts)


def visual_command(rng):
    roll = rng.random()
    if roll < 0.35:
        return choice(rng, 'd', 'x', 'y', 'c' + insert_text(rng) + '<Esc>', 's' + word(rng) + '<Esc>', 'X', 'D', 'Y', 'S' + word(rng) + '<Esc>', 'C' + word(rng) + '<Esc>')
    if roll < 0.55:
        return choice(rng, '~', 'u', 'U', 'J', 'gJ', '>', '<', 'g?', 'r' + find_target(rng), 'o', 'O', 'gv', '<Esc>', 'p', 'P', '"ap', '<C-a>', '<C-x>', 'g<C-a>', 'g<C-x>')
    if roll < 0.65:
        return text_object(rng)
    if roll < 0.75:
        return choice(rng, 'I', 'A') + word(rng) + '<Esc>'
    # Backspace in Visual mode moves left in Vim on Linux and deletes in Vim on a Mac. Six goes left.
    return motion(rng).replace('<BS>', 'h')


def command(rng):
    roll = rng.random()
    if roll < 0.20:
        return count(rng) + motion(rng)
    if roll < 0.40:
        op = operator(rng)
        second = rng.random()
        target = motion(rng) if second < 0.55 else text_object(rng) if second < 0.80 else op[-1] if second < 0.97 else choice(rng, 'v', 'V', '<C-v>') + motion(rng)
        tail = insert_text(rng) + '<Esc>' if op == 'c' else ''
        return register(rng) + count(rng) + op + count(rng, 0.1) + target + tail
    if roll < 0.52:
        kind = choice(rng, 'i', 'a', 'I', 'A', 'o', 'O', 's', 'S', 'C', 'R', 'gi', 'gI')
        return count(rng, 0.1) + kind + insert_text(rng) + '<Esc>'
    if roll < 0.64:
        return register(rng) + count(rng) + choice(rng, 'x', 'X', 'D', 'Y', 'p', 'P', 'gp', 'gP', 'J', 'gJ', '~', 'r' + find_target(rng), 'yy', 'dd', 'cc' + word(rng) + '<Esc>')
    if roll < 0.72:
        return choice(rng, 'u', 'u', '<C-r>', '.', '.', 'g-', 'g+', '2u', '<C-a>', '<C-x>', '5<C-a>')
    if roll < 0.82:
        start = choice(rng, 'v', 'v', 'V', '<C-v>')
        return count(rng, 0.05) + start + ''.join(count(rng, 0.1) + visual_command(rng) for _ in range(rng.randrange(1, 4))) + '<Esc>'
    if roll < 0.86:
        return 'm' + choice(rng, 'a', 'b')
    if roll < 0.91:
        name = choice(rng, 'a', 'b')
        return 'q' + name + ''.join(command_simple(rng) for _ in range(rng.randrange(1, 3))) + 'q' + count(rng) + '@' + name
    if roll < 0.97:
        return ':' + ex_command(rng) + '<CR>'
    return choice(rng, '<C-o>', '<Tab>', '@@', '@:', '&', 'g&')


def command_simple(rng):
    return choice(rng, 'dw', 'x', 'j', 'w', 'ifoo<Esc>', 'A!<Esc>', 'yyp', '0', '$', 'J', 'p', '~', 'b', 'ddp', 'n', 'cwbar<Esc>')


def ex_command(rng):
    return choice(
        rng,
        's/o/0/', 's/o/0/g', '%s/e/E/g', 's/\\(a\\)\\(b\\)\\?/\\2\\1/', '%s/the/\\U&/', 's/$/!/', 's/^/> /', 's/ /\\r/', '1,2s/a/b/', '%s/\\<./\\u&/g',
        's//x/', 's', '&&', '~', '.,+1d', '2d', 'd', '$d', '1,2y', 'y a', '2,3j', 'j', 'j!', '>', '<', '2,3>', '1m$', '2m0', 'm1', '1t.', '2,3t$', 't0', 'pu', 'pu!', '2pu a',
        'g/o/d', 'g/a/s/a/A/', 'v/e/d', 'g/e/normal Ax', '%normal Ay', 'g/^$/d', '2', '$', '+1', '-1', 'noh', 'set sw=3', 'u', 'redo', 'ka', 'norm! dw', '1,3sort', '%sort!',
    )


# Text for BINDINGS, by name. Each is short enough to read when a case goes wrong.
B_TEXT = {
    'w': 'one two.three  four\n  five six\n\nseven eight\n',
    'p': 'First. Second one! Third?\n\nNext one here.\nmore\n\nlast\n',
    'b': 'fn f(a, b[1]) {\n    g(a) <x> {y}\n    "q r" \'s t\' `u v`\n}\n',
    'n': 'x 7 0x1f -3 foo\n8\n9\n',
    'c': 'word Word WORD\nanother word\nend\n',
    't': 'a\nb\nc\nd\ne\n',
    's': 'foo bar foo\nbaz foo\n\nbar\n',
    'h': '<a><b>text</b></a>\n',
    'u': 'café 日本語 x\nüber naïve\n',
    'i': '\tone\n  two\nthree\n',
    'l': 'aaaa bbbb cccc dddd eeee ffff gggg hhhh iiii jjjj kkkk llll mmmm nnnn oooo pppp qqqq rrrr ssss tttt uuuu vvvv\n  indented  twice spaced\n\nnext\n',
}

# Every Vim binding in six/README.md, with what to run it on. Marks and registers are set first where the binding needs them.
BINDINGS = [
    # Motions.
    *[('w', keys) for keys in ['h', 'lh', 'l', '2l', 'j', 'k', 'jk', '<Left>', 'l<Left>', '<Right>', '<Up>', 'j<Up>', '<Down>', '<Space>', 'l<BS>', 'w', 'W', 'b', 'wb', 'wwB', 'e', 'E', 'ge', 'wwge', 'wwgE', '$0', 'j^', '$', 'g_', '3|', 'fw', 'Fo', '$Fo', 'tw', 'lTo', 'fo;', 'fo;,', 'G', 'Ggg', '3G', '5go', '50%', '+', 'j-', 'j_', '<CR>', 'gj', 'jgk', 'lllg0', 'jg^', 'g$', 'gm', 'n', 'N']],
    *[('p', keys) for keys in ['{', '}', '}{', '(', ')', '))(']],
    *[('b', keys) for keys in ['[[', ']]', '[]', '][', 'f(%', '$%', 'jf(l[(', 'jf(])', 'jll[{', ']}', 'f(l])', 'jf<%']],
    # Searching.
    *[('s', keys) for keys in ['*', '#', 'g*', 'g#', '/bar<CR>', '?baz<CR>', '/foo<CR>n', '/foo<CR>N', '/foo/e<CR>', '/foo/e+1<CR>', '/foo/s+1<CR>', '/foo/b+1<CR>', '/foo/+1<CR>', '/foo<CR>', '/\\vb(a)r<CR>', '/\\Vbar<CR>', '/\\cBAR<CR>', '/\\<foo\\><CR>', '/o\\+<CR>', '/ba\\=r<CR>', '/o\\{2}<CR>', '/o\\{-1,}<CR>', '/\\(bar\\|baz\\)<CR>', '/\\%(bar\\)<CR>', '/^baz<CR>', '/foo$<CR>', '/foo\\zs bar<CR>', '/foo\\ze bar<CR>', '/\\d<CR>', '/\\s<CR>', '/\\S\\s<CR>', '/[fb]oo<CR>', '/[[:alpha:]]<CR>', '/\\n<CR>', '/\\%x62<CR>', '/\\_s<CR>']],
    # Operators, with motions, objects, doubled, and forced.
    *[('w', keys) for keys in ['dw', 'd2w', '2dw', 'dd', '2dd', 'd$', 'de', 'db', 'wdb', 'dfw', 'dtw', 'dj', 'dk', 'jdk', 'dG', 'dgg', 'cwx<Esc>', 'ccx<Esc>', 'cc<Esc>', 'yw', 'yy', 'y$', 'ywP', '>>', '<<', 'j<<', '>j', '<j', '==', 'j==', '=j', 'g~w', 'g~~', 'g~g~', 'guw', 'guu', 'gugu', 'gUw', 'gUU', 'gUgU', 'g?w', 'g??', 'g?g?', 'dvj', 'dve', 'dVw', 'd<C-v>j', 'yvj', 'gqq', 'gqj', 'gww', 'gwj']],
    # Text objects.
    *[('w', keys) for keys in ['diw', 'daw', 'wdiw', 'wdaw', 'diW', 'daW', 'd2aw', 'viw<Esc>x', 'vaw<Esc>x']],
    *[('p', keys) for keys in ['dis', 'das', 'dip', 'dap', 'jjdip', 'jjdap', 'vip<Esc>x', 'vap<Esc>x']],
    *[('b', keys) for keys in ['f(ldi(', 'f(lda(', 'f(ldib', 'f(ldab', 'f(ldi)', 'f[ldi[', 'f[lda[', 'f[ldi]', 'fadi{', 'fada{', 'jdiB', 'jdaB', 'jfydi}', 'jfxdi<', 'jfxda<', 'jfxdi>', 'jjf"ldi"', 'jjf"lda"', "jjf'ldi'", "jjf'lda'", 'jjf`ldi`', 'jjf`lda`', 'f(lvi(<Esc>x', 'f(lva(<Esc>x']],
    *[('h', keys) for keys in ['fxdit', 'fxdat', 'fxvit<Esc>x', 'fxvat<Esc>x']],
    # Starting and changing text.
    *[('w', keys) for keys in ['ix<Esc>', 'ax<Esc>', 'Ix<Esc>', 'Ax<Esc>', 'wix<Esc>jgix<Esc>', 'jgIx<Esc>', 'ox<Esc>', 'Ox<Esc>', 'Rxy<Esc>', '3ix<Esc>', '2ox<Esc>', 'x', '2x', '$X', 'wX', 'D', 'wD', 'Cx<Esc>', 'sx<Esc>', '2sx<Esc>', 'Sx<Esc>', 'Y', 'rx', '3rx', 'r<CR>', 'J', 'gJ', '3J', '~', '3~', 'yiwP', 'yiwp', 'yyp', 'yyP', 'yiwgp', 'yiwgP', 'yygp', 'yygP', 'yiw3p', 'xu', 'xu<C-r>', 'xxU', 'xxUU', 'xxg-', 'xxg-g+', 'x.', '2x.', 'dw.', 'ix<Esc>.', 'cwx<Esc>w.', 'qaxq@a', 'qaxq@a@@', 'qaxq2@a', ':s/o/0/<CR>j@:', 'qaxqqAxq@a', 'majx`a', "wmajx'a", 'mAjx`A', 'v<Esc>', 'V<Esc>', '<C-v><Esc>', 'vl<Esc>lgvd', 'Vjdu<C-r>', 'Vj<Esc>ggjgvy', ]],
    *[('n', keys) for keys in ['<C-a>', '<C-x>', '5<C-a>', 'w<C-a>', 'ww<C-a>', 'www<C-x>', 'vj<C-a>', 'vj<C-x>', 'jVjg<C-a>', 'jVjg<C-x>', 'jVj2g<C-a>']],
    # Visual mode's own keys.
    *[('w', keys) for keys in ['vld', 'vlc' + 'x<Esc>', 'vly', 'vlx', 'vlX', 'vlD', 'vlC' + 'x<Esc>', 'vlS' + 'x<Esc>', 'vlY', 'vlR' + 'x<Esc>', 'vls' + 'x<Esc>', 'vlr-', 'vl~', 'vlu', 'vlU', 'vlJ', 'vjJ', 'vjgJ', 'vl>', 'vl<', 'vl=', 'vlg?', 'vlog', 'lvhod', 'vjoOd', '<C-v>jld', '<C-v>jlc' + 'x<Esc>', '<C-v>jly', '<C-v>jIx<Esc>', '<C-v>jAx<Esc>', '<C-v>j$Ax<Esc>', '<C-v>jrx', '<C-v>jloOd', '<C-v>j$d', '<C-v>jD', '<C-v>jC' + 'x<Esc>', '<C-v>jJ', '<C-v>jld' + 'p', 'yiwvp', 'yiwvP', 'Vjd', 'Vjy', 'Vjc' + 'x<Esc>', 'Vj>', 'Vj<', 'Vjgq', 'Vjgw', 'vlv', 'vlV<Esc>', 'Vv<Esc>', 'v<C-v><Esc>', 'vl"ay"ap']],
    # Repeating a substitution.
    *[('s', keys) for keys in [':s/foo/X/<CR>j&', ':s/foo/X/<CR>g&', ':%s/foo/X/<CR>u', ':s/foo/X/g<CR>', ':s/foo/X/<CR>:&<CR>', ':s/foo/X/<CR>:&&<CR>', ':s/foo/X/<CR>j/bar<CR>:~<CR>', ':s/\\(foo\\) \\(bar\\)/\\2 \\1/<CR>', ':s/foo/\\U&/<CR>', ':s/bar/x\\ty/<CR>', ':s/ /\\r/<CR>', ':s/foo/X/i<CR>', ':s/FOO/X/i<CR>', ':%s/foo/X/gI<CR>']],
    # Scroll keys that also move the cursor, on a text that fits. Jumps, changes, words and files.
    *[('w', keys) for keys in ['<C-g>', 'wjG<C-o>', 'wjG<C-o><C-o>', 'G<C-o><Tab>', 'jwyiw', "G''", 'G``', 'wv<Esc>G`<', 'wvl<Esc>G`>', 'wyiw$`[', 'wyiw$`]', 'x`^', 'x']],
    *[('b', keys) for keys in ['jfagd', 'jfagD']],
    # Insert mode.
    *[('w', keys) for keys in ['ix<BS>y<Esc>', 'Ax<Del><Esc>', 'x<Esc>', 'ione two<C-w>x<Esc>', 'ione two<C-u>x<Esc>', 'jix<C-t><Esc>', 'jix<C-d><Esc>', 'yiwi<C-r>"<Esc>', 'yiwi<C-r>0<Esc>', 'ix<C-o>$y<Esc>', 'i<C-v>065<Esc>', 'i<C-v>u00e9<Esc>', 'j<Esc>i<C-y><Esc>', 'i<C-e><Esc>', 'ix<Esc>i<C-a><Esc>', 'ix<Esc>o<C-@>', 'ix<Left>y<Esc>', 'ix<Right>y<Esc>', 'ix<Up>y<Esc>', 'ix<Down>y<Esc>', 'ix<Insert>y<Esc>', 'Rx<Insert>y<Esc>', 'Rxy<BS><BS><Esc>', 'Rxy<C-u><Esc>', 'Rx y<C-w><Esc>']],
    # Filling.
    *[('l', keys) for keys in ['gqq', 'gqj', 'gww', 'gwj', 'Vjgq', 'Vjgw', 'jgqq', 'gqG', 'gwG', 'ljgww', 'lllgww']],
    # Registers.
    *[('w', keys) for keys in ['"ayiw', '"ayiw"Ayw', '"ayiwj"ap', '"_dw', 'dd"1p', 'dddd"2p', 'dw"-P', 'x""p', 'yw"0P', ':s/o/0/<CR>":p', '/two<CR>"/P', 'ix<Esc>".p', '"_dd']],
    # Ex commands.
    *[('t', keys) for keys in [':2<CR>', ':$<CR>', ':2d<CR>', ':2,3d<CR>', ':%d<CR>', ':.d<CR>', ':$d<CR>', ':+1d<CR>', 'jj:-1d<CR>', 'jmaG:\'ad<CR>', ':/c/d<CR>', 'G:?b?d<CR>', ':2,3y<CR>Gp', ':2y a<CR>G"ap', ':1,2j<CR>', ':j<CR>', ':j!<CR>', ':2><CR>', ':2<<CR>', ':1,2><CR>', ':1m$<CR>', ':5m0<CR>', ':2m4<CR>', ':1t$<CR>', ':2co0<CR>', ':2t.<CR>', 'yy:pu<CR>', 'yy:pu!<CR>', 'yy:3pu<CR>', 'x:u<CR>', 'x:u<CR>:redo<CR>', ':g/b/d<CR>', ':v/b/d<CR>', ':g/[bc]/s/$/!/<CR>', ':g/b/normal Ax<CR>', ':%normal Ax<CR>', ':2,3normal Ax<CR>', ':normal x<CR>', ':2k a<CR>G`a', ':2ma a<CR>G`a', ':%sort!<CR>', ':%sort<CR>', ':noh<CR>', ':set sw=3<CR>>>', ':set et sw=2<CR>>>', ':set noet<CR>', ':set nu<CR>']],
    # Multi-byte text, by grapheme.
    *[('u', keys) for keys in ['w', 'e', 'b', '$', 'x', 'l', 'lllllx', '$x', 'ww', 'wx', 'j', 'jx', 'jlx', 'rx', 'fé', 'f日', 'wyw$p', 'g~~', 'guu', 'gUU', 'yy', '~', '<C-v>jld', 'vjd']],
    # Indented text.
    *[('i', keys) for keys in ['^', '_', '>>', '<<', 'jx', 'j>>', 'j<<', 'jj>>', 'ox<Esc>', 'jjI<Tab><Esc>', '$a<Tab>x<Esc>', 'j^i<BS><Esc>', ':%><CR>', ':%<<CR>', '=j', 'j=j']],
]
BINDINGS_SET = {'i': [['ai', 'sw=2', 'et']], 't': [[]]}


def keys_to_vim(keys):
    """Keys in our notation as the inside of a double-quoted Vim string."""
    out = ''
    for token in re.findall(r'<[A-Za-z-]+>|<C-.>|.', keys, re.S):
        if len(token) > 1 and re.fullmatch(r'<(Esc|CR|BS|Del|Insert|Left|Right|Up|Down|Home|End|Tab|Space|C-.)>', token):
            out += '\\' + token
        elif token == '"':
            out += '\\"'
        elif token == '\\':
            out += '\\\\'
        elif token == '\t':
            out += '\\t'
        else:
            out += token
    return out


SCRIPT = r'''set nocompatible backspace=indent,eol,start nowrap noswapfile viminfo= nomodeline nrformats=bin,hex nostartofline nojoinspaces
set startofline
{settings}
edit {path}
clearjumps
call cursor(1, 1)
call feedkeys("{keys}", 'tx')
let g:out = {{}}
let g:out.lines = getline(1, '$')
let g:out.cursor = [line('.'), col('.')]
let g:out.regs = {{}}
for g:r in split('{registers}', '\zs')
  let g:out.regs[g:r] = [getreg(g:r, 1, 1), getregtype(g:r)]
endfor
call writefile([json_encode(g:out)], '{output}')
qa!
'''


def run_vim(case):
    with tempfile.TemporaryDirectory() as folder:
        folder = Path(folder)
        path = folder / 'file.txt'
        path.write_bytes(case['text'].encode())
        output = folder / 'out.json'
        registers = REGISTERS.replace("'", "''")
        settings = '\n'.join(f'set {word}' for word in case['set'])
        script = folder / 'drive.vim'
        script.write_text(SCRIPT.format(settings=settings, path=path, keys=keys_to_vim(case['keys']), registers=registers, output=output))
        try:
            subprocess.run([VIM, '-u', 'NONE', '-i', 'NONE', '-N', '-es', '-S', str(script)], stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=20)
        except subprocess.TimeoutExpired:
            return None
        if not output.exists():
            return None
        try:
            result = json.loads(output.read_text())
        except ValueError:
            return None
    return {**case, **result}


def escape(text):
    out = ''
    for c in text:
        if c == '\\':
            out += '\\\\'
        elif c == '\n':
            out += '\\n'
        elif c == '\t':
            out += '\\t'
        elif ord(c) < 0x20 or ord(c) == 0x7f:
            out += f'\\x{ord(c):02x}'
        else:
            out += c
    return out


def write_case(number, case, stream):
    print(f'case {number}', file=stream)
    if case['set']:
        print('set ' + ' '.join(case['set']), file=stream)
    print('text ' + escape(case['text']), file=stream)
    print('keys ' + escape(case['keys']), file=stream)
    for line in case['lines']:
        print('line ' + escape(line), file=stream)
    print(f"cursor {case['cursor'][0]} {case['cursor'][1]}", file=stream)
    for name, (lines, kind) in case['regs'].items():
        # What's typed with an arrow or a Backspace in it is Vim's own key codes, which mean nothing outside it.
        if name == '.' and any('\ufffd' in line or any(ord(c) < 0x20 and c != '\t' for c in line) for line in lines):
            continue
        if lines and lines != ['']:
            print(f'reg {name} {escape(kind)} ' + escape('\n'.join(lines)), file=stream)
    print('end', file=stream)


def make_cases(count_wanted, seed):
    rng = random.Random(seed)
    cases = []
    for _ in range(count_wanted):
        keys = ''.join(command(rng) for _ in range(rng.randrange(1, 6)))
        cases.append({'text': rng.choice(TEXTS), 'set': rng.choice(SETTINGS), 'keys': keys})
    return cases


def read_corpus(path):
    cases = []
    case = None
    unescape = lambda text: re.sub(r'\\(x[0-9a-f]{2}|.)', lambda m: {'n': '\n', 't': '\t', '\\': '\\'}.get(m[1]) or chr(int(m[1][1:], 16)), text)
    for line in path.read_text().splitlines():
        word, _, rest = line.partition(' ')
        if word == 'case':
            case = {'set': [], 'lines': [], 'regs': {}}
        elif word == 'set':
            case['set'] = rest.split()
        elif word in ('text', 'keys'):
            case[word] = unescape(rest)
        elif word == 'line':
            case['lines'].append(unescape(rest))
        elif word == 'end':
            cases.append(case)
    return cases


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument('--cases', type=int, default=4000)
    parser.add_argument('--seed', type=int, default=1)
    parser.add_argument('--out', default=str(here / 'corpus.txt'))
    parser.add_argument('--check', action='store_true', help='run the corpus through Vim again, and say what differs')
    parser.add_argument('--print', action='store_true', dest='to_stdout', help='print the cases rather than writing the corpus')
    parser.add_argument('--bindings', action='store_true', help='write bindings.txt from the list above')
    args = parser.parse_args()
    if args.bindings:
        args.out = str(here / 'bindings.txt')
        cases = [{'text': B_TEXT[name], 'set': BINDINGS_SET.get(name, [[]])[0], 'keys': keys} for name, keys in BINDINGS]
    else:
        cases = read_corpus(Path(args.out)) if args.check else make_cases(args.cases, args.seed)
    with concurrent.futures.ThreadPoolExecutor(os.cpu_count()) as pool:
        results = list(pool.map(run_vim, cases))
    done = [result for result in results if result]
    print(f'{len(done)} of {len(cases)} cases ran', file=sys.stderr)
    if args.check:
        different = 0
        for wanted, result in zip(cases, results):
            if result and wanted['lines'] != result['lines']:
                different += 1
                print('differs:', wanted['keys'], file=sys.stderr)
        print(f'{different} differ', file=sys.stderr)
        sys.exit(1 if different else 0)
    stream = sys.stdout if args.to_stdout else open(args.out, 'w')
    for number, result in enumerate(done):
        write_case(number, result, stream)


if __name__ == '__main__':
    main()
