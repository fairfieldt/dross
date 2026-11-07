#!/usr/bin/env python3
"""Makes the cases in corpus.txt by asking real Vim: random keys on sample text, and the buffer, cursor and registers that result.

    python3 six/tests/oracle/generate.py --cases 4000 --seed 1          writes corpus.txt
    python3 six/tests/oracle/generate.py --cases 500 --seed 7 --print   prints cases instead, to compare by hand
    python3 six/tests/oracle/generate.py --check                        runs corpus.txt again through Vim and says what changed

`cargo test -p oscar-six --test oracle` then runs the corpus through Six, with no Vim needed. Vim runs as
`vim -u NONE -i NONE -N -es`, so that it reads no one's registers from a viminfo file, and keys go through feedkeys(keys, 'tx') so that they count as typed, which decides where undo steps end.
Commands that depend on the window's height, or on what Six does differently on purpose, aren't generated: see six/README.md.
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
        return choice(rng, "'", '`') + choice(rng, 'a', 'b', '[', ']', '<', '>', '.', "'", '`', '^')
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
    return motion(rng)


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
    return choice(rng, '<C-o>', '<Tab>', 'g;', 'g,', '@@', '@:', '&', 'g&')


def command_simple(rng):
    return choice(rng, 'dw', 'x', 'j', 'w', 'ifoo<Esc>', 'A!<Esc>', 'yyp', '0', '$', 'J', 'p', '~', 'b', 'ddp', 'n', 'cwbar<Esc>')


def ex_command(rng):
    return choice(
        rng,
        's/o/0/', 's/o/0/g', '%s/e/E/g', 's/\\(a\\)\\(b\\)\\?/\\2\\1/', '%s/the/\\U&/', 's/$/!/', 's/^/> /', 's/ /\\r/', '1,2s/a/b/', '%s/\\<./\\u&/g',
        's//x/', 's', '&&', '~', '.,+1d', '2d', 'd', '$d', '1,2y', 'y a', '2,3j', 'j', 'j!', '>', '<', '2,3>', '1m$', '2m0', 'm1', '1t.', '2,3t$', 't0', 'pu', 'pu!', '2pu a',
        'g/o/d', 'g/a/s/a/A/', 'v/e/d', 'g/e/normal Ax', '%normal Ay', 'g/^$/d', '2', '$', '+1', '-1', 'noh', 'set sw=3', 'u', 'redo', 'ka', 'norm! dw', '1,3sort', '%sort!',
    )


def keys_to_vim(keys):
    """Keys in our notation as the inside of a double-quoted Vim string."""
    out = ''
    for token in re.findall(r'<[A-Za-z-]+>|.', keys, re.S):
        if len(token) > 1 and re.fullmatch(r'<(Esc|CR|BS|Del|Left|Right|Up|Down|Home|End|Tab|Space|C-.)>', token):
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
    args = parser.parse_args()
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
