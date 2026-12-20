#!/bin/sh
# Copyright 2026 Agent Memoir (https://agentmemoir.com/)
# SPDX-License-Identifier: Apache-2.0
#
# clio installer.
#
# Installs the prebuilt clio binary for this machine into a directory the user
# owns. No admin rights, no compiler, no package manager.
#
#   curl -fsSL https://agentmemoir.com/s/clio/install.sh | sh
#
# Override the target directory with CLIO_INSTALL_DIR, and the release tag with
# CLIO_VERSION. Both are read from the environment, so a pinned install is:
#
#   CLIO_VERSION=v0.1.0 sh install.sh
#
# Signature: each release publishes checksums.txt and a detached RSA signature
# over it, and this installer carries the public key in this same file. The
# signature defeats a swapped asset or a swapped manifest. Before it uses that
# key, the installer checks the key's fingerprint against the list that
# agentmemoir.com publishes, outside the release channel, and stops when the key
# is not on it. CLIO_RELEASE_KEY_SHA256 replaces that fetch with a fingerprint
# you checked yourself (see docs/release-signing.md).
#
# POSIX sh only: this runs under dash, busybox ash, and bash alike.

set -eu

REPO="${CLIO_REPO:-agentmemoir/clio}"
VERSION="${CLIO_VERSION:-latest}"
BIN_NAME="clio"

# The release job signs checksums.txt with the matching private key, and this
# key is the trust root for every install: the manifest and the asset come from
# one download location, so the manifest's hashes alone prove only that both
# files arrived intact, not that the release job wrote them. The key is public
# and ships here on purpose.
CLIO_RELEASE_PUBKEY='-----BEGIN PUBLIC KEY-----
MIIBojANBgkqhkiG9w0BAQEFAAOCAY8AMIIBigKCAYEA1aYX03vBwQeepXtTzz88
M45iren9L3UuAFkK9N4r1lGAtdEIxOiDhNqYWo3nA/+wMN/AR5NRb2dw+0wYKlVr
8LEunZR9WaEKriZadrfgly1o60ER7UhhccXCUBQ2sVRiy50HfC4TyunxUovinuA4
DijIEN+rRa9X3V/2L5AcgNbQeu/9rTd/0Fx5QMhWTNTMibss7wKjDgIF8tDgI9vh
HdEvje8NdpwE9cWHzua7qXMK2FjoBDooTO+KpTqKY2bV7NfXPn0dWLM3YT7c0UD5
ZILqmpmTDQzMD0QDUsXzmTPyFSboNrqfCJThcfUBCk4IrGpajtofu2Q0r7wxK+a/
eU/mdfgstiIAH3XJysGcm/U6zhtQ062mTEYx9T1vPFh12JztncHXFF9qz0n1rJ6n
HtT0L2R+Gpg4gVz7j4s/vKk/LOp1kpOyOHVqPqiv62MWPpDVVeuzX5pfKEruRhYw
JE1zgqo+qV7KSl1W444JWV8Bf7+f4zy3WXk9NmhAXpCHAgMBAAE=
-----END PUBLIC KEY-----'

# The fingerprints of the release keys an installer may use, one per line, as the
# SHA-256 of the DER SubjectPublicKeyInfo. agentmemoir.com serves this file from
# its own repository, so a release cannot change it. More than one line lets a
# key move keep the old and the new installer working.
KEY_PIN_URL="https://agentmemoir.com/s/clio/release-key.sha256"

# Written to stderr, so a `curl` install piped into `sh` leaves nothing on stdout for a
# caller who is redirecting it.
log() { printf '%s\n' "$*" >&2; }
die() {
    log "error: $*"
    exit 1
}

need() {
    command -v "$1" >/dev/null 2>&1 || die "$1 is required but was not found on this machine"
}

# --- machine detection -------------------------------------------------------

