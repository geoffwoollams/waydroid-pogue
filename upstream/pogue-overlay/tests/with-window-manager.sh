#!/bin/sh
# Runs a command on this X11 display with a window manager, if there is one, which full screen needs.
if command -v openbox > /dev/null; then openbox --config-file /dev/null > /dev/null 2>&1 & sleep 0.5; fi
"$@"
code=$?
[ -n "${!:-}" ] && kill $! 2> /dev/null
exit $code
