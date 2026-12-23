#!/bin/sh
set -eu
umask 077
work=$(mktemp -d /data/.export.XXXXXXXX)
trap 'rm -rf "$work"' EXIT
hx-server backup --to "$work/snapshot"
tar -C "$work/snapshot" -cf - .
