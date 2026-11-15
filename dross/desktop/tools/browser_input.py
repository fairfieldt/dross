"""The browser every image carries: Servo, one program per CPU architecture, built outside the image builds because
it takes hours (desktop/browser/tools/build.py --arch ARCH --bin oscar-browser-window, which leaves it at
desktop/browser/target/ARCH/oscar-browser-window). Each image builder takes it with --browser ELF, by default from
there, and a build without it fails. Its CA roots and fonts come from the resource service (oscar-resourced)."""
from pathlib import Path

DROSS = Path(__file__).resolve().parents[2]


def default(arch):
    return DROSS / 'desktop/browser/target' / arch / 'oscar-browser-window'


def add_arguments(parser, arch):
    parser.add_argument('--browser', type=Path,
                        help=f'the Servo browser ELF (default {default(arch).relative_to(DROSS)}, where '
                             f'desktop/browser/tools/build.py --arch {arch} --bin oscar-browser-window leaves it)')


def resolve(parser, args, arch, program=True):
    """Fills in args.browser, or stops the build: every image carries the browser. An image that keeps the program on
    its disk (the catalog's `disk`) doesn't need it: `program=False`."""
    browser = args.browser or default(arch)
    if program and not browser.is_file():
        parser.error(f'every image carries the browser, and there is none at {browser}: build it with python3 '
                     f'desktop/browser/tools/build.py --arch {arch} --bin oscar-browser-window --out NEW_DIR '
                     '(it leaves it there), or give --browser ELF')
    args.browser = browser.absolute()


def launcher_words():
    """The launcher's words for the browser's assets: their lengths and hashes, which it checks what the resource
    service gives it against (desktop_graph.browser_words)."""
    import desktop_graph
    return desktop_graph.browser_words()
