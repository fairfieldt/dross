# MicroPython's C as a library for oscar-python. build.py gives TOP, BUILD, CC, CPP and AR.
include $(TOP)/py/mkenv.mk

QSTR_DEFS = qstrdefsport.h
MICROPY_ROM_TEXT_COMPRESSION ?= 0
LIBMICROPYTHON = libmicropython.a
FROZEN_MANIFEST =

include $(TOP)/py/py.mk
include $(TOP)/extmod/extmod.mk

INC += -I. -I$(TOP) -I$(BUILD)
# COPT from build.py has musl's headers. Nothing of musl links here: the library's own string functions and libm are below.
CFLAGS += $(INC) -D_GNU_SOURCE -Wall -std=gnu99 -O2 -g -fno-common $(COPT)

LIBM_SRC = $(addprefix lib/libm_dbl/, \
	__cos.c __expo2.c __fpclassify.c __rem_pio2.c __rem_pio2_large.c __signbit.c __sin.c __tan.c \
	acos.c acosh.c asin.c asinh.c atan.c atan2.c atanh.c ceil.c cos.c cosh.c copysign.c erf.c exp.c expm1.c \
	floor.c fmod.c frexp.c ldexp.c lgamma.c log.c log10.c log1p.c modf.c nearbyint.c pow.c rint.c round.c \
	scalbn.c sin.c sinh.c tan.c tanh.c tgamma.c trunc.c sqrt.c)

SRC_C = main.c modoscar.c
SHARED_SRC_C = $(addprefix shared/, \
	libc/printf.c libc/string0.c readline/readline.c runtime/pyexec.c runtime/stdout_helpers.c \
	runtime/gchelper_generic.c runtime/sys_stdio_mphal.c runtime/interrupt_char.c)

SRC_QSTR += $(SRC_C) $(SHARED_SRC_C)
OBJ += $(PY_O) $(addprefix $(BUILD)/, $(SRC_C:.c=.o)) $(addprefix $(BUILD)/, $(SHARED_SRC_C:.c=.o)) $(addprefix $(BUILD)/, $(LIBM_SRC:.c=.o))

include $(TOP)/py/mkrules.mk
