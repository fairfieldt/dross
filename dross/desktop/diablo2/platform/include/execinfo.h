#pragma once
#ifdef __cplusplus
extern "C" {
#endif
int backtrace(void **, int);
char **backtrace_symbols(void *const *, int);
#ifdef __cplusplus
}
#endif
