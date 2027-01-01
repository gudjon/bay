#!/bin/sh
# Ends the two-agents demo: its tmux server and the runner that start-agents.sh started, nothing else.
R=$(cd "$(dirname "$0")" && pwd); [ -f "$R/.demo-runner" ] || exit 0
tmux -L demo kill-server 2>/dev/null
kill "$(cat "$R/.demo-runner")" 2>/dev/null
rm -f "$R/.demo-dir" "$R/.demo-runner"
exit 0
