#!/bin/sh
# Try the real no-argument CLI without installing it or choosing an existing project.
set -eu

if [ ! -t 0 ] || [ ! -t 1 ]; then
    printf '%s\n' 'Open a terminal and run: sh examples/try-wizard.sh' >&2
    exit 2
fi
if ! command -v cargo >/dev/null 2>&1; then
    printf '%s\n' 'This source demo needs Rust 1.85+ and Cargo. See the README for installation options.' >&2
    exit 2
fi

repo=$(CDPATH= cd -P "$(dirname "$0")/.." && pwd -P)
temp=$(CDPATH= cd -P "${TMPDIR:-/tmp}" && pwd -P)
workspace=$(mktemp -d "$temp/skillstencil-demo.XXXXXX")
demo="$workspace/project"
mkdir "$demo"
printf 'Temporary project: %s\n' "$demo"
cd "$demo"
CARGO_TARGET_DIR="$workspace/build" exec cargo run --quiet --release --locked --offline --manifest-path "$repo/Cargo.toml"
