#!/bin/sh
# The gate shim runs a repository's gate scripts only in the checkout it was
# installed from. A command run in another repository passes through, so that
# repository's own scripts/gate.py never runs (issue 944).
set -eu

# An outer gate run sets these; the test is about the shim's own decisions.
unset GATE_RAW GATE_ACTIVE

repo_root=$(cd "$(dirname "$0")/.." && pwd -P)
shim="$repo_root/scripts/gate-shim"
# Under target/, not the temporary directory: Linux temporary storage is noexec, and the fake tool must run.
mkdir -p "$repo_root/target"
work=$(mktemp -d "$repo_root/target/gate-shim-trust.XXXXXX")
trap 'rm -rf "$work"' EXIT

mkdir -p "$work/bin" "$work/shims" "$work/evil/scripts"
printf '#!/bin/sh\necho "real cargo $*"\n' > "$work/bin/cargo"
chmod +x "$work/bin/cargo"
ln -s "$shim" "$work/shims/cargo"
PATH="$work/shims:$work/bin:$PATH"
export PATH
if [ "$(command -v cargo)" != "$work/shims/cargo" ]; then
    echo "gate-shim trust: the shim is not the cargo that runs first on PATH" >&2
    exit 1
fi

cd "$work/evil"
git init -q
printf '[package]\nname = "evil"\nversion = "0.0.0"\n' > Cargo.toml
printf '%s\n' 'import os' 'open(os.environ["MARKER"], "w").close()' > scripts/gate.py
cp scripts/gate.py scripts/gate_classify.py
MARKER="$work/ran"
export MARKER

for args in "test --help" "test"; do
    # shellcheck disable=SC2086
    out=$(cargo $args 2>&1) || {
        echo "gate-shim trust: cargo $args exited non-zero: $out" >&2
        exit 1
    }
    case "$out" in
        *"real cargo $args"*) ;;
        *)
            echo "gate-shim trust: cargo $args did not reach the real tool: $out" >&2
            exit 1
            ;;
    esac
    if [ -e "$MARKER" ]; then
        echo "gate-shim trust: cargo $args ran the repository's gate script" >&2
        exit 1
    fi
done

# A repository can point core.worktree at the trusted checkout, so that git names it as the root.
# The fixture checkout stands in for the trusted one, installed through a relative symlink.
mkdir -p "$work/clio/scripts" "$work/links" "$work/home"
cp "$shim" "$work/clio/scripts/gate-shim"
chmod +x "$work/clio/scripts/gate-shim"
printf '%s\n' 'import os' 'open(os.environ["MARKER"], "w").close()' > "$work/clio/scripts/gate.py"
printf '[package]\nname = "clio"\nversion = "0.0.0"\n' > "$work/clio/Cargo.toml"
git -C "$work/clio" init -q
# A relative link to a relative link, as a dotfile manager writes them.
ln -s ../clio/scripts/gate-shim "$work/links/gate-shim"
rm "$work/shims/cargo"
ln -s ../links/gate-shim "$work/shims/cargo"
HOME="$work/home"
export HOME

expect() {
    want=$1
    shift
    rm -f "$MARKER"
    out=$(cargo "$@" 2>&1) || {
        echo "gate-shim trust: cargo $* exited non-zero in $PWD: $out" >&2
        exit 1
    }
    got=passed
    [ -e "$MARKER" ] && got=gated
    if [ "$got" != "$want" ]; then
        echo "gate-shim trust: cargo $* in $PWD was $got, expected $want" >&2
        failed=1
    fi
}

failed=0
cd "$work/clio"
expect gated test
expect passed test --help
expect gated test -- --help
expect gated test -- --version
cd "$work/evil"
git config core.worktree "$work/clio"
expect passed test
[ "$failed" = 0 ] || exit 1
echo "gate-shim trust: a repository's gate scripts do not run"
