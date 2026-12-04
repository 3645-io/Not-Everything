#!/bin/sh
# Publishes one release candidate's or release's update: signs the notarized
# zip, adds the version to the channel's feed and uploads both. Run by
# scripts/release-macos.sh after the GitHub release; it can also be run
# alone on a finished release folder.
#
#   scripts/publish-update.sh [--publish] --channel rc|release --label LABEL \
#       --bundle-version BUILD --zip FILE --notes FILE --out DIR \
#       --sparkle DIR --appcast-tool FX_APPCAST
#   scripts/publish-update.sh --check-key --sparkle DIR --out DIR
#
# Without --publish it makes everything but the upload (signs the zip, writes
# the feed into DIR) and prints exactly what it would upload, in order,
# then what it would check. It never contacts the bucket: the only network
# access without --publish is a read of the current public feed.
#
# What it does:
#   1. Signs the zip with Sparkle's EdDSA key (bin/sign_update in --sparkle:
#      the key in the login keychain, or the file NE_SPARKLE_KEY_FILE names).
#   2. Reads the channel's current feed from the public host (a 404 means
#      none yet), adds this version's item first with fx-appcast (the
#      CHANGELOG entry in --notes is the item's notes, macOS 13 the
#      minimum) and signs the finished feed too (the app requires a signed
#      feed). The feed as it was is kept in DIR/appcast-before.xml: rolling
#      back is uploading that file again with the feed's headers.
#   3. With --publish: asks the bucket, never the public host, whether it
#      holds the zip (the CDN keeps a 404 it served, which would hide the
#      upload); refuses when it holds other bytes (a published version is
#      immutable), and skips the upload when it holds the same bytes, so a
#      publish that stopped after the zip can be run again to finish. Then
#      checks that the host serves the zip's bytes, uploads the feed last,
#      and checks that the host serves the same feed bytes with no-cache.
#
# The zip goes up first and the feed last, so the feed never names a file
# that isn't there.
#
# The bucket: a public R2 bucket served at https://updates.3645.io. The
# upload is the one function below, upload_object, marked OWNER SETS UP:
# it uses the AWS command-line tool against R2's S3 interface, with the
# bucket's endpoint and token from the owner's login keychain, never from
# the repository. Change only that function to use another tool.
#
# --check-key checks, before a release spends half an hour on notarization,
# that the signing key works and is the one whose public half
# scripts/sparkle-public-key.txt holds, which the app trusts: a key that
# doesn't match would make every installed app refuse every update.
#
# Never deletes, renames or moves anything.

set -eu

PUBLIC_BASE=https://updates.3645.io
RELEASE_ROOT=not-everything
PREVIEW_ROOT=not-everything/preview
ZIP_CACHE='public, max-age=31536000, immutable'
ZIP_TYPE=application/zip
FEED_CACHE='no-cache'
FEED_TYPE=application/xml
MIN_OS=13.0

ROOT=$(cd "$(dirname "$0")/.." && pwd)
KEY_FILE=$ROOT/scripts/sparkle-public-key.txt

usage() {
    cat >&2 <<'EOF'
usage: scripts/publish-update.sh [--publish] --channel rc|release --label LABEL --bundle-version BUILD
           --zip FILE --notes FILE --out DIR --sparkle DIR --appcast-tool FX_APPCAST
       scripts/publish-update.sh --check-key --sparkle DIR --out DIR
EOF
    exit 2
}

fail() {
    echo "publish-update: $*" >&2
    exit 1
}

step() {
    printf '\n== %s\n' "$*"
}

