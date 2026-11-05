/* musl has no backtrace; vkQuake only prints what this returns when it fails. */
#ifndef OSCAR_QUAKE_EXECINFO_H
#define OSCAR_QUAKE_EXECINFO_H
static inline int backtrace (void **buffer, int size)
{
	(void)buffer;
	(void)size;
	return 0;
}
static inline char **backtrace_symbols (void *const *buffer, int size)
{
	(void)buffer;
	(void)size;
	return 0;
}
#endif
