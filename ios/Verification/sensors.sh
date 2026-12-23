#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")/../.."
scratch=$(mktemp -d)
trap 'rm -rf "$scratch"' EXIT
swiftc -warnings-as-errors ios/Shared/*.swift ios/Usage/UsageTotals.swift ios/App/Sensors/ActivityParser.swift \
  ios/Verification/SensorReplay.swift -o "$scratch/replay"
"$scratch/replay" "$scratch" ios/Verification/Walk.gpx
