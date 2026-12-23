#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")/.."
check=Vendor/Ghoul/Checks/check-actions
scratch=$(mktemp -d)
trap 'rm -rf "$scratch"' EXIT
cat > "$scratch/Rejected.swift" <<'SWIFT'
VStack {
    Text(day, style: .date)
    Text("Manage your iPhone use.").foregroundStyle(.secondary)
    Button("Allow Screen Time") { request() }
}
SWIFT
if "$check" "$scratch/Rejected.swift" >"$scratch/diagnosis"; then
  echo 'Unstyled permission link was accepted' >&2
  exit 1
fi
grep -q 'Use GhoulSwitch' "$scratch/diagnosis"
cat > "$scratch/Allowed.swift" <<'SWIFT'
GhoulSwitch("Screen Time", isOn: $enabled)
GhoulAction("Read from Apple Health") { fetch() }
ToolbarItem { Button("Save") { save() } }
Button("Save") { save() }.buttonStyle(.borderedProminent)
SWIFT
"$check" "$scratch/Allowed.swift" App/*.swift App/*/*.swift Shared/*.swift Control/*.swift Monitor/*.swift Notify/*.swift Usage/*.swift Report/*.swift Vendor/Ghoul/Sources/Ghoul/*.swift
echo 'PASS Ghoul Swift controls and all iOS app sources'
