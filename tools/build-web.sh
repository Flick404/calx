#!/usr/bin/env sh
# Builds the browser version of Calx into web/pkg.
# Needs: rustup target add wasm32-unknown-unknown
#        cargo install wasm-bindgen-cli --version <the wasm-bindgen version in Cargo.lock>
set -eu
cd "$(dirname "$0")/.."
cargo build -p calx-app --target wasm32-unknown-unknown --profile web
wasm-bindgen --target web --no-typescript --out-dir web/pkg target/wasm32-unknown-unknown/web/calx.wasm
echo "Built web/pkg. Serve the web/ directory, for example: python -m http.server --directory web"