PUBLISH=0
CHECK_KEY=0
CHANNEL=
LABEL=
BUNDLE_VERSION=
ZIP=
NOTES=
OUT=
SPARKLE=
APPCAST_TOOL=
while [ "$#" -gt 0 ]; do
    case $1 in
    --publish) PUBLISH=1 ;;
    --check-key) CHECK_KEY=1 ;;
    --channel | --label | --bundle-version | --zip | --notes | --out | --sparkle | --appcast-tool)
        [ "$#" -ge 2 ] || usage
        case $2 in '' | -*) usage ;; esac
        case $1 in
        --channel) CHANNEL=$2 ;;
        --label) LABEL=$2 ;;
        --bundle-version) BUNDLE_VERSION=$2 ;;
        --zip) ZIP=$2 ;;
        --notes) NOTES=$2 ;;
        --out) OUT=$2 ;;
        --sparkle) SPARKLE=$2 ;;
        --appcast-tool) APPCAST_TOOL=$2 ;;
        esac
        shift
        ;;
    *) usage ;;
    esac
    shift
done

[ -n "$SPARKLE" ] && [ -n "$OUT" ] || usage
SIGN=$SPARKLE/bin/sign_update
[ -x "$SIGN" ] || fail "$SIGN is not there; run scripts/fetch-sparkle.sh"
[ -d "$OUT" ] || fail "$OUT is not a folder"

# Signs with the key in the keychain, or in the file NE_SPARKLE_KEY_FILE
# names (a base64 private key, as Sparkle exports it).
sign() {
    if [ -n "${NE_SPARKLE_KEY_FILE:-}" ]; then
        "$SIGN" --ed-key-file "$NE_SPARKLE_KEY_FILE" "$@"
    else
        "$SIGN" "$@"
    fi
}

# The public key in scripts/sparkle-public-key.txt: the first line that
# isn't a comment or blank; nothing while the owner hasn't set it.
public_key() {
    [ -f "$KEY_FILE" ] || return 0
    sed -e 's/[[:space:]]*$//' "$KEY_FILE" | grep -v -e '^#' -e '^$' | head -n 1 || true
}

# Stops unless the key works and matches the public key the app is built with.
check_key() {
    pub=$(public_key)
    [ -n "$pub" ] ||
        fail "scripts/sparkle-public-key.txt holds no key; the owner puts the public key there (the line Sparkle's generate_keys prints), and releases and release candidates are refused until then"
    printf '%s\n' "$pub" | grep -Eq '^[A-Za-z0-9+/]{43}=$' ||
        fail "scripts/sparkle-public-key.txt must hold the 44-character base64 public key"
    nonce=$OUT/key-check-$$.txt
    printf 'not-everything update key check %s\n' "$$" >"$nonce"
    sig=$(sign -p "$nonce") ||
        fail "cannot sign with the update key (is it in the login keychain, or is NE_SPARKLE_KEY_FILE set?)"
    openssl_cmd=${NE_OPENSSL:-openssl}
    "$openssl_cmd" pkeyutl -help 2>&1 | grep -q rawin ||
        fail "$openssl_cmd can't check Ed25519 signatures; install OpenSSL 3 or later (Homebrew's openssl) or set NE_OPENSSL to it"
    printf '%s' "$sig" | base64 -d >"$nonce.sig" || fail "the signature is not base64"
    # An Ed25519 public key is the 12 bytes of its DER header and the 32 of the key.
    { printf '\060\052\060\005\006\003\053\145\160\003\041\000'; printf '%s' "$pub" | base64 -d; } >"$nonce.der"
    "$openssl_cmd" pkey -pubin -inform DER -in "$nonce.der" -out "$nonce.pem" ||
        fail "scripts/sparkle-public-key.txt is not an Ed25519 public key"
    "$openssl_cmd" pkeyutl -verify -pubin -inkey "$nonce.pem" -rawin -in "$nonce" -sigfile "$nonce.sig" >/dev/null ||
        fail "the update signing key does not match scripts/sparkle-public-key.txt: apps built with that public key would refuse every update it signs"
    echo "The update signing key matches scripts/sparkle-public-key.txt"
}

if [ "$CHECK_KEY" -eq 1 ]; then
    check_key
    exit 0
fi

[ -n "$CHANNEL" ] && [ -n "$LABEL" ] && [ -n "$BUNDLE_VERSION" ] && [ -n "$ZIP" ] &&
    [ -n "$NOTES" ] && [ -n "$APPCAST_TOOL" ] || usage
case $CHANNEL in
release)
    CHANNEL_ROOT=$RELEASE_ROOT
    FEED_TITLE=Not-Everything
    ;;
