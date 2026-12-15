/* Forced ahead of the game's C++: what its Linux build gets from glibc's and libstdc++'s headers without asking. */
#pragma once
#ifdef __cplusplus
/* The game has its own fd_set, so not <sys/time.h> and <arpa/inet.h>. */
#define __NEED_struct_timeval
#define __NEED_time_t
#define __NEED_suseconds_t
#include <bits/alltypes.h>
extern "C" {
unsigned short htons(unsigned short);
unsigned short ntohs(unsigned short);
unsigned htonl(unsigned);
unsigned ntohl(unsigned);
#ifdef main /* src/main.rs calls it */
int main(int, char**);
#endif
}
#ifdef DROSS_U16_TRAITS
#include <cstring>
#include <string>
/* libc++ has no char_traits for the 16-bit integers the Win32 strings are made of. */
template <> struct std::char_traits<unsigned short> {
	using char_type = unsigned short;
	using int_type = unsigned;
	using off_type = std::streamoff;
	using pos_type = std::streampos;
	using state_type = std::mbstate_t;
	static void assign(char_type& a, const char_type& b) noexcept { a = b; }
	static bool eq(char_type a, char_type b) noexcept { return a == b; }
	static bool lt(char_type a, char_type b) noexcept { return a < b; }
	static int compare(const char_type* a, const char_type* b, size_t n) {
		for (; n; --n, ++a, ++b) {
			if (*a != *b) return *a < *b ? -1 : 1;
		}
		return 0;
	}
	static size_t length(const char_type* s) {
		size_t n = 0;
		while (s[n]) ++n;
		return n;
	}
	static const char_type* find(const char_type* s, size_t n, const char_type& c) {
		for (; n; --n, ++s) {
			if (*s == c) return s;
		}
		return nullptr;
	}
	static char_type* move(char_type* d, const char_type* s, size_t n) { return (char_type*)std::memmove(d, s, n * 2); }
	static char_type* copy(char_type* d, const char_type* s, size_t n) { return (char_type*)std::memcpy(d, s, n * 2); }
	static char_type* assign(char_type* s, size_t n, char_type c) {
		for (size_t i = 0; i < n; ++i) s[i] = c;
		return s;
	}
	static int_type eof() noexcept { return ~0u; }
	static int_type not_eof(int_type c) noexcept { return c == eof() ? 0 : c; }
	static char_type to_char_type(int_type c) noexcept { return (char_type)c; }
	static int_type to_int_type(char_type c) noexcept { return c; }
	static bool eq_int_type(int_type a, int_type b) noexcept { return a == b; }
};
#endif
#endif
