#!/usr/bin/env bash
# Builds the Linux binary for the version in Cargo.toml and publishes it as a
# Codeberg release, with the commits since the previous release as notes.
#
# Before running: bump the version in Cargo.toml, commit, then
#   git tag vX.Y.Z && git push && git push origin vX.Y.Z
#
# Usage: CODEBERG_TOKEN=<token> ./release.sh
# The token needs write access to repositories (Codeberg → Settings →
# Applications → Access tokens).
#
# Builds in a Debian bookworm container (via podman): its older glibc lets
# the binary run on more distros than building on a newer system would.

set -euo pipefail
cd "$(dirname "$0")"

die() {
    echo "release.sh: $*" >&2
    exit 1
}

: "${CODEBERG_TOKEN:?set CODEBERG_TOKEN to a Codeberg access token}"
API=https://codeberg.org/api/v1
REPO=$(git remote get-url origin | sed -E 's#^.*codeberg\.org[:/]##; s#\.git$##')
VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -n 1)
TAG=v$VERSION
NAME=tagallery-$TAG-x86_64-linux

# Calls the Codeberg API; the token goes in through a file descriptor so it
# doesn't show up in the process list.
api() {
    curl --silent --show-error --fail-with-body \
        -H @<(printf 'Authorization: token %s\n' "$CODEBERG_TOKEN") "$@"
}

# ------------------------------------------------------------------ checks

[ -z "$(git status --porcelain)" ] || die "the working tree has uncommitted changes"
git rev-parse -q --verify "refs/tags/$TAG" >/dev/null \
    || die "tag $TAG doesn't exist (Cargo.toml says $VERSION); create it with: git tag $TAG"
[ "$(git rev-parse "$TAG^{commit}")" = "$(git rev-parse HEAD)" ] \
    || die "tag $TAG doesn't point at the current commit"
remote_tag=$(git ls-remote --tags origin "refs/tags/$TAG" | cut -f1)
[ -n "$remote_tag" ] || die "tag $TAG isn't on Codeberg yet; push it with: git push origin $TAG"
[ "$remote_tag" = "$(git rev-parse "$TAG")" ] || die "tag $TAG on Codeberg differs from the local one"
status=$(api -o /dev/null -w '%{http_code}' "$API/repos/$REPO/releases/tags/$TAG" || true)
[ "$status" = 404 ] || die "Codeberg already has a release for $TAG (or the API failed: HTTP $status)"

# ------------------------------------------------------------------- build

echo "Building $TAG…"
podman run --rm \
    -v "$PWD":/src -w /src \
    -v tagallery-cargo-registry:/usr/local/cargo/registry \
    -e CARGO_TARGET_DIR=target/bookworm \
    docker.io/library/rust:bookworm \
    sh -c 'cargo test --release --locked && cargo build --release --locked'

rm -rf "dist/$NAME" "dist/$NAME.tar.gz" "dist/$NAME.tar.gz.sha256"
mkdir -p "dist/$NAME"
cp target/bookworm/release/tagallery README.md \
    assets/tagallery.desktop assets/tagallery.svg assets/tagallery.png "dist/$NAME/"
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
id=$(api -X POST -H 'Content-Type: application/json' -d "$release" \
    "$API/repos/$REPO/releases" | jq -r .id)

for file in "dist/$NAME.tar.gz" "dist/$NAME.tar.gz.sha256"; do
    echo "Uploading $(basename "$file")…"
    api -X POST -F "attachment=@$file" \
        "$API/repos/$REPO/releases/$id/assets?name=$(basename "$file")" >/dev/null
done

echo "Done: https://codeberg.org/$REPO/releases/tag/$TAG"
