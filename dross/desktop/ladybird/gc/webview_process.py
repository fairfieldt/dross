"""Native ProcessMonitor implementation for the prepared WebView source."""
from pathlib import Path
import argparse
import shutil


def install(webview: Path):
    here = Path(__file__).resolve().parent
    path = webview / 'ProcessMonitor.cpp'
    text = (here / 'ProcessMonitorDross.cpp').read_text()
    if not path.exists() or path.read_text() != text:
        path.write_text(text)
    path = webview / 'ProcessMonitor.h'
    text = path.read_text()
    if 'm_native_timer' not in text:
        text = text.replace('#include <AK/HashTable.h>', '#include <AK/HashTable.h>\n#include <AK/RefPtr.h>\n#include <LibCore/Timer.h>')
        before = '    [[maybe_unused]] int m_signal_handle { -1 };'
        if text.count(before) != 1:
            raise ValueError('ProcessMonitor native header anchor changed')
        text = text.replace(before, before + '\n    RefPtr<Core::Timer> m_native_timer;')
        path.write_text(text)


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--source', type=Path, required=True)
    parser.add_argument('--out', type=Path, required=True)
    args = parser.parse_args()
    args.out.mkdir(parents=True, exist_ok=True)
    shutil.copy2(args.source / 'ProcessMonitor.h', args.out / 'ProcessMonitor.h')
    install(args.out)
