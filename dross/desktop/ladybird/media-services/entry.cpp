// SPDX-License-Identifier: BSD-2-Clause
#include <AK/Vector.h>
#include <AK/Format.h>
#include <LibMain/Main.h>

namespace LADYBIRD_SERVICE {
ErrorOr<void> apply_sandbox(StringView)
{
    // The native launcher constructs the process with only its explicit IPC,
    // audio, resource and network grants. There is no ambient Unix authority
    // to remove with a second platform-specific sandbox operation.
    return {};
}
}

extern "C" int LADYBIRD_NATIVE_ENTRY(int argc, char** argv)
{
    Vector<StringView> arguments;
    arguments.ensure_capacity(argc);
    for (int index = 0; index < argc; ++index)
        arguments.append(StringView { argv[index], strlen(argv[index]) });
    auto result = ladybird_main({ argc, argv, arguments.span() });
    if (result.is_error()) {
        warnln("{}", result.error());
        return 1;
    }
    return result.release_value();
}
