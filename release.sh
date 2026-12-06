#!/usr/bin/env bash
# Builds the Linux binary for a version tag and publishes it as a Codeberg
# release, with the commits since the previous release as notes.
#
# Before running: bump the version in Cargo.toml, commit, then
#   git tag vX.Y.Z && git push && git push origin vX.Y.Z
#
# Usage: CODEBERG_TOKEN=<token> ./release.sh [vX.Y.Z]
# The tag defaults to the version in Cargo.toml. The build uses the files as
# they are in the tag, not the working tree.
# The token needs write access to repositories (Codeberg → Settings →
# Applications → Access tokens).
#
# Builds in the distrobox container named by RELEASE_BOX (default: ubuntu20),
# an Ubuntu 20.04 box with build-essential and Rust installed by rustup under
# /opt/rust. Building against its glibc (2.31) lets the binary run on Ubuntu
# 20.04, Debian 11, Fedora 32, RHEL 9 and anything newer. (A static musl
# build isn't possible: the GUI loads the system's Wayland, X11 and OpenGL
# libraries at runtime, which a static binary can't.)

set -euo pipefail
cd "$(dirname "$0")"

die() {
    echo "release.sh: $*" >&2
    exit 1
}

: "${CODEBERG_TOKEN:?set CODEBERG_TOKEN to a Codeberg access token}"
API=https://codeberg.org/api/v1
REPO=$(git remote get-url origin | sed -E 's#^.*codeberg\.org[:/]##; s#\.git$##')
cargo_version() { sed -n 's/^version = "\(.*\)"/\1/p' | head -n 1; }
TAG=${1:-v$(cargo_version <Cargo.toml)}
SRC=target/release-src/$TAG
BOX=${RELEASE_BOX:-ubuntu20}
GLIBC=2.31
BIN=target/$BOX/release/tagallery
NAME=tagallery-$TAG-x86_64-linux

# Calls the Codeberg API and prints the response body. On an HTTP error,
# shows Codeberg's message (plus `hint`, if set) and fails.
# The token goes in through a file descriptor so it doesn't show up in the
# process list.
api() {
    local response status body
    response=$(curl --silent --show-error -w '\n%{http_code}' \
        -H @<(printf 'Authorization: token %s\n' "$CODEBERG_TOKEN") "$@") \
        || die "couldn't reach Codeberg"
    status=${response##*$'\n'}
    body=${response%$'\n'*}
    if [ "$status" -ge 400 ]; then
        message=$(jq -r '.message // empty' <<<"$body" 2>/dev/null || true)
        die "Codeberg answered HTTP $status: ${message:-$body}${hint:+$'\n'$hint}"
    fi
    printf '%s' "$body"
}

# Only the HTTP status of a GET request.
api_status() {
    curl --silent -o /dev/null -w '%{http_code}' \
        -H @<(printf 'Authorization: token %s\n' "$CODEBERG_TOKEN") "$1" || true
}

no_write="A 404 here usually means the token can't write to the repository: give it
\"Read and write\" access to Repository (Codeberg → Settings → Applications)."

# ------------------------------------------------------------------ checks

git rev-parse -q --verify "refs/tags/$TAG" >/dev/null \
    || die "tag $TAG doesn't exist; create it with: git tag $TAG"
tagged=$(git show "$TAG:Cargo.toml" | cargo_version)
[ "v$tagged" = "$TAG" ] || die "Cargo.toml in $TAG says version $tagged"
remote_tag=$(git ls-remote --tags origin "refs/tags/$TAG" | cut -f1)
[ -n "$remote_tag" ] || die "tag $TAG isn't on Codeberg yet; push it with: git push origin $TAG"
[ "$remote_tag" = "$(git rev-parse "$TAG")" ] || die "tag $TAG on Codeberg differs from the local one"
repo_info=$(hint="A 401 means Codeberg doesn't accept the token; check CODEBERG_TOKEN." \
    api "$API/repos/$REPO")
[ "$(jq -r .has_releases <<<"$repo_info")" = true ] \
    || die "releases are turned off for $REPO; enable them in the repository's settings on Codeberg"
status=$(api_status "$API/repos/$REPO/releases/tags/$TAG")
[ "$status" = 404 ] || die "Codeberg already has a release for $TAG (or the API failed: HTTP $status)"

# ------------------------------------------------------------------- build

echo "Building $TAG…"
rm -rf "$SRC"
mkdir -p "$SRC"
git archive "$TAG" | tar -x -C "$SRC"
distrobox enter "$BOX" -- env -C "$PWD/$SRC" CARGO_TARGET_DIR="$PWD/target/$BOX" \
    RUSTUP_HOME=/opt/rust/rustup CARGO_HOME=/opt/rust/cargo \
    PATH="/opt/rust/cargo/bin:/usr/bin:/bin" \
    sh -c 'cargo test --release --locked && cargo build --release --locked'

# Make sure no newer glibc symbol slipped in.
newest=$(objdump -T "$BIN" | grep -o 'GLIBC_[0-9.]*' | sort -uV | tail -n 1)
[ "$(printf '%s\n' "$newest" "GLIBC_$GLIBC" | sort -V | tail -n 1)" = "GLIBC_$GLIBC" ] \
    || die "the binary needs $newest, newer than GLIBC_$GLIBC"

rm -rf "dist/$NAME" "dist/$NAME.tar.gz" "dist/$NAME.tar.gz.sha256"
mkdir -p "dist/$NAME"
cp "$BIN" "$SRC/README.md" "$SRC/LICENSE" \
    "$SRC"/assets/tagallery.{desktop,svg,png} "dist/$NAME/"
tar -C dist -czf "dist/$NAME.tar.gz" "$NAME"
(cd dist && sha256sum "$NAME.tar.gz" >"$NAME.tar.gz.sha256")

# ----------------------------------------------------------------- publish

if previous=$(git describe --tags --abbrev=0 --match 'v*' "$TAG^" 2>/dev/null); then
    notes="Changes since $previous:"$'\n\n'$(git log --format='- %s' "$previous..$TAG")
else
    notes="First release."
fi

echo "Creating the release on Codeberg…"
release=$(jq -n --arg tag "$TAG" --arg notes "$notes" '{tag_name: $tag, name: $tag, body: $notes}')
created=$(hint=$no_write api -X POST -H 'Content-Type: application/json' -d "$release" \
    "$API/repos/$REPO/releases")
id=$(jq -r .id <<<"$created")

for file in "dist/$NAME.tar.gz" "dist/$NAME.tar.gz.sha256"; do
    echo "Uploading $(basename "$file")…"
    hint=$no_write api -X POST -F "attachment=@$file" \
        "$API/repos/$REPO/releases/$id/assets?name=$(basename "$file")" >/dev/null
done

echo "Done: https://codeberg.org/$REPO/releases/tag/$TAG"
