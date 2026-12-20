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
# Ask Cargo's selected compiler; it need not be on PATH. The metadata-only
# probe uses one platform even if Cargo normally builds for several. The demo
# itself uses the compiler's host, which can differ from Cargo's platform.
export CARGO_TARGET_DIR="$workspace/build"
set -- --quiet --offline --locked --manifest-path "$repo/Cargo.toml"
probe=$(cargo -vV | sed -n 's/^host: //p')
host=$(cargo rustc "$@" --target "$probe" -- --print host-tuple)
exec cargo run "$@" --release --target "$host"
