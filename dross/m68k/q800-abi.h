#pragma once
#include "dross-sys.h"

/* Private bring-up call: block until a byte is ready on the serial console. */
#define Q800_CONSOLE_GETC 0x8000
