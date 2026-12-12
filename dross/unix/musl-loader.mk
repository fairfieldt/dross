# Links musl's dynamic linker, which is the whole of its libc, for 32-bit x86 from the objects of musl's Makefile:
#   make -f Makefile -f musl-loader.mk LOADER=FILE ZIG_TARGET='-target ...' FILE
# musl's own rule links with $(CC), and `zig cc` cannot make this library. It refuses the options that bind the
# library's calls to itself (--dynamic-list, --exclude-libs), and without them Zig's compiler runtime goes in as
# functions another library may replace, which 32-bit code built to call them directly may not do. Zig's LLD takes
# the options, and the runtime it needs (64-bit division, complex multiplication) from an archive made here.
$(LOADER): $(LOBJS) $(LDSO_OBJS) $(lastword $(MAKEFILE_LIST))
	: > obj/empty.c
	zig build-lib $(ZIG_TARGET) -OReleaseSmall -fPIC -fcompiler-rt --name compiler_rt -femit-bin=obj/libcompiler_rt.a obj/empty.c
	zig ld.lld -m elf_i386 -shared -nostdlib -e _dlstart --sort-section=alignment --sort-common --gc-sections \
		--hash-style=both --no-undefined --exclude-libs=ALL --dynamic-list=dynamic.list --strip-debug \
		-o $@ $(LOBJS) $(LDSO_OBJS) obj/libcompiler_rt.a
