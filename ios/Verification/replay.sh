#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")/../.."
server="$PWD/target/debug/hx-server"
export HX_STATE_DIR="$(mktemp -d)"
trap 'if [[ -n "${pid:-}" ]]; then kill "$pid" 2>/dev/null || true; wait "$pid" || true; fi; rm -rf "$HX_STATE_DIR"' EXIT
swiftc ios/Shared/*.swift ios/Verification/SyncReplay.swift -o "$HX_STATE_DIR/client"
"$server" migrate
base="127.0.0.1:$(python3 -c 'import socket;s=socket.socket();s.bind(("127.0.0.1",0));print(s.getsockname()[1])')"
link=$("$server" pair --phone --name iPhone --url "http://$base")
reader=$("$server" token create --name phone-reader --prefix ios: --prefix macos-agent: --scopes read_raw)
HX_PROVIDER=stub "$server" serve --listen "$base" >"$HX_STATE_DIR/server.log" 2>&1 &
pid=$!
curl -fsS --retry 5 --retry-connrefused "http://$base/healthz" >/dev/null 2>&1 || kill -0 "$pid"
printf '%s\n%s\n' "$link" "$reader" | "$HX_STATE_DIR/client" "$HX_STATE_DIR" "$server"
