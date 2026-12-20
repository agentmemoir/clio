#!/bin/sh
# Install or remove the gate shim symlinks (`cargo`, `make`) so heavy
# commands in a Clio checkout go through scripts/gate.py. The shims pass
# through unchanged outside a Clio checkout and with GATE_RAW=1.
#
# Usage:
#   scripts/gate-install.sh [--dest DIR]     (default: ~/.local/bin)
#   scripts/gate-install.sh --uninstall [--dest DIR]
set -eu

dest=${GATE_SHIM_DIR:-$HOME/.local/bin}
mode=install
while [ $# -gt 0 ]; do
    case "$1" in
        --dest)
            [ $# -ge 2 ] || { echo "gate-install: --dest needs a directory" >&2; exit 2; }
            dest=$2
            shift 2
            ;;
        --uninstall)
            mode=uninstall
            shift
            ;;
        -h | --help)
            printf '%s\n' \
                'usage: gate-install.sh [--dest DIR]' \
                '       gate-install.sh --uninstall [--dest DIR]'
            exit 0
            ;;
        *)
            echo "gate-install: unknown option: $1" >&2
            exit 2
            ;;
    esac
done

repo_root=$(cd "$(dirname "$0")/.." && pwd -P)
shim="$repo_root/scripts/gate-shim"
[ -f "$shim" ] || {
    echo "gate-install: missing $shim" >&2
    exit 1
}

# GNU stat and BSD stat disagree on the flag and on the format name for the
# octal mode and the owner's uid, and macOS ships the BSD one. Anything that is
# not the two fields this expects is an error rather than a mode of zero.
dir_mode_owner() {
    if stat -c '%a %u' "$1" >/dev/null 2>&1; then
        mode_line=$(stat -c '%a %u' "$1")
    else
        # %Lp is not zero-padded, so mode 1077 arrives as 1 and 77. The
        # permission digits are padded to three before they are joined to the
        # special-bit digit, or the sticky bit is lost.
        fields=$(stat -f '%Mp %Lp %u' "$1") || return 1
        case "$fields" in
            [0-7]" "[0-7]*" "[0-9]*) ;;
            *) return 1 ;;
        esac
        special=${fields%% *}
        perms=${fields#* }
        perms=${perms%% *}
        owner=${fields##* }
        case "$perms" in
            [0-7]) perms="00$perms" ;;
            [0-7][0-7]) perms="0$perms" ;;
        esac
        mode_line="$special$perms $owner"
    fi
    case "$mode_line" in
        [0-7]*" "[0-9]*) printf '%s\n' "$mode_line" ;;
        *) return 1 ;;
    esac
}

# macOS can grant write access through an access control list (ACL) entry that
# the mode bits do not show, so a directory with mode 755 can still let another
# account add, remove or rename its entries. `ls -lde` lists the entries; an
# "allow" entry that grants any change to the entries or to the permissions is
# treated like a writable mode. A listing that cannot be read counts as one.
# "deny" entries take access away, so they pass (macOS gives a home directory
# "group:everyone deny delete"). Linux needs no extra step: a POSIX ACL keeps
# its mask in the group mode bits, which the mode check reads. GNU ls
# (coreutils first on PATH) has no -e, so the system ls is tried next.
acl_allows_write() {
    [ "$(uname -s)" = Darwin ] || return 1
    acl_listing=$(ls -lde "$1" 2>/dev/null || /bin/ls -lde "$1") || return 0
    printf '%s\n' "$acl_listing" | sed '1d' | grep ' allow ' | sed 's/.* allow //' \
        | grep -Eq 'write|append|add_|delete|chown'
}

