// SPDX-License-Identifier: BSD-2-Clause
#include <AK/Vector.h>
#include <AK/Format.h>
#include <LibMain/Main.h>
#include <Services/RendererSandbox.h>

namespace RendererSandbox {
ErrorOr<void> apply_sandbox(StringView)
{
    // A native renderer starts with only its explicit IPC/resource capabilities.
    // It has no filesystem root, service directory, process images, or devices.
    return {};
}
}

extern "C" int ladybird_webcontent_main(int argc, char** argv)
{
    Vector<StringView> arguments;
    for (int index = 0; index < argc; ++index)
        arguments.append(StringView { argv[index], strlen(argv[index]) });
    auto result = ladybird_main({ argc, argv, arguments });
    if (result.is_error()) {
        warnln("WebContent: {}", result.error());
        return 1;
    }
    return result.release_value();
}