# `uname -m` does not agree on names. Linux says aarch64 and x86_64, macOS says
# arm64 and x86_64, and older 32-bit ARM Linux kernels say armv7l. Every branch
# that can reach a shipped target is listed; anything else fails here with a
# readable message rather than 404 on a download.
detect_target() {
    os="$(uname -s)"
    machine="$(uname -m)"

    case "$os" in
        Darwin)
            case "$machine" in
                arm64) printf 'aarch64-apple-darwin' ;;
                x86_64) die "macOS on x86_64 is no longer supported. Apple Silicon (arm64) is required. If running on Apple Silicon under Rosetta, re-run with: arch -arm64 sh install.sh" ;;
                *) die "unsupported macOS architecture: $machine" ;;
            esac
            ;;
        Linux)
            case "$machine" in
                x86_64 | amd64) printf 'x86_64-unknown-linux-musl' ;;
                aarch64 | arm64) printf 'aarch64-unknown-linux-musl' ;;
                armv7l | armv7) die "unsupported 32-bit ARM Linux; clio ships 64-bit builds only" ;;
                *) die "unsupported Linux architecture: $machine" ;;
            esac
            ;;
        *)
            die "unsupported operating system: $os. clio ships macOS and Linux builds."
            ;;
    esac
}

# --- download ----------------------------------------------------------------

# curl and wget spell the flags differently, so this is the one place that
# knows about both. `--proto` and `--tlsv1.2` are curl-only guards that pin the
# transfer to HTTPS 1.2 or better; a redirect to another scheme is refused
# rather than followed.
download() {
    url="$1"
    out="$2"
    if command -v curl >/dev/null 2>&1; then
        curl --proto '=https' --tlsv1.2 -fsSL "$url" -o "$out"
    elif command -v wget >/dev/null 2>&1; then
        wget -q --https-only "$url" -O "$out"
    else
        die "neither curl nor wget was found. Install one of them and re-run."
    fi
}

# --- checksum ----------------------------------------------------------------

# One of these is on every machine that can run the binary: coreutils on Linux,
# shasum from perl on macOS, and openssl as a fallback for a minimal container.
sha256_of() {
    if command -v sha256sum >/dev/null 2>&1; then
        sha256sum "$1" | cut -d' ' -f1
    elif command -v shasum >/dev/null 2>&1; then
        shasum -a 256 "$1" | cut -d' ' -f1
    elif command -v openssl >/dev/null 2>&1; then
        openssl dgst -sha256 "$1" | sed 's/^.*= *//'
    else
        die "no sha256sum, shasum, or openssl found, so the download cannot be verified"
    fi
}

# --- signature ---------------------------------------------------------------

# The manifest is fetched from the same place as the asset, so its hashes cannot
# vouch for themselves. This verifies the detached RSA signature that the
# release job makes over checksums.txt, using the key built into this file.
# A failed or impossible verification stops the install: a release that cannot
# be checked is not installed.
verify_manifest() {
    manifest="$1"
    signature="$2"

    command -v openssl >/dev/null 2>&1 \
        || die "openssl is required to check the release signature, and it was not found. Install openssl and re-run."
    if [ ! -f "$signature" ]; then
        die "checksums.txt.sig is missing or is not a regular file, so this release cannot be verified. Nothing was installed."
    fi
    [ -s "$signature" ] \
        || die "checksums.txt.sig is empty, so this release cannot be verified. Nothing was installed."

    keyfile="$workdir/release-signing-key.pub.pem"
    printf '%s\n' "$CLIO_RELEASE_PUBKEY" > "$keyfile"
    openssl dgst -sha256 -verify "$keyfile" -signature "$signature" "$manifest" >/dev/null 2>&1 \
        || die "the signature on checksums.txt does not match the key built into this installer. The manifest was changed, or it came from somewhere other than this release. Nothing was installed."
}

# --- key pin -----------------------------------------------------------------

