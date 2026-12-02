#!/bin/sh
# Fetches Sparkle, the update framework the release script puts in the app
# (Contents/Frameworks/Sparkle.framework, scripts/release-macos.sh), and
# unpacks it. Sparkle is not part of the repository and no build or CI job
# needs it: only a release or a release candidate does.
#
#   scripts/fetch-sparkle.sh DEST_DIR                downloads it into DEST_DIR
#   scripts/fetch-sparkle.sh --from FILE DEST_DIR    uses a copy you already
#                                                    have (a path or file:// URL)
#
# The version, the download URL and the tarball's SHA-256 are pinned below;
# nothing else is accepted. A download or a copy whose checksum differs is
# refused, and nothing is unpacked. The pinned digest is the one GitHub
# publishes for the release asset.
#
# DEST_DIR gets download/Sparkle-<version>.tar.xz and <version>/ (the
# unpacked release: Sparkle.framework, bin/sign_update, bin/generate_appcast,
# LICENSE). The last line printed is the path of <version>/. Running it
# again reuses what DEST_DIR holds, after checking the tarball again; it
# never deletes, renames or overwrites a file.
#
# Sparkle is MIT-licensed, with a few bundled components under their own
# permissive terms (its LICENSE); THIRD-PARTY-NOTICES.md carries them.

set -eu

VERSION=2.10.1
URL=https://github.com/sparkle-project/Sparkle/releases/download/2.10.1/Sparkle-2.10.1.tar.xz
SHA256=1a856d2a9edb8e628de88121d7be04cf0e2167f8641650b78fca00b14244cf27

usage() {
    echo "usage: scripts/fetch-sparkle.sh [--from FILE] DEST_DIR" >&2
    exit 2
}

fail() {
    echo "fetch-sparkle: $*" >&2
    exit 1
}

FROM=
DEST=
while [ "$#" -gt 0 ]; do
    case $1 in
    --from)
        [ -z "$FROM" ] && [ "$#" -ge 2 ] || usage
        FROM=$2
        shift
        ;;
    -*) usage ;;
    *)
        [ -z "$DEST" ] || usage
        DEST=$1
        ;;
    esac
    shift
done
[ -n "$DEST" ] || usage
[ -d "$DEST" ] || fail "$DEST is not a folder; make it first"

TARBALL=$DEST/download/Sparkle-$VERSION.tar.xz
UNPACKED=$DEST/$VERSION

# The SHA-256 of the file $1, or nothing.
digest() {
    shasum -a 256 "$1" 2>/dev/null | awk '{ print $1 }'
}

mkdir -p "$DEST/download"
if [ -e "$TARBALL" ]; then
    [ -z "$FROM" ] || [ "$(digest "$TARBALL")" = "$SHA256" ] ||
        fail "$TARBALL already exists with another checksum; remove it yourself first"
else
    case $FROM in
    '')
        # Only the pinned HTTPS address, never a redirect to another scheme.
        curl --fail --silent --show-error --location --proto '=https' \
            --output "$TARBALL.part" "$URL" ||
            fail "cannot download $URL"
        ;;
    file://*) cp "${FROM#file://}" "$TARBALL.part" || fail "cannot read $FROM" ;;
    *) cp "$FROM" "$TARBALL.part" || fail "cannot read $FROM" ;;
    esac
    # The download is checked where it landed, before it gets its name.
    got=$(digest "$TARBALL.part")
    if [ "$got" != "$SHA256" ]; then
        fail "the checksum of ${FROM:-$URL} is ${got:-unknown}, not the pinned $SHA256; refusing it (left as $TARBALL.part)"
    fi
    ln "$TARBALL.part" "$TARBALL" || fail "cannot name $TARBALL"
fi

# A tarball already in place must match too, however it got there.
got=$(digest "$TARBALL")
[ "$got" = "$SHA256" ] ||
    fail "the checksum of $TARBALL is ${got:-unknown}, not the pinned $SHA256; refusing it"

if [ ! -e "$UNPACKED/Sparkle.framework/Versions/B/Sparkle" ]; then
    [ ! -e "$UNPACKED" ] || fail "$UNPACKED exists but holds no Sparkle.framework; remove it yourself and run again"
    mkdir "$UNPACKED"
    tar -xJf "$TARBALL" -C "$UNPACKED" ||
        fail "cannot unpack $TARBALL into $UNPACKED"
    [ -e "$UNPACKED/Sparkle.framework/Versions/B/Sparkle" ] ||
        fail "$TARBALL holds no Sparkle.framework"
    [ -x "$UNPACKED/bin/sign_update" ] || fail "$TARBALL holds no bin/sign_update"
fi
echo "$UNPACKED"
