#!/bin/sh
set -eu
sed -n '/^pub const BUILD_PACKAGES/,/^];/p' "$(dirname "$0")/../../xtask/src/setup.rs" | grep -o '"[^"]*"' | tr -d '"'
