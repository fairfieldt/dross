"""Install explicit native socket notification into generated Core sources."""
from pathlib import Path
import shutil
HERE=Path(__file__).resolve().parent
def install(core):
    core=Path(core)
    def edit(name,before,after):
        path=core/name;text=path.read_text()
        if after in text:return
        if text.count(before)!=1:raise ValueError('native socket overlay drift: '+str(path))
        path.write_text(text.replace(before,after))
    shutil.copy2(HERE/'native-network.h',core/'native-network.h')
    shutil.copy2(HERE/'SocketDross.cpp',core/'SocketDross.cpp')
    edit('Notifier.h','    using Type = NotificationType;','''    using Type = NotificationType;
    enum class Backend { NativeHandle, NativeSocket };
    Backend backend() const;''')
    edit('Notifier.h','    Notifier(int fd, Type type);','''    Notifier(int fd, Type type);
    Notifier(int fd, Type type, Backend);''')
    edit('Notifier.cpp','#include <AK/Badge.h>','#include <AK/Badge.h>\n#include <AK/HashMap.h>')
    edit('Notifier.cpp','namespace Core {','''namespace Core {
namespace {
// Preserve Notifier's object layout and the original constructor ABI. Socket
// registration is explicit; numeric capability and socket IDs never overlap by inference.
HashMap<Notifier const*, Notifier::Backend>& socket_backends() {
    static thread_local HashMap<Notifier const*, Notifier::Backend> map;
    return map;
}
}
Notifier::Backend Notifier::backend() const { return socket_backends().get(this).value_or(Backend::NativeHandle); }
Notifier::Notifier(int fd, Type type, Backend backend) : m_fd(fd), m_type(type) {
    if (backend != Backend::NativeHandle) socket_backends().set(this, backend);
    set_enabled(true);
}
''')
    edit('Notifier.cpp','Notifier::~Notifier()\n{\n    set_enabled(false);','Notifier::~Notifier()\n{\n    set_enabled(false);\n    socket_backends().remove(this);')
