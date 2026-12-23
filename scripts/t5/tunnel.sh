#!/bin/sh
# Run with a dedicated OS login and its own hx connect configuration.
set -eu
: "${HX_TUNNEL_PROFILE:?set the profile name}"
case "${1:-run}" in
  init)
    : "${HX_TUNNEL_ID:?set the Platform tunnel ID}"
    exec tunnel-client init --sample sample_mcp_stdio_local \
      --profile "$HX_TUNNEL_PROFILE" --tunnel-id "$HX_TUNNEL_ID" --mcp-command 'hx mcp' ;;
  doctor) exec tunnel-client doctor --profile "$HX_TUNNEL_PROFILE" --explain ;;
  run) exec tunnel-client run --profile "$HX_TUNNEL_PROFILE" ;;
  *) echo 'Use init, doctor or run' >&2; exit 2 ;;
esac
