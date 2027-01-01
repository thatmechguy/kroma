#!/usr/bin/env bash
set -euo pipefail

BIN_DIR="${HOME}/.local/bin"
ENABLE_WATCHER=0

for arg in "$@"; do
    case "$arg" in
        --enable-watcher) ENABLE_WATCHER=1 ;;
        -h|--help)
            echo "Usage: ./install.sh [--enable-watcher]"
            echo "Builds Kroma in release mode, installs the binary to ~/.local/bin/kroma,"
            echo "and sets up the desktop entry, icons, and optional systemd wallpaper watcher."
            exit 0
            ;;
        *)
            echo "Unknown option: $arg" >&2
            exit 1
            ;;
    esac
done

echo "==> Building Kroma (release)..."
cargo build --release

echo "==> Installing binary to ${BIN_DIR}/kroma..."
mkdir -p "$BIN_DIR"
install -m 755 target/release/kroma "${BIN_DIR}/kroma"

echo "==> Installing desktop entry and icons..."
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
case ":${PATH}:" in
    *":${BIN_DIR}:"*) ;;
    *) echo "Note: Add ${BIN_DIR} to your PATH (e.g. export PATH=\"\$HOME/.local/bin:\$PATH\")." ;;
esac
echo "Run 'kroma' from your terminal or launch Kroma from your application menu."
