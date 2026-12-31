#!/bin/sh
# pixsqueeze installer — downloads a GitHub release binary, falls back to cargo.
set -eu
REPO="Aarush1137/pixsqueeze"; BIN="pixsqueeze"; DEST="${INSTALL_DIR:-$HOME/.local/bin}"
mkdir -p "$DEST"
OS=$(uname -s | tr '[:upper:]' '[:lower:]'); ARCH=$(uname -m)
case "$OS-$ARCH" in
 linux-x86_64) TARGET="x86_64-unknown-linux-gnu";;
 linux-aarch64|linux-arm64) TARGET="aarch64-unknown-linux-gnu";;
 darwin-x86_64) TARGET="x86_64-apple-darwin";;
 darwin-arm64) TARGET="aarch64-apple-darwin";;
 *) TARGET="";;
esac
if [ -n "$TARGET" ] && command -v curl >/dev/null; then
 URL="https://github.com/$REPO/releases/latest/download/$BIN-$TARGET.tar.gz"
 echo "Downloading $URL"
 if curl -fsSL "$URL" -o /tmp/$BIN.tar.gz; then tar -xzf /tmp/$BIN.tar.gz -C "$DEST" "$BIN" 2>/dev/null || tar -xzf /tmp/$BIN.tar.gz -C "$DEST"; chmod +x "$DEST/$BIN"; echo "Installed: $DEST/$BIN"; "$DEST/$BIN" --version || true; exit 0; fi
 echo "No release binary yet — falling back to cargo."
fi
command -v cargo >/dev/null || { echo "Install Rust: https://rustup.rs"; exit 1; }
cargo install --git "https://github.com/$REPO" --locked
