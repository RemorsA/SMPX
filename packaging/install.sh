#!/bin/sh
# Installs SMPX into ~/.local without sudo: the binary, the menu entry and the icon.
#   ./install.sh              install (over a previous one)
#   ./install.sh --uninstall  remove these three files (settings and data stay)
# The binary is taken from next to this script (release archive) or from $SMPX_BIN
# (packaging/install-local.sh after a build from source).
set -eu

here=$(cd "$(dirname "$0")" && pwd)
id=io.github.remorsa.smpx
data=${XDG_DATA_HOME:-$HOME/.local/share}
bin="$HOME/.local/bin/smpx"
desktop="$data/applications/$id.desktop"
icon="$data/icons/hicolor/scalable/apps/$id.svg"

refresh() {
    command -v update-desktop-database >/dev/null && update-desktop-database "$data/applications" || true
    command -v gtk-update-icon-cache >/dev/null && [ -f "$data/icons/hicolor/index.theme" ] \
        && gtk-update-icon-cache -q "$data/icons/hicolor" || true
}

if [ "${1:-}" = "--uninstall" ]; then
    rm -f "$bin" "$desktop" "$icon"
    refresh
    echo "removed: $bin, $desktop, $icon"
    exit 0
fi

install -Dm755 "${SMPX_BIN:-$here/smpx}" "$bin"
# Exec with the full path: not every launcher has ~/.local/bin in PATH. Arguments (%F - files from
# "Open with" in a file manager) stay.
mkdir -p "$(dirname "$desktop")"
sed "s|^Exec=smpx|Exec=$bin|" "$here/$id.desktop" > "$desktop.tmp"
mv "$desktop.tmp" "$desktop"
chmod 644 "$desktop"
install -Dm644 "$here/$id.svg" "$icon"
refresh
echo "installed: $bin"
