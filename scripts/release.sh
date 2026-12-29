#!/usr/bin/env bash
# Publishes a release: [RELEASE_NOTES=whats-new.md] scripts/release.sh v0.2.0
# RELEASE_NOTES names a Markdown file with what is new; it goes above the install steps.
# LOCAL_ONLY=1 scripts/release.sh vX.Y.Z builds HEAD into dist/ without publishing.
# Builds installers and updater archives from a clean snapshot of HEAD,
# then creates the GitHub release with stable asset names so these links always work:
#   https://github.com/idoo/ebobo/releases/latest/download/ebobo-mac.zip
#   https://github.com/idoo/ebobo/releases/latest/download/ebobo-steamdeck.tar.gz
#   https://github.com/idoo/ebobo/releases/latest/download/ebobo-windows.zip
#   https://github.com/idoo/ebobo/releases/latest/download/install-steamdeck.sh
set -euo pipefail
cd "$(dirname "$0")/.."

tag="${1:?usage: scripts/release.sh vX.Y.Z}"
version="${tag#v}"
cargo_version="$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -n 1)"
[ "$version" = "$cargo_version" ] || { echo "Cargo.toml version is $cargo_version, tag says $version" >&2; exit 1; }
# The build uses a `git archive` of HEAD, so uncommitted edits never reach a release; still
# refuse by default so nobody tags a commit that is missing work. ALLOW_DIRTY=1 overrides.
if [ -z "${ALLOW_DIRTY:-}" ] && [ -n "$(git status --porcelain --untracked-files=no)" ]; then
    echo "commit your changes first (or ALLOW_DIRTY=1 to release HEAD anyway)" >&2; exit 1
fi

revision="$(git rev-parse HEAD)"

src="$(mktemp -d)"
trap 'rm -rf "$src"' EXIT
# -m: extracted files get the current time. `git archive` stamps them with the commit time,
# and cargo skips rebuilding sources that look older than its cached artifacts.
git archive "$revision" | tar -x -m -C "$src"
# Reuse the warm build cache outside the snapshot (evaluated here, before the cd).
cache="${CARGO_TARGET_DIR:-$PWD/target-pkg}"
(cd "$src" && CARGO_TARGET_DIR="$cache" scripts/package-mac.sh)
(cd "$src" && scripts/build-dmg.sh)
(cd "$src" && scripts/build-linux.sh)
(cd "$src" && scripts/build-windows.sh)

# Gate: nothing game-derived in the downloads.
(
    cd "$src/dist"
    unzip -Z1 ebobo-mac.zip
    tar -tzf ebobo-steamdeck.tar.gz
    tar -tzf ebobo-linux-x86_64.tar.gz
    unzip -Z1 ebobo-windows.zip
) > "$src/contents"
if grep -i -E '\.(nes|chr|zip|md|gen|smd|bin)$' "$src/contents" | grep -v -E 'README\.md$'; then
    echo "a ROM or tile file ended up in a download, refusing" >&2
    exit 1
fi

# Checksums the in-app updater verifies downloads against (`shasum -a 256` format, bare names).
assets=(ebobo-mac.dmg ebobo-mac.zip ebobo-setup.exe ebobo-windows.zip ebobo-linux-x86_64.tar.gz ebobo-steamdeck.tar.gz install-steamdeck.sh)
(cd "$src/dist" && shasum -a 256 "${assets[@]}" > SHA256SUMS)
if [ "${LOCAL_ONLY:-0}" = 1 ]; then
    out="$PWD/dist"
    mkdir -p "$out"
    (cd "$src/dist" && cp "${assets[@]}" SHA256SUMS "$out/")
    exit 0
fi
# Publish only the revision we built. Reject moved tags and concurrent main updates.
if git rev-parse -q --verify "refs/tags/$tag" >/dev/null; then
    [ "$(git rev-parse "refs/tags/$tag^{commit}")" = "$revision" ] || { echo "$tag points to a different commit" >&2; exit 1; }
else
    git tag -a "$tag" "$revision" -m "ebobo $version"
fi
git -c credential.helper='!gh auth git-credential' push -q --atomic origin "$revision:refs/heads/main" "refs/tags/$tag"

notes="$(mktemp)"
if [ -n "${RELEASE_NOTES:-}" ]; then
    cat "$RELEASE_NOTES" > "$notes"
    printf '\n' >> "$notes"
fi
cat >> "$notes" <<EOF
**Mac** (macOS 11+): open \`ebobo-mac.dmg\` and drag ebobo to Applications.

**Windows** (10 or later, 64-bit): run \`ebobo-setup.exe\`. The ZIP is a portable alternative.

**Linux** (x86_64): extract \`ebobo-linux-x86_64.tar.gz\` and run \`bash ebobo-linux/install.sh\`.

**Steam Deck**: in Desktop Mode open Konsole and run
\`\`\`
curl -sL https://github.com/idoo/ebobo/releases/latest/download/install-steamdeck.sh | bash
\`\`\`

ebobo updates itself after that. No games included, bring your own ROMs.
EOF
(cd "$src/dist" && gh release create "$tag" --repo idoo/ebobo --title "ebobo $version" --notes-file "$notes" \
    "${assets[@]}" SHA256SUMS)
rm -f "$notes"
echo "released $tag"
