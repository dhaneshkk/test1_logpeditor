#!/bin/sh
# Build the C demos against the static library and run them with the test fixtures.
set -e
cd "$(dirname "$0")"
T=${CARGO_TARGET_DIR:-../../target}
F=../../tests/fixtures
(cd ../.. && cargo build --release -q)
cc -O2 -Wall -Wextra demo.c -I../../include "$T/release/libiogp_runtime.a" -lpthread -ldl -lm -o demo
cc -O2 -Wall -Wextra scored_demo.c -I../../include "$T/release/libiogp_runtime.a" -lpthread -ldl -lm -o scored_demo
./demo "${1:-$F/config.json}"
./scored_demo "${1:-$F/config.json}" "${2:-$F/scored.json}"
