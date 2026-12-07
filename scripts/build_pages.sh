#!/usr/bin/env bash
set -euo pipefail

output=${1:?Supply a directory for the assembled Pages site.}
cd "$(dirname "$0")/.."
cargo build --locked --release --target wasm32-unknown-unknown -p society-web
mkdir -p "$output/play/engine"
cp -R docs/. "$output"
wasm-bindgen --target web --no-typescript --out-name society --out-dir "$output/play/engine" \
  target/wasm32-unknown-unknown/release/society_web.wasm
