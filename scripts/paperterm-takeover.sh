#!/bin/bash
# Run PaperTerm in direct takeover mode: stops xochitl, drives libqsgepaper
# (EPContentType::Mono Mode 0 + idle Mode 3 de-ghosting) with raw evdev input
# (Type Folio/USB keyboard, touch, pen, power button), and ALWAYS restores
# xochitl on exit.
#
# Exit: shell `exit` / Ctrl+D, Ctrl+Shift+Q, 5-finger tap, power button, or SIGTERM.
# Emergency escape hatch over SSH: `systemctl start xochitl`

set -u
HERE=$(cd "$(dirname "$0")" && pwd)

restore() {
    rm -f /tmp/epframebuffer.lock
    systemctl reset-failed xochitl 2>/dev/null || true
    systemctl start xochitl
    echo paperterm-takeover > /sys/power/wake_unlock 2>/dev/null || true
}
trap restore EXIT INT TERM

# Optional per-device env overrides (e.g. PAPERTERM_OSK=0, PAPERTERM_FONT=12x24,
# PAPERTERM_CURSOR=underline, PAPERTERM_DEGHOST_MS=1200).
if [ -f "$HERE/paperterm.env" ]; then
    set -a
    # shellcheck disable=SC1091
    . "$HERE/paperterm.env"
    set +a
fi

# Hold a kernel wakelock while xochitl is stopped so autosleep doesn't suspend
# mid-session and resume a competing display engine.
echo paperterm-takeover > /sys/power/wake_lock 2>/dev/null || true

systemctl stop xochitl
rm -f /tmp/epframebuffer.lock
sleep 1

cd "$HERE"
unset QTFB_KEY
export PAPERTERM_BACKEND=direct
export LD_LIBRARY_PATH="$HERE:/home/root/quill:/usr/lib/plugins/scenegraph${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"

"$HERE/paperterm" "$@"
status=$?
echo "paperterm-takeover: exited ($status), restoring xochitl"
exit "$status"
