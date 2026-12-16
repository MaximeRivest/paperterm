#!/bin/sh
# AppLoad entry point for takeover mode: detaches into a transient systemd unit
# owned by PID 1 so stopping xochitl does not terminate the launcher, and adds
# an ExecStopPost safety net so xochitl ALWAYS restarts even after SIGKILL/OOM.
HERE=$(cd "$(dirname "$0")" && pwd)
systemctl is-active --quiet paperterm-takeover && exit 0

systemd-run --unit=paperterm-takeover --collect \
    --property="ExecStopPost=-/bin/systemctl reset-failed xochitl" \
    --property="ExecStopPost=-/bin/systemctl start xochitl" \
    /bin/bash "$HERE/paperterm-takeover.sh" \
  || systemd-run --unit=paperterm-takeover --collect /bin/bash "$HERE/paperterm-takeover.sh"
exit 0
