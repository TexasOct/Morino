#!/bin/sh
# Build and launch the real native client against an isolated fixture daemon
# seeded with a running turn and a pending queue for UI style study.
set -eu
cd "$(dirname "$0")/.."
cargo build --locked -p octarium-client --bin octarium
cargo build --locked -p octarium-daemon --bin octarium-daemon
exec cargo run --locked -p octarium-client --example ui_style_demo -- "$@"