rc)
    CHANNEL_ROOT=$PREVIEW_ROOT
    FEED_TITLE='Not-Everything Preview'
    ;;
*) fail "--channel is rc or release: a beta has no update feed" ;;
esac
[ -f "$ZIP" ] || fail "$ZIP is not a file"
[ -f "$NOTES" ] || fail "$NOTES is not a file"
[ -x "$APPCAST_TOOL" ] || fail "$APPCAST_TOOL is not there; build fx-bench's fx-appcast"

ZIP_NAME=$(basename "$ZIP")
ZIP_KEY=$CHANNEL_ROOT/releases/$LABEL/$ZIP_NAME
FEED_KEY=$CHANNEL_ROOT/appcast.xml
ZIP_URL=$PUBLIC_BASE/$ZIP_KEY
FEED_URL=$PUBLIC_BASE/$FEED_KEY
FEED=$OUT/appcast.xml
BEFORE=$OUT/appcast-before.xml

[ ! -e "$FEED" ] || fail "$FEED already exists; pick a new folder"

# A shell word for $1, quoted only when it needs to be.
shell_word() {
    case $1 in
    '' | *[!A-Za-z0-9_./:=@+,-]*) printf "'%s'" "$(printf '%s' "$1" | sed "s/'/'\\\\''/g")" ;;
    *) printf '%s' "$1" ;;
    esac
}

# ---------------------------------------------------------------------------
# OWNER SETS UP: the upload. The one place that talks to the bucket.
#
# upload_object FILE KEY CONTENT_TYPE CACHE_CONTROL puts FILE at KEY in the
# bucket with those two headers; with --publish it runs, without it only
# prints the command. It uses the AWS command-line tool against Cloudflare
# R2's S3 interface. The bucket's endpoint and a token limited to the bucket
# come from the owner's login keychain, never from the repository or GitHub:
# three generic passwords of the service not-everything-r2, with the
# accounts
#   endpoint           https://<account id>.r2.cloudflarestorage.com
#   access-key-id      the token's access key ID
#   secret-access-key  the token's secret access key
# NE_UPDATES_ENDPOINT overrides the endpoint, NE_UPDATES_PROFILE names an AWS
# credentials profile to use instead of the keychain's token, and
# NE_UPDATES_BUCKET overrides the bucket's name. Replace this function's body
# to use another tool.
# ---------------------------------------------------------------------------
UPDATES_BUCKET=${NE_UPDATES_BUCKET:-not-everything-updates}
KEYCHAIN_SERVICE=${NE_UPDATES_KEYCHAIN_SERVICE:-not-everything-r2}

# The keychain's generic password for the account $1, or nothing.
keychain_item() {
    security find-generic-password -s "$KEYCHAIN_SERVICE" -a "$1" -w 2>/dev/null || true
}

# The bucket's endpoint: NE_UPDATES_ENDPOINT, or with --publish the
# keychain's; nothing for a dry run without NE_UPDATES_ENDPOINT.
bucket_endpoint() {
    if [ -n "${NE_UPDATES_ENDPOINT:-}" ]; then
        printf '%s\n' "$NE_UPDATES_ENDPOINT"
    elif [ "$PUBLISH" -eq 1 ]; then
        keychain_item endpoint
    fi
}

# Runs the AWS command "$@" with the bucket's token: the profile
# NE_UPDATES_PROFILE names (already among the arguments), or the keychain's.
# R2 takes the region "auto", and checksums only where S3 requires them.
bucket_run() {
    if [ -n "${NE_UPDATES_PROFILE:-}" ]; then
        AWS_DEFAULT_REGION=auto AWS_REQUEST_CHECKSUM_CALCULATION=when_required \
            AWS_RESPONSE_CHECKSUM_VALIDATION=when_required "$@"
    else
        key_id=$(keychain_item access-key-id)
        secret=$(keychain_item secret-access-key)
        [ -n "$key_id" ] && [ -n "$secret" ] ||
            fail "--publish needs the bucket's token: the keychain items $KEYCHAIN_SERVICE (accounts access-key-id and secret-access-key), or a profile in NE_UPDATES_PROFILE"
        AWS_ACCESS_KEY_ID=$key_id AWS_SECRET_ACCESS_KEY=$secret AWS_DEFAULT_REGION=auto \
            AWS_REQUEST_CHECKSUM_CALCULATION=when_required \
            AWS_RESPONSE_CHECKSUM_VALIDATION=when_required "$@"
    fi
}

