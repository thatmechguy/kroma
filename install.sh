#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
BIN_DIR="${HOME}/.local/bin"
DATA_DIR="${XDG_DATA_HOME:-${HOME}/.local/share}"
APPS_DIR="${DATA_DIR}/applications"
ICONS_DIR="${DATA_DIR}/icons/hicolor"
DESKTOP_FILE="${APPS_DIR}/dev.kroma.ThemeSwitcher.desktop"
ENABLE_WATCHER=0

for arg in "$@"; do
    case "$arg" in
        --enable-watcher) ENABLE_WATCHER=1 ;;
        -h|--help)
            echo "Usage: ./install.sh [--enable-watcher]"
            echo "Builds Kroma in release mode, installs the binary to ~/.local/bin/kroma,"
            echo "creates ~/.local/share/applications/dev.kroma.ThemeSwitcher.desktop + icons,"
            echo "and optionally enables the systemd wallpaper watcher."
            exit 0
            ;;
        *)
            echo "Unknown option: $arg" >&2
            exit 1
            ;;
    esac
done

echo "==> Building Kroma (release)..."
cargo build --release --manifest-path "${SCRIPT_DIR}/Cargo.toml"

echo "==> Installing binary to ${BIN_DIR}/kroma..."
mkdir -p "$BIN_DIR"
install -m 755 "${SCRIPT_DIR}/target/release/kroma" "${BIN_DIR}/kroma"

echo "==> Creating desktop entry (${DESKTOP_FILE}) and installing icons..."
mkdir -p "$APPS_DIR" \
    "${ICONS_DIR}/scalable/apps" \
    "${ICONS_DIR}/128x128/apps" \
    "${ICONS_DIR}/256x256/apps"

sed "s|Exec=kroma|Exec=${BIN_DIR}/kroma|g" "${SCRIPT_DIR}/assets/kroma.desktop" > "$DESKTOP_FILE"
chmod 644 "$DESKTOP_FILE"

install -m 644 "${SCRIPT_DIR}/assets/kroma.svg" "${ICONS_DIR}/scalable/apps/dev.kroma.ThemeSwitcher.svg"
install -m 644 "${SCRIPT_DIR}/assets/kroma.svg" "${ICONS_DIR}/scalable/apps/kroma.svg"
install -m 644 "${SCRIPT_DIR}/assets/kroma-128.png" "${ICONS_DIR}/128x128/apps/dev.kroma.ThemeSwitcher.png"
install -m 644 "${SCRIPT_DIR}/assets/kroma-256.png" "${ICONS_DIR}/256x256/apps/dev.kroma.ThemeSwitcher.png"

if command -v gtk4-update-icon-cache >/dev/null 2>&1; then
    gtk4-update-icon-cache -f -t "$ICONS_DIR" >/dev/null 2>&1 || true
elif command -v gtk-update-icon-cache >/dev/null 2>&1; then
    gtk-update-icon-cache -f -t "$ICONS_DIR" >/dev/null 2>&1 || true
fi
if command -v update-desktop-database >/dev/null 2>&1; then
    update-desktop-database "$APPS_DIR" >/dev/null 2>&1 || true
fi

if [ "$ENABLE_WATCHER" -eq 1 ]; then
    "${BIN_DIR}/kroma" install --enable-watcher
else
    "${BIN_DIR}/kroma" install
    # Restart the background watcher automatically if the user already has it running
    if command -v systemctl >/dev/null 2>&1 && systemctl --user is-active --quiet kroma-watcher.service 2>/dev/null; then
        echo "==> Restarting running kroma-watcher.service..."
        systemctl --user restart kroma-watcher.service || true
    fi
fi

echo ""
echo "Kroma installed successfully!"
echo "  Binary:        ${BIN_DIR}/kroma"
echo "  Desktop entry: ${DESKTOP_FILE}"
case ":${PATH}:" in
    *":${BIN_DIR}:"*) ;;
    *) echo "Note: Add ${BIN_DIR} to your PATH (e.g. export PATH=\"\$HOME/.local/bin:\$PATH\")." ;;
esac
echo "Run 'kroma' from your terminal or launch Kroma from your application menu."