# The shims run whenever the developer runs `cargo` or `make`, so a directory
# another account can write to or owns lets that account replace them. The
# rule is the one scripts/install.sh applies to its install directory: a
# directory that does not exist yet is judged by the nearest one that does, and
# links on the way to it are resolved once, so dest_path names the physical
# directory and a link retargeted after this check cannot move the links.
check_dest() {
    # A `..` after a missing component would be resolved only by `mkdir -p`,
    # after the check, so the directory judged would not be the one written.
    case "/$dest/" in
        */../*)
            echo "gate-install: $dest has a .. component; name the directory without one" >&2
            exit 1
            ;;
    esac
    probe=$dest
    rest=
    while [ ! -d "$probe" ]; do
        case "$probe" in
            */*) rest="/${probe##*/}$rest"; probe=${probe%/*} ;;
            *) rest="/$probe$rest"; probe=. ;;
        esac
        [ -n "$probe" ] || probe=/
    done
    probe=$(CDPATH='' cd -P -- "$probe" && pwd -P) || {
        echo "gate-install: could not resolve $dest to a directory" >&2
        exit 1
    }
    case "$probe" in
        /) dest_path=${rest:-/} ;;
        *) dest_path=$probe$rest ;;
    esac
    info=$(dir_mode_owner "$probe") || {
        echo "gate-install: could not read the permissions of $probe with stat" >&2
        exit 1
    }
    perm=${info%% *}
    # The leading 0 makes stat's digits parse as the octal mode they are.
    if [ $((0$perm & 022)) -ne 0 ]; then
        echo "gate-install: $probe is writable by group or other, so another account could replace the shims; remove that write access (chmod go-w $probe) or choose a directory only you can write to" >&2
        exit 1
    fi
    # test -O needs no `id` on PATH; dash, bash, zsh, ksh and busybox sh have it.
    # shellcheck disable=SC3067
    if [ ! -O "$probe" ]; then
        echo "gate-install: $probe is owned by another account, so that account could replace the shims; choose a directory you own" >&2
        exit 1
    fi
    if acl_allows_write "$probe"; then
        echo "gate-install: $probe has an access control list entry that lets another account write to it, so that account could replace the shims; remove the entry (chmod -N $probe) or choose another directory" >&2
        exit 1
    fi
    # A directory above dest that another account can write to or owns lets
    # that account rename dest away and put its own in its place. The sticky
    # bit stops a rename by an account that owns neither the directory nor the
    # entry. probe is physical, so every directory above it is too. The caller
    # owns probe (checked above), so its uid is the caller's.
    caller=${info##* }
    parent=$probe
    while [ "$parent" != / ]; do
        parent=${parent%/*}
        [ -n "$parent" ] || parent=/
        info=$(dir_mode_owner "$parent") || {
            echo "gate-install: could not read the permissions of $parent with stat" >&2
            exit 1
        }
        if [ $((0${info%% *} & 022)) -ne 0 ] && [ $((0${info%% *} & 01000)) -eq 0 ]; then
            echo "gate-install: $parent is writable by group or other without the sticky bit, so another account could replace $probe; choose a directory under ones only you or root can write to" >&2
            exit 1
        fi
        if [ "${info##* }" != "$caller" ] && [ "${info##* }" != 0 ]; then
            echo "gate-install: $parent is owned by another account, so that account could replace $probe; choose a directory under ones you or root own" >&2
            exit 1
        fi
        if acl_allows_write "$parent"; then
            echo "gate-install: $parent has an access control list entry that lets another account write to it, so that account could replace $probe; remove the entry (chmod -N $parent) or choose another directory" >&2
            exit 1
        fi
    done
}

dest_path=$dest
if [ "$mode" = install ]; then
    check_dest
    # Created with the caller's umask plus group and other write removed, so a
    # umask such as 002 cannot leave a directory another account can write to.
    (umask "$(printf '%o' "$((0$(umask) | 022))")" && mkdir -p "$dest_path")
fi

for name in cargo make; do
    link="$dest_path/$name"
    if [ "$mode" = uninstall ]; then
        if [ -L "$link" ] && [ "$(readlink "$link")" = "$shim" ]; then
            rm "$link"
            echo "removed $link"
        fi
        continue
    fi
    if [ -e "$link" ] && [ ! -L "$link" ]; then
        echo "gate-install: $link exists and is not a symlink; leaving it alone" >&2
        exit 1
    fi
    chmod +x "$shim"
    ln -sfn "$shim" "$link"
    echo "linked $link -> $shim"
done

# Whether a path resolved by `command -v` is the shim this install linked, and
# not merely any program under $dest. The old test matched any executable
# beneath $dest, so a different program at $dest/<name> or $dest/<dir>/<name>
# read as the shim. Only a link whose target is the shim counts.
is_shim() {
    cand=$1
    [ -n "$cand" ] || return 1
    if [ -L "$cand" ] && [ "$(readlink "$cand" 2>/dev/null)" = "$shim" ]; then
        return 0
    fi
    return 1
}

# The wall-clock watchdog for the profile probes. GNU coreutils provides the
# tool as `timeout` on Linux and as `gtimeout` on macOS, where the plain name
# does not exist. Resolve it once, in that order, so every probe uses the same
# tool and the message can name both names. An empty value means the host has
# neither.
timeout_cmd=
for timeout_name in timeout gtimeout; do
    if command -v "$timeout_name" >/dev/null 2>&1; then
        timeout_cmd=$timeout_name
        break
    fi
done

# Resolve the current `name` in $shell with the given flags (for example -lc or
# -ic), printing the first line that is a symlink to the shim. A profile may
# print to stdout, so each line is tested rather than the whole output; a
# profile that reads a terminal must not hang the install, so stdin is /dev/null
# and the timeout tool is used when the host has one. A killed probe returns
# 124, which the caller reads as "could not probe" rather than "the shim is
# inactive".
probe_shell() {
    flags=$1
    rc=0
    if [ -n "$timeout_cmd" ]; then
        out=$("$timeout_cmd" 5 "$shell" "$flags" "command -v $name" </dev/null 2>/dev/null) || rc=$?
    else
        # Without a portable wall-clock limit, do not run profile code.
        # Keep this distinct from a real timeout, which returns 124.
        return 125
    fi
    if [ "$rc" = 124 ]; then
        return 124
    fi
    printf '%s\n' "$out" | while IFS= read -r line; do
        if is_shim "$line"; then
            printf '%s\n' "$line"
            break
        fi
    done
}

# Run a lookup under the same 5s budget as the profile probes when the host
# has a timeout tool, so a slow NSS backend cannot hang the install.
lookup() {
    if [ -n "$timeout_cmd" ]; then
        "$timeout_cmd" 5 "$@"
    else
        "$@"
    fi
}

# The account's login shell: the shell the machine runs for the user, and the
# shell whose profile carries the PATH line. getent is the Linux query, dscl
# the macOS one. Prints nothing and fails when neither can answer.
login_shell() {
    account=$(id -un 2>/dev/null) || return 1
    [ -n "$account" ] || return 1
    found=
    if command -v getent >/dev/null 2>&1; then
        found=$(lookup getent passwd "$account" 2>/dev/null | cut -d: -f7 | head -n 1)
    fi
    if [ -z "$found" ] && command -v dscl >/dev/null 2>&1; then
        found=$(lookup dscl . -read "/Users/$account" UserShell 2>/dev/null | awk 'NR == 1 { sub(/^UserShell:[[:space:]]*/, ""); print }')
    fi
    [ -n "$found" ] || return 1
    printf '%s\n' "$found"
}