upload_object() {
    endpoint=$(bucket_endpoint)
    set -- aws s3api put-object \
        --endpoint-url "${endpoint:-https://ACCOUNT_ID.r2.cloudflarestorage.com}" \
        --bucket "$UPDATES_BUCKET" \
        --key "$2" --body "$1" --content-type "$3" --cache-control "$4"
    if [ -n "${NE_UPDATES_PROFILE:-}" ]; then
        set -- "$@" --profile "$NE_UPDATES_PROFILE"
    fi
    if [ "$PUBLISH" -eq 1 ]; then
        [ -n "$endpoint" ] ||
            fail "--publish needs the bucket's endpoint: the keychain item $KEYCHAIN_SERVICE (account endpoint), or NE_UPDATES_ENDPOINT"
        bucket_run "$@" >/dev/null || fail "the upload of $2 failed"
    else
        for word in "$@"; do
            printf ' %s' "$(shell_word "$word")"
        done
        printf '\n'
    fi
}

# bucket_object KEY prints the size and the MD5 of the object at KEY in the
# bucket ("5044367 b63dfb15...": a single-part upload's ETag is its MD5), or
# nothing when the bucket has none, and stops on any other answer. Only with
# --publish: a dry run never contacts the bucket. It asks the bucket, never
# the public host: the CDN in front of the host keeps a 404 it served, so a
# look at the public URL before the upload hid the new file from the check
# after it, and from every download (0.7.0-RC-1's publish stopped on that).
bucket_object() {
    bo_key=$1
    endpoint=$(bucket_endpoint)
    [ -n "$endpoint" ] ||
        fail "--publish needs the bucket's endpoint: the keychain item $KEYCHAIN_SERVICE (account endpoint), or NE_UPDATES_ENDPOINT"
    set -- aws s3api head-object --endpoint-url "$endpoint" --bucket "$UPDATES_BUCKET" \
        --key "$bo_key" --query '[ContentLength, ETag]' --output text
    if [ -n "${NE_UPDATES_PROFILE:-}" ]; then
        set -- "$@" --profile "$NE_UPDATES_PROFILE"
    fi
    bo_err=$OUT/bucket-object-$$.err
    if bo_said=$(bucket_run "$@" 2>"$bo_err"); then
        # The tool's text: the size, a tab, and the ETag in quotes.
        printf '%s\n' "$bo_said" | tr -d '"' |
            awk 'NF == 2 && $1 ~ /^[0-9]+$/ { print $1, $2; found = 1; exit } END { exit !found }' ||
            fail "cannot read the bucket's answer about $bo_key: $bo_said"
        return 0
    fi
    ! grep -q -e '(404)' -e 'Not Found' "$bo_err" ||
        return 0
    fail "cannot ask the bucket whether it holds $bo_key: $(tail -n 1 "$bo_err")"
}

# The HTTP status of $1, fetched into $2, with the headers in $2.headers.
fetch() {
    curl --silent --show-error --location --max-time 60 --output "$2" \
        --dump-header "$2.headers" --write-out '%{http_code}' "$1"
}

# Stops unless the host serves $1's bytes at the URL $2, with the cache header
# $3 (a substring of Cache-Control; empty to skip). The host may take a moment.
check_served() {
    tries=1
    while :; do
        code=$(fetch "$2" "$OUT/served-$$") || code=000
        if [ "$code" = 200 ] && cmp -s "$1" "$OUT/served-$$" &&
            { [ -z "$3" ] || grep -i '^cache-control:' "$OUT/served-$$.headers" | grep -q -i -F "$3"; }; then
            echo "The host serves $2 as uploaded ($3)"
            return 0
        fi
        [ "$tries" -lt 6 ] || fail "the host does not serve the new bytes of $2 (status $code, or other bytes, or no \"$3\" cache header)"
        tries=$((tries + 1))
        sleep "${NE_UPDATES_RETRY_SLEEP:-10}"
    done
}