# The key above comes from the same release as the files it verifies, so whoever
# can replace a release can replace the key. This checks the key against a
# fingerprint from another channel before the release is touched. A fingerprint
# list that cannot be fetched stops the install: an install that cannot check
# its key is not done. CLIO_RELEASE_KEY_SHA256 is the way past an unreachable
# site, with a fingerprint the user checked out of band.
check_key_pin() {
    command -v openssl >/dev/null 2>&1 \
        || die "openssl is required to check the release key, and it was not found. Install openssl and re-run."

    printf '%s\n' "$CLIO_RELEASE_PUBKEY" > "$workdir/release-key.pub.pem"
    openssl pkey -pubin -in "$workdir/release-key.pub.pem" -outform DER \
        > "$workdir/release-key.der" 2>/dev/null \
        || die "the key built into this installer does not parse as a public key. Nothing was installed."
    key_sha="$(sha256_of "$workdir/release-key.der")"
    case "$key_sha" in
        *[!0-9a-f]* | "") die "could not compute the fingerprint of the release key. Nothing was installed." ;;
    esac

    if [ -n "${CLIO_RELEASE_KEY_SHA256:-}" ]; then
        pin_source="CLIO_RELEASE_KEY_SHA256"
        printf '%s\n' "$CLIO_RELEASE_KEY_SHA256" > "$workdir/release-key.sha256"
    else
        pin_source="$KEY_PIN_URL"
        download "$KEY_PIN_URL" "$workdir/release-key.sha256" \
            || die "could not fetch $KEY_PIN_URL, so the release key cannot be checked. Nothing was installed. If this machine cannot reach that site, check the fingerprint in docs/release-signing.md of the agentmemoir/clio repository and re-run with CLIO_RELEASE_KEY_SHA256=<fingerprint>."
    fi

    # A comment, blank space, and upper-case hex are allowed; a line matches
    # only when it is the whole fingerprint.
    sed 's/#.*//' "$workdir/release-key.sha256" | tr -d ' \t\r' | tr 'A-F' 'a-f' \
        | grep -qxF "$key_sha" \
        || die "the key built into this installer has fingerprint $key_sha, which $pin_source does not list. This installer or its release was changed. Nothing was installed."
}

# --- install directory -------------------------------------------------------

# GNU stat and BSD stat disagree on the flag and on the format name for the
# octal mode, and macOS ships the BSD one. Anything that is not the two fields
# this expects is an error rather than a mode of zero.
dir_mode_owner() {
    if stat -c '%a %u' "$1" >/dev/null 2>&1; then
        stat_line="$(stat -c '%a %u' "$1")"
    else
        # %Lp is not zero-padded, so mode 1077 arrives as 1 and 77. The
        # permission digits are padded to three before they are joined to the
        # special-bit digit, or the sticky bit is lost.
        fields="$(stat -f '%Mp %Lp %u' "$1")" || return 1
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
        stat_line="$special$perms $owner"
    fi
    case "$stat_line" in
        [0-7]*" "[0-9]*) printf '%s\n' "$stat_line" ;;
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
    acl_listing="$(ls -lde "$1" 2>/dev/null || /bin/ls -lde "$1")" || return 0
    printf '%s\n' "$acl_listing" | sed '1d' | grep ' allow ' | sed 's/.* allow //' \
        | grep -Eq 'write|append|add_|delete|chown'
}

