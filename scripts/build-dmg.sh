#!/usr/bin/env bash
# Run after package-mac.sh. The updater keeps using the original ZIP.
# Build host: macOS 14+, Python 3.11+. NOTARIZE=0 for local testing.
set -euo pipefail
cd "$(dirname "$0")/.."

work="$(mktemp -d "$PWD/dist/.dmg.XXXXXXXX")"
trap 'rm -rf "$work"' EXIT
app="$work/ebobo.app"
dmg="$work/ebobo-mac.dmg"
unzip -q dist/ebobo-mac.zip -d "$work"
codesign --verify --deep --strict "$app"
# Use the actual app signer even if the keychain contains several teams.
identity="${SIGN_IDENTITY:-$(codesign -dv --verbose=4 "$app" 2>&1 | sed -n 's/^Authority=\(Developer ID Application: .*\)/\1/p')}"
if [ -z "$identity" ]; then
    echo 'ebobo.app has no Developer ID Application signature' >&2
    exit 1
fi

# Write Finder metadata offscreen, without opening a window or needing Automation access.
# Install only hash-pinned wheels into a disposable directory, not the host Python.
cat > "$work/requirements.txt" <<'EOF'
dmgbuild==2.0.0 --hash=sha256:3d4f33f3a0def7ae2a43701a40aa6ae341f90445433694abd4bc67aab779d2f8
ds-store==1.3.4 --hash=sha256:6d8ae662921846c96b03c244a92aab19a5b4fb3d9cada118fc83cace9250f049
mac-alias==2.2.4 --hash=sha256:c20f95f75d7f966dd8ea2f84c317d4ff4abee0db9cc8a13b454891c15aa04226
EOF
python3 -m pip --isolated install --quiet --disable-pip-version-check --only-binary=:all: \
    --require-hashes --target "$work/tools" -r "$work/requirements.txt"
PYTHONPATH="$work/tools" python3 - "$app" "$dmg" <<'PY'
import sys
from pathlib import Path
from dmgbuild import build_dmg

app, dmg = sys.argv[1:]
# A pixel arrow between the icons; leave labels and localization to Finder.
from struct import pack
from zlib import compress, crc32

def chunk(kind, data):
    return pack('>I', len(data)) + kind + data + pack('>I', crc32(kind + data))

width, height = 560, 264
paper = bytes.fromhex('f4f5f7')
ink = bytes.fromhex('465677')
row = b'\0' + paper * width
pixels = bytearray(row * height)
for y, pattern in enumerate(['        #', '         #', '          #', ' # # #######',
                             '          #', '         #', '        #']):
    for x, cell in enumerate(pattern):
        if cell == '#':
            for line in range(96 + y * 6, 102 + y * 6):
                start = line * len(row) + 1 + (241 + x * 6) * 3
                pixels[start:start + 18] = ink * 6
background = Path(dmg).with_name('install.png')
background.write_bytes(b'\x89PNG\r\n\x1a\n' +
    chunk(b'IHDR', pack('>IIBBBBB', width, height, 8, 2, 0, 0, 0)) +
    chunk(b'IDAT', compress(pixels)) + chunk(b'IEND', b''))

build_dmg(dmg, 'ebobo', settings={
    'files': [app],
    'symlinks': {'Applications': '/Applications'},
    'icon': str(Path(app) / 'Contents/Resources/ebobo.icns'),
    'background': str(background),
    'window_rect': ((180, 160), (width, height)),
    'icon_locations': {'ebobo.app': (136, 117), 'Applications': (424, 117)},
    'icon_size': 112,
    'text_size': 14,
})
PY

codesign --timestamp --sign "$identity" "$dmg"
codesign --verify --strict "$dmg"
if [ "${NOTARIZE:-1}" = 1 ]; then
    asc_profile="$HOME/.config/app-store-connect-mcp/config.toml"
    asc_get() { sed -n "s/^$1 = '\(.*\)'/\1/p" "$asc_profile" | head -n 1; }
    key="${ASC_KEY:-$(asc_get key_path)}"
    key_id="${ASC_KEY_ID:-$(asc_get key_id)}"
    issuer="${ASC_ISSUER:-$(asc_get issuer_id)}"
    xcrun notarytool submit "$dmg" --key "$key" --key-id "$key_id" --issuer "$issuer" --wait
    xcrun stapler staple "$dmg"
    spctl --assess --type open --context context:primary-signature --verbose "$dmg"
fi
mv -f "$dmg" dist/ebobo-mac.dmg
echo dist/ebobo-mac.dmg
