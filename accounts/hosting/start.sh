#!/bin/sh
set -eu
umask 077
if [ -f /run/wake ]; then
    HX_PUSH_RELAY_TOKEN=$(cat /run/wake)
    export HX_PUSH_RELAY_TOKEN
fi
hx-server migrate
# The backend listens on loopback. Its private bridge never leaves the container network.
socat UNIX-LISTEN:/bridge/home,fork TCP:127.0.0.1:7377 &
exec hx-server serve
