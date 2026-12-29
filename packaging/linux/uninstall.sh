#!/usr/bin/env bash
# Remove installed files only. ROMs, saves, settings and portable copies stay put.
set -euo pipefail
dest="${HOME:?}/Applications/ebobo"
apps="${XDG_DATA_HOME:-$HOME/.local/share}/applications"
config="${XDG_CONFIG_HOME:-$HOME/.config}"
if [[ ! -f $dest/uninstall.sh ]]; then
    echo 'No installed copy of ebobo found.'
    exit 0
fi

# Desktop Mode also copies the launcher to the desktop. Leave edited copies alone.
desk="$(xdg-user-dir DESKTOP 2>/dev/null || true)"
if [[ -z $desk || $desk == "$HOME" ]]; then desk="$HOME/Desktop"; fi
if cmp -s "$apps/ebobo.desktop" "$desk/ebobo.desktop"; then
    rm -f "$desk/ebobo.desktop"
fi
rm -f "$apps/ebobo.desktop" "$apps/ebobo-invite.desktop"
# xdg-mime has no unset command. Remove only our handler, retaining other choices.
for file in "$config/mimeapps.list" "$config"/*-mimeapps.list "$apps/mimeapps.list" "$apps/defaults.list"; do
    [[ -f $file && -w $file ]] || continue
    if grep -Eq '^x-scheme-handler/ebobo=(.*;)?ebobo-invite\.desktop(;|$)' "$file"; then
        sed --follow-symlinks -Ei '/^x-scheme-handler\/ebobo=/ {
            s/(=|;)ebobo-invite\.desktop(;|$)/\1/
            /^x-scheme-handler\/ebobo=$/d
        }' "$file"
    fi
done
if command -v update-desktop-database >/dev/null && [[ -d $apps ]]; then
    update-desktop-database "$apps" || echo 'Could not refresh desktop entries.' >&2
fi
if [[ -f $dest/.added-to-steam ]]; then
    echo 'In Steam, right-click ebobo and choose Manage → Remove non-Steam game from your library.'
fi
rm -f "$dest/ebobo" "$dest/ebobo.png" "$dest/.added-to-steam" "$dest/uninstall.sh" "$dest/LICENSE"
rmdir --ignore-fail-on-non-empty "$dest"
echo 'ebobo uninstalled. ROMs, saves and settings were kept.'
