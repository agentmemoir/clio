#!/bin/sh
# Copyright 2026 Agent Memoir (https://agentmemoir.com/)
# SPDX-License-Identifier: Apache-2.0
#
# musl C compiler wrapper for release builds.
#
# Why this exists:
#
#   sqlite-vec (a C dependency, built from vendored source) writes
#   `typedef u_int8_t uint8_t` and never includes <sys/types.h>. glibc declares
#   those BSD names in the headers sqlite-vec already pulls in, so the tree
#   builds for glibc. musl declares them only inside <sys/types.h>, and only
#   under _BSD_SOURCE or _GNU_SOURCE, so the same source fails to compile with
#   "unknown type name 'u_int8_t'".
#
#   The fix is to force-include that header. It is applied here rather than
#   through CFLAGS because `cc` passes CFLAGS to the assembler too, and a C
#   header preprocessed into a .S file does not assemble.
#
#   The header is forced into sqlite-vec.c and no other file. A forced header
#   is read before the first line of the source, so it fixes the feature macros
#   before the source can set its own. aws-lc's getentropy.c defines
#   _DEFAULT_SOURCE and builds with -std=c11; with <sys/types.h> read first,
#   musl's <features.h> has already settled without _BSD_SOURCE, <unistd.h>
#   leaves getentropy undeclared, and the x86_64 musl build fails with
#   "implicit declaration of function 'getentropy'".
#
# The flag is deliberately not applied to the glibc or macOS builds: they
# compile today without it, and a flag that changes a working build is a flag
# that can break it later.
#
#   MUSL_EXTRA_CFLAGS carries target-specific flags that must also reach only the
#   C compiler. The aarch64 musl build needs `-mno-outline-atomics` there: GCC
#   otherwise emits calls to __aarch64_ldadd4_sync and friends, which glibc
#   provides and musl does not, so a C or assembly object in the build can fail
#   to link with an undefined reference. It is aarch64-only and would be
#   rejected on x86_64, so the release workflow sets it for that one target
#   rather than here.
#
# Used by .github/workflows/release.yml for the two *-unknown-linux-musl
# targets, and by .github/workflows/musl-build.yml, which builds the x86_64
# one when the dependencies or this wrapper change. Not used by `make build`,
# `make test`, or ci.yml, which are unaffected.

set -eu

# `musl-gcc` is the name Debian's musl-tools installs for the runner's own
# architecture, and both Linux release targets build on a runner native for
# their target, so the default is correct on each. MUSL_CC_REAL overrides it for
# a cross build, where the compiler is named after the target instead.
REAL_CC="${MUSL_CC_REAL:-musl-gcc}"
EXTRA_CFLAGS="${MUSL_EXTRA_CFLAGS:-}"

FORCE_INCLUDE=
for arg in "$@"; do
    case "$arg" in
        # Hand-written assembly: no preprocessed C, so none of the C flags.
        *.S | *.s | *.asm)
            exec "$REAL_CC" "$@"
            ;;
        sqlite-vec.c | */sqlite-vec.c)
            FORCE_INCLUDE="-include sys/types.h"
            ;;
    esac
done

# Unquoted on purpose: these are flag lists meant to split into words.
# shellcheck disable=SC2086
exec "$REAL_CC" $FORCE_INCLUDE $EXTRA_CFLAGS "$@"