if [ "$mode" = install ]; then
    # A symlink in a directory that comes *after* the real tool on PATH never
    # runs, and the old containment test ("PATH contains $dest") reported
    # success anyway. Resolve each name and say where it landed, so a shim that
    # is installed but shadowed reads as inactive rather than as a clean install.
    # A dead shim is a failed install, so this exits non-zero: a caller that
    # checks the exit code must not read the dead state as success.
    #
    # This shell cannot be the whole test. Over plain `ssh` it reads neither the
    # login profile nor the interactive profile, so a machine that adds $dest in
    # one of those reads as inactive here. Ask both profile shells. The
    # interactive shell is asked even when the login shell hits, because a login
    # hit with an interactive shadow would otherwise print a bare "active" and
    # hide the shell a user actually runs gates in.
    #
    # A profile slower than the 5s probe budget is killed by the timeout tool
    # (status 124). That is "could not probe", not "the shim is inactive": a slow
    # profile must not fail an otherwise correct install, the same false FAIL
    # #213 removes.
    #
    # The bare /bin/sh fallback is dash on most Linux hosts, and dash reads
    # neither ~/.bashrc nor ~/.zshrc, so it failed a machine set up the way this
    # install sets one up. Resolve the account's login shell instead: that is the
    # shell the machine runs for the user and the shell whose profile carries
    # the PATH line. Keep /bin/sh only as the last resort.
    shell=${SHELL:-}
    if [ -z "$shell" ] || [ ! -x "$shell" ]; then
        shell=$(login_shell) || shell=
    fi
    [ -n "$shell" ] && [ -x "$shell" ] || shell=/bin/sh
    inactive=0
    for name in cargo make; do
        here=$(command -v "$name" 2>/dev/null || true)
        if is_shim "$here"; then
            echo "gate-install: $name shim is active for this shell"
            continue
        fi
        login_rc=0
        login=$(probe_shell -lc) || login_rc=$?
        interactive_rc=0
        interactive=$(probe_shell -ic) || interactive_rc=$?
        if [ "$login_rc" = 125 ] || [ "$interactive_rc" = 125 ]; then
            echo "gate-install: $name: profile verification is unavailable because neither timeout nor gtimeout is installed; install GNU coreutils (on macOS: brew install coreutils) so the installer can confirm the shim is active"
            inactive=1
            continue
        fi
        if [ -n "$login" ] || [ -n "$interactive" ]; then
            where="the login and interactive shells"
            [ -n "$login" ] || where="the interactive shell"
            [ -n "$interactive" ] || where="the login shell"
            echo "gate-install: $name shim is active in $where; this non-interactive shell skips the profile that adds it"
            if [ -n "$login" ] && [ -z "$interactive" ]; then
                if [ "$interactive_rc" = 124 ]; then
                    echo "gate-install: note: could not probe the interactive shell for $name within the 5s budget"
                else
                    echo "gate-install: note: $name is not active in the interactive shell; a tool earlier on your interactive PATH shadows the shim"
                fi
            fi
            if [ -z "$login" ] && [ -n "$interactive" ]; then
                if [ "$login_rc" = 124 ]; then
                    echo "gate-install: note: could not probe the login shell for $name within the 5s budget"
                else
                    echo "gate-install: note: $name is not active in the login shell; only the interactive profile adds $dest"
                fi
            fi
            continue
        fi
        if [ "$login_rc" = 124 ] || [ "$interactive_rc" = 124 ]; then
            echo "gate-install: $name: a shell profile did not finish within the 5s probe budget; a slow profile is not read as inactive, so the install is not failed"
            continue
        fi
        if [ -z "$here" ]; then
            printf 'gate-install: NOT ACTIVE: %s is not on PATH; add %s to your shell profile:\n' "$name" "$dest"
        else
            printf 'gate-install: NOT ACTIVE: this shell resolves %s as %s; %s comes later on PATH\n' "$name" "$here" "$dest"
        fi
        printf '  export PATH="%s:$PATH"\n' "$dest"
        inactive=1
    done
    if [ "$inactive" = 1 ]; then
        echo "gate-install: the shim is linked but not active; fix PATH and run this again" >&2
        exit 1
    fi
fi
