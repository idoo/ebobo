#!/usr/bin/env bash
# Build once for x86_64 Linux desktops and Steam Deck (also works on Apple Silicon).
set -euo pipefail
cd "$(dirname "$0")/.."

image=ebobo-linux-build
docker build --platform linux/amd64 -t "$image" packaging/linux

# Target dir and cargo registry live in named volumes: fast, and Linux artifacts
# never mix with the host's target/.
docker run --rm --platform linux/amd64 \
    -v "$PWD":/src \
    -v ebobo-linux-target:/target \
    -v ebobo-linux-cargo:/usr/local/cargo/registry \
    -e CARGO_TARGET_DIR=/target \
    "$image" \
    sh -c 'cargo build --release -p ebobo --locked && mkdir -p /src/dist/linux && cp /target/release/ebobo /src/dist/linux/ebobo && strip /src/dist/linux/ebobo'

# macOS bsdtar otherwise embeds provenance metadata that GNU tar warns about.
tar_flags=(--no-xattrs)
if [[ $OSTYPE == darwin* ]]; then
    tar_flags+=(--no-mac-metadata)
fi

pack() {
    local name=$1 archive=$2 stage="dist/$1"
    rm -rf "$stage"
    mkdir -p "$stage"
    install -m 755 dist/linux/ebobo packaging/linux/uninstall.sh "$stage/"
    install -m 644 packaging/icon/ebobo.png README.md LICENSE "$stage/"
    if [[ $name == ebobo-steamdeck ]]; then
        install -m 755 packaging/linux/install-steamdeck.sh "$stage/install.sh"
        install -m 755 packaging/linux/install-linux.sh "$stage/"
        mkdir -p "$stage/steam"
        cp packaging/steam/*.png "$stage/steam/"
    else
        install -m 755 packaging/linux/install-linux.sh "$stage/install.sh"
    fi
    COPYFILE_DISABLE=1 tar "${tar_flags[@]}" -czf "dist/$archive" -C dist "$name"
}

pack ebobo-linux ebobo-linux-x86_64.tar.gz
# The online installer and the in-app updater expect this archive and directory.
pack ebobo-steamdeck ebobo-steamdeck.tar.gz
cp packaging/linux/install-online.sh dist/install-steamdeck.sh
echo "dist/ebobo-linux-x86_64.tar.gz dist/ebobo-steamdeck.tar.gz dist/install-steamdeck.sh"
