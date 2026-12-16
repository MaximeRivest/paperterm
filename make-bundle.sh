#!/usr/bin/env bash
# Stage the AppLoad bundle in dist/paperterm.
# Usage:
#   ./make-bundle.sh             # standard AppLoad (qtfb) + takeover script for SSH testing
#   ./make-bundle.sh --takeover  # AppLoad entry launches direct takeover mode automatically
set -euo pipefail
cd "$(dirname "$0")"

TAKEOVER=0
if [ "${1:-}" = "--takeover" ]; then
  TAKEOVER=1
fi

BIN=target/aarch64-unknown-linux-gnu/release/paperterm
[ -f "$BIN" ] || {
  echo "build first: cargo build --release --target aarch64-unknown-linux-gnu" >&2
  exit 1
}

rm -rf dist/paperterm
mkdir -p dist/paperterm
install -m 755 "$BIN" dist/paperterm/paperterm
install -m 755 scripts/paperterm-takeover.sh dist/paperterm/
install -m 755 scripts/appload-takeover-launch.sh dist/paperterm/
install -m 644 icon.png dist/paperterm/
install -m 644 LICENSE fonts/LICENSE.spleen dist/paperterm/

if [ "$TAKEOVER" -eq 1 ]; then
  cat > dist/paperterm/external.manifest.json <<'EOF'
{
  "id": "paperterm",
  "name": "PaperTerm",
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
  MODE_LABEL="takeover (direct libqsgepaper)"
else
  install -m 644 external.manifest.json dist/paperterm/
  MODE_LABEL="qtfb (with paperterm-takeover.sh included)"
fi

echo "staged [$MODE_LABEL]: $(du -sh dist/paperterm | cut -f1) in dist/paperterm/"
echo "copy to tablet: scp -r dist/paperterm/* root@10.11.99.1:/home/root/xovi/exthome/appload/paperterm/"
