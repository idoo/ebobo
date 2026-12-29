#!/usr/bin/env bash
# Shared with Steam Deck: keep the executable path stable for Steam and self-updates.
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
dest="${HOME:?}/Applications/ebobo"
apps="${XDG_DATA_HOME:-$HOME/.local/share}/applications"
if [[ $HOME != /* || $HOME == *[$'\r\n']* ]]; then
    echo 'Cannot create a desktop entry for this HOME path.' >&2
    exit 1
fi

mkdir -p "$dest" "$apps" "$HOME/ROMs"
# Stage beside the destination so even a running copy can be upgraded atomically.
stage="$(mktemp -d "$dest/.install.XXXXXXXX")"
trap 'rm -rf "$stage"' EXIT
install -m 755 "$here/ebobo" "$here/uninstall.sh" "$stage/"
install -m 644 "$here/ebobo.png" "$here/LICENSE" "$stage/"
version="$("$stage/ebobo" --version)"
mv -f "$stage/ebobo" "$stage/ebobo.png" "$stage/uninstall.sh" "$stage/LICENSE" "$dest/"

# Exec has two escaping layers (desktop string, then quoted argument) and field codes.
icon="$(printf '%s' "$dest/ebobo.png" | sed 's/\\/\\\\/g')"
exe="$(printf '%s' "$dest/ebobo" | sed 's/[\\"`$]/\\&/g; s/\\/\\\\/g; s/%/%%/g')"
# Keep field codes out of the launcher that Steam imports. A menu launch has no URL.
cat > "$stage/ebobo.desktop" <<EOF
[Desktop Entry]
Type=Application
Name=ebobo
Comment=NES and Mega Drive online with friends
Exec="$exe"
Icon=$icon
Terminal=false
Categories=Game;Emulator;
EOF
cat > "$stage/ebobo-invite.desktop" <<EOF
[Desktop Entry]
Type=Application
Name=ebobo
NoDisplay=true
Exec="$exe" --invite %u
Icon=$icon
Terminal=false
MimeType=x-scheme-handler/ebobo;
EOF
install -m 755 "$stage/ebobo.desktop" "$apps/"
install -m 644 "$stage/ebobo-invite.desktop" "$apps/"
if command -v update-desktop-database >/dev/null; then
    update-desktop-database "$apps" || echo 'Could not refresh desktop entries.' >&2
fi
if command -v xdg-mime >/dev/null; then
    xdg-mime default ebobo-invite.desktop x-scheme-handler/ebobo || echo 'Could not register ebobo links.' >&2
elif ! command -v update-desktop-database >/dev/null; then
    echo 'Install xdg-utils and run this installer again to register ebobo links.' >&2
fi

echo "$version installed to $dest"
echo "Put NES or Mega Drive ROMs (.nes .md .gen .zip) into ~/ROMs (or EmuDeck's Emulation/roms)."
printf 'To uninstall: %q\n' "$dest/uninstall.sh"