step "Sign the zip"
SIG=$(sign -p "$ZIP") || fail "cannot sign $ZIP with the update key"
[ -n "$SIG" ] || fail "no signature for $ZIP"
LENGTH=$(stat -f %z "$ZIP") || fail "cannot read the size of $ZIP"
echo "$ZIP_NAME: $LENGTH bytes, signed"

step "Add $LABEL to the feed $FEED_URL"
code=$(fetch "$FEED_URL" "$BEFORE") || code=000
OLD=
case $code in
200)
    OLD=$BEFORE
    echo "The current feed is kept as $BEFORE"
    ;;
404) echo "The host has no feed yet; this starts it" ;;
*)
    [ "$PUBLISH" -eq 0 ] || fail "cannot read the current feed $FEED_URL (status $code); nothing was uploaded"
    echo "Cannot read the current feed (status $code): this dry run starts a new one; --publish would stop here"
    ;;
esac
set -- --feed-title "$FEED_TITLE" --title "$FEED_TITLE $LABEL" --version "$BUNDLE_VERSION" \
    --short-version "$LABEL" --url "$ZIP_URL" --length "$LENGTH" --signature "$SIG" \
    --notes "$NOTES" --min-os "$MIN_OS" --out "$FEED"
[ -z "$OLD" ] || set -- "$@" --feed "$OLD"
"$APPCAST_TOOL" "$@" || fail "fx-appcast could not add $LABEL to the feed"
# The app requires a signed feed: this adds the signature to the file.
sign "$FEED" >/dev/null || fail "cannot sign the feed $FEED"
echo "The signed feed: $FEED"

step "Upload, in this order"
[ "$PUBLISH" -eq 1 ] || echo "Not uploaded (no --publish). It would run, in this order:"
ZIP_HELD=
if [ "$PUBLISH" -eq 1 ]; then
    # The bucket, not the public host (bucket_object says why).
    held=$(bucket_object "$ZIP_KEY") || exit 1
    if [ -n "$held" ]; then
        [ "$held" = "$LENGTH $(/sbin/md5 -q "$ZIP")" ] ||
            fail "the bucket already holds $ZIP_KEY with other bytes; a published version is immutable, so nothing was uploaded"
        ZIP_HELD=1
    fi
fi
echo "1. the zip, immutable:"
if [ -n "$ZIP_HELD" ]; then
    echo "The bucket already holds this zip, byte for byte (a publish that stopped after uploading it); not uploaded again"
elif [ "$PUBLISH" -eq 1 ]; then
    upload_object "$ZIP" "$ZIP_KEY" "$ZIP_TYPE" "$ZIP_CACHE"
else
    echo "   first ask the bucket for $ZIP_KEY: the same bytes skip the upload, other bytes stop the publish"
    upload_object "$ZIP" "$ZIP_KEY" "$ZIP_TYPE" "$ZIP_CACHE"
fi
if [ "$PUBLISH" -eq 1 ]; then
    check_served "$ZIP" "$ZIP_URL" immutable
else
    echo "   then check that $ZIP_URL serves the same bytes"
fi
echo "2. the feed, last, never cached:"
upload_object "$FEED" "$FEED_KEY" "$FEED_TYPE" "$FEED_CACHE"
if [ "$PUBLISH" -eq 1 ]; then
    check_served "$FEED" "$FEED_URL" no-cache
    echo "Published $LABEL. To roll back, upload ${OLD:-the previous feed} again as $FEED_KEY with Cache-Control: $FEED_CACHE"
else
    echo "   then check that $FEED_URL serves the same feed, with Cache-Control: $FEED_CACHE"
    echo "To roll back after --publish: upload ${OLD:-the previous feed} again as $FEED_KEY with Cache-Control: $FEED_CACHE"
fi