# A directory another account can write to or owns lets that account put an entry
# where this installer is about to write, so it is refused before anything is
# created.
# A directory that does not exist yet is judged by the nearest one that does,
# because that is the one it will be created inside.
# Links on the way to that directory are resolved once, here: the directory
# judged is the physical one, and INSTALL_PATH names it with no link in it, so
# a link retargeted after this check cannot move the write somewhere else.
check_install_dir() {
    # A `..` after a missing component would be resolved only by `mkdir -p`,
    # after this check, so the directory judged would not be the one written.
    case "/$INSTALL_DIR/" in
        */../*) die "$INSTALL_DIR has a .. component, so this install cannot check the directory it would write to. Name the directory without one and re-run." ;;
    esac
    probe="$INSTALL_DIR"
    rest=""
    while [ ! -d "$probe" ]; do
        case "$probe" in
            */*) rest="/${probe##*/}$rest"; probe="${probe%/*}" ;;
            *) rest="/$probe$rest"; probe="." ;;
        esac
        [ -n "$probe" ] || probe="/"
    done
    probe="$(CDPATH='' cd -P -- "$probe" && pwd -P)" \
        || die "could not resolve $INSTALL_DIR to a directory, so this install cannot check that it is safe"
    case "$probe" in
        /) INSTALL_PATH="${rest:-/}" ;;
        *) INSTALL_PATH="$probe$rest" ;;
    esac

    info="$(dir_mode_owner "$probe")" \
        || die "could not read the permissions of $probe with stat, so this install cannot check that the directory is safe"
    # The leading 0 makes stat's digits parse as the octal mode they are.
    perm="$((0${info%% *}))"
    [ $((perm & 022)) -eq 0 ] \
        || die "$probe is writable by group or other, so another account could replace what this installer writes. Choose a directory only you can write to and re-run."
    [ "${info##* }" = "$(id -u)" ] \
        || die "$probe is owned by another account, so that account could replace what this installer writes. Choose a directory you own and re-run."
    ! acl_allows_write "$probe" \
        || die "$probe has an access control list entry that lets another account write to it, so that account could replace what this installer writes. Remove the entry (chmod -N $probe) or choose another directory, and re-run."
    check_install_parents
}

# A directory above the install directory that another account can write to or
# owns lets that account rename the install directory away and put its own in
# its place, before this run or between the check and the write. The sticky bit
# stops a rename by an account that owns neither the directory nor the entry.
# probe is physical, so every directory above it is too.
check_install_parents() {
    parent="$probe"
    while [ "$parent" != / ]; do
        parent="${parent%/*}"
        [ -n "$parent" ] || parent="/"
        info="$(dir_mode_owner "$parent")" \
            || die "could not read the permissions of $parent with stat, so this install cannot check that $probe is safe"
        perm="$((0${info%% *}))"
        [ $((perm & 022)) -eq 0 ] || [ $((perm & 01000)) -ne 0 ] \
            || die "$parent is writable by group or other without the sticky bit, so another account could replace $probe. Choose a directory under ones only you or root can write to and re-run."
        owner="${info##* }"
        [ "$owner" = "$(id -u)" ] || [ "$owner" = 0 ] \
            || die "$parent is owned by another account, so that account could replace $probe. Choose a directory under ones you or root own and re-run."
        ! acl_allows_write "$parent" \
            || die "$parent has an access control list entry that lets another account write to it, so that account could replace $probe. Remove the entry (chmod -N $parent) or choose another directory, and re-run."
    done
}

# --- main --------------------------------------------------------------------

