#!/usr/bin/env bash
# Build before hx-server: its binary embeds app/dist for installation/rollback.
set -euo pipefail
cd "$(dirname "$0")/.."
if [[ -f app/package.json ]]; then
    # Release runners have Node but may lack Bun. Match the CI Bun version.
    runner=(bun)
    if ! command -v bun >/dev/null 2>&1; then
        runner=(npx --yes bun@1.3.12)
    fi
    (cd app && "${runner[@]}" install --frozen-lockfile && "${runner[@]}" run build)
    [[ -s app/dist/index.html ]] || { echo 'Web build did not produce app/dist/index.html' >&2; exit 1; }
else
    echo 'No web app source yet; hx-server will embed its placeholder.'
fi
