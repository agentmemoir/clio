#!/bin/sh
# Starts the clio binary for this machine from an unpacked MCPB bundle.
#
# An MCPB manifest can name one command per operating system but not per
# processor, so the bundle holds every released binary and this script picks
# one. The host runs it as `/bin/sh launch.sh`, because a host may unpack
# files without their execute bit; the chmod below restores it for the binary.
# Stdout belongs to the MCP protocol, so messages go to stderr.
set -eu

here="$(dirname -- "$0")"

# The macOS build is Apple Silicon only, and `uname -m` says x86_64 under
# Rosetta, where the arm64 binary still runs, so Darwin is not split by processor.
case "$(uname -s)-$(uname -m)" in
    Darwin-*) target=aarch64-apple-darwin ;;
    Linux-x86_64 | Linux-amd64) target=x86_64-unknown-linux-musl ;;
    Linux-aarch64 | Linux-arm64) target=aarch64-unknown-linux-musl ;;
    *)
        echo "clio: this bundle has no binary for $(uname -s) $(uname -m)" >&2
        exit 1
        ;;
esac

bin="$here/clio-$target"
# Not guarded by `[ -x ]`, which some shared mounts answer wrongly. A chmod that
# is refused is no error by itself: the exec below reports a real one.
chmod u+x "$bin" 2>/dev/null || true
exec "$bin" "$@"
