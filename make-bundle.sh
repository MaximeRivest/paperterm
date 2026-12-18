#!/usr/bin/env bash
# Stage both AppLoad bundles side by side so you can choose at launch time:
#   dist/paperterm/         -> "PaperTerm"           (qtfb, inside xochitl)
#   dist/paperterm-fastest/ -> "PaperTerm (fastest)" (direct libqsgepaper, stops xochitl)
set -euo pipefail
cd "$(dirname "$0")"

BIN=target/aarch64-unknown-linux-gnu/release/paperterm
[ -f "$BIN" ] || {
  echo "build first: cargo build --release --target aarch64-unknown-linux-gnu" >&2
  exit 1
}

# ---- 1. In-xochitl (qtfb) bundle ----
XOCHITL_DIR=dist/paperterm
rm -rf "$XOCHITL_DIR"
mkdir -p "$XOCHITL_DIR"
install -m 755 "$BIN" "$XOCHITL_DIR/paperterm"
install -m 644 icon.png "$XOCHITL_DIR/"
install -m 644 LICENSE fonts/LICENSE.spleen "$XOCHITL_DIR/"
install -m 644 external.manifest.json "$XOCHITL_DIR/"

# ---- 2. Direct takeover (libqsgepaper + evdev) bundle ----
TAKEOVER_DIR=dist/paperterm-fastest
rm -rf "$TAKEOVER_DIR"
mkdir -p "$TAKEOVER_DIR"
install -m 755 "$BIN" "$TAKEOVER_DIR/paperterm"
install -m 755 scripts/paperterm-takeover.sh "$TAKEOVER_DIR/"
install -m 755 scripts/appload-takeover-launch.sh "$TAKEOVER_DIR/"
install -m 644 icon.png "$TAKEOVER_DIR/"
install -m 644 LICENSE fonts/LICENSE.spleen "$TAKEOVER_DIR/"
cat > "$TAKEOVER_DIR/external.manifest.json" <<'EOF'
{
  "id": "paperterm-fastest",
  "name": "PaperTerm (fastest)",
  "version": "0.2.0",
  "description": "Fast monochrome terminal in direct e-ink takeover mode (5-finger tap, power button, or Ctrl+Shift+Q to exit).",
  "application": "appload-takeover-launch.sh",
  "qtfb": false,
  "supportsVirtualKeyboard": false,
  "disablesWindowedMode": true,
  "environment": {
    "RUST_BACKTRACE": "1"
  }
}
EOF

echo "staged:"
echo "  PaperTerm:           $(du -sh "$XOCHITL_DIR" | cut -f1) in $XOCHITL_DIR/"
echo "  PaperTerm (fastest): $(du -sh "$TAKEOVER_DIR" | cut -f1) in $TAKEOVER_DIR/"
echo "install both on tablet:"
echo "  scp -r $XOCHITL_DIR $TAKEOVER_DIR root@10.11.99.1:/home/root/xovi/exthome/appload/"