main() {
    need uname
    need tar
    need mktemp

    # Resolved here rather than at the top of the file so an unset HOME gets the
    # message below instead of `set -u` aborting on an unbound variable, which is
    # the kind of failure a user cannot act on.
    if [ -n "${CLIO_INSTALL_DIR:-}" ]; then
        INSTALL_DIR="$CLIO_INSTALL_DIR"
    elif [ -n "${HOME:-}" ]; then
        INSTALL_DIR="$HOME/.local/bin"
    else
        die "HOME is not set, so there is no user directory to install into. Set CLIO_INSTALL_DIR to a directory you own and re-run."
    fi

    check_install_dir

    target="$(detect_target)"
    asset="$BIN_NAME-$target"
    base="https://github.com/$REPO/releases"

    if [ "$VERSION" = "latest" ]; then
        release_url="$base/latest/download"
    else
        case "$VERSION" in
            v*) tag="$VERSION" ;;
            *) tag="v$VERSION" ;;
        esac
        release_url="$base/download/$tag"
    fi

    workdir="$(mktemp -d)"
    # shellcheck disable=SC2064 # expand $workdir now, not at trap time
    trap "rm -rf '$workdir'" EXIT INT TERM

    log "clio $VERSION ($target)"

    check_key_pin
    log "release key ok"

    log "downloading checksums"
    download "$release_url/checksums.txt" "$workdir/checksums.txt" \
        || die "could not fetch the checksums for $VERSION. Is there a release for this version?"

    log "downloading checksums signature"
    download "$release_url/checksums.txt.sig" "$workdir/checksums.txt.sig" \
        || die "could not fetch checksums.txt.sig for $VERSION. This release may predate signed manifests, so nothing was installed."

    verify_manifest "$workdir/checksums.txt" "$workdir/checksums.txt.sig"
    log "signature ok"

    log "downloading $asset"
    download "$release_url/$asset.tar.gz" "$workdir/$asset.tar.gz" \
        || die "could not download $asset.tar.gz for $VERSION"

    # The expected line is read from the file rather than recomputed, so a
    # missing target is a mismatch and not a silent skip.
    expected="$(awk -v f="$asset.tar.gz" '$2 == f || $2 == "*"f { print $1 }' "$workdir/checksums.txt")"
    [ -n "$expected" ] || die "$asset.tar.gz is not listed in checksums.txt; refusing to install an unverified download"

    actual="$(sha256_of "$workdir/$asset.tar.gz")"
    if [ "$expected" != "$actual" ]; then
        die "checksum mismatch for $asset.tar.gz
  expected $expected
  actual   $actual
The download was not installed. Re-run, and if it fails again the file on the
release is wrong or the transfer was altered."
    fi
    log "checksum ok"

    tar -C "$workdir" -xzf "$workdir/$asset.tar.gz"
    # A regular file, not an executable one: the temporary directory may be
    # mounted noexec, and there `-x` fails on a file whose mode is right. The
    # installed copy gets its mode set below.
    [ -f "$workdir/$BIN_NAME-$target/$BIN_NAME" ] \
        || die "the archive did not contain the expected binary at $BIN_NAME-$target/$BIN_NAME"

    # Created with the caller's umask plus group and other write removed, so the
    # check above accepts this directory on the next run and a stricter umask
    # still applies.
    (umask "$(printf '%o' "$((0$(umask) | 022))")" && mkdir -p "$INSTALL_PATH")
    # Install to a fresh name in the destination directory and rename, so a
    # download that is interrupted here cannot leave a half-written binary on
    # the user's PATH under the real name. mktemp creates that name itself, so
    # an entry already sitting at a name of this shape is never written through.
    staging="$(mktemp "$INSTALL_PATH/.$BIN_NAME.new.XXXXXX")"
    cp "$workdir/$BIN_NAME-$target/$BIN_NAME" "$staging"
    chmod 755 "$staging"
    mv "$staging" "$INSTALL_PATH/$BIN_NAME"

    log "installed $INSTALL_DIR/$BIN_NAME"

    case ":$PATH:" in
        *":$INSTALL_DIR:"*) ;;
        *)
            log ""
            log "$INSTALL_DIR is not on your PATH. Add this to your shell profile:"
            log "  export PATH=\"$INSTALL_DIR:\$PATH\""
            log "Then open a new terminal, or run that line now."
            ;;
    esac

    log ""
    log "Next: $BIN_NAME setup"
}

# The last line is the entry point. A test sources this file with
# CLIO_INSTALL_LIB_ONLY=1 to call one function on its own, and that mode says so
# on stderr so a wrapper that sets the variable cannot turn an install into a
# silent no-op.
if [ "${CLIO_INSTALL_LIB_ONLY:-0}" = "1" ]; then
    log "CLIO_INSTALL_LIB_ONLY=1: library mode, so nothing was installed"
else
    main "$@"
fi
