#!/usr/bin/env bash
# Builds the browser client (Rust -> WebAssembly with Emscripten) and the server.
#   ./build.sh            then   ./target/release/vault-server   and open http://127.0.0.1:8080/
set -euo pipefail
cd "$(dirname "$0")"

command -v emcc >/dev/null || { echo "Emscripten is needed: brew install emscripten (or use emsdk)"; exit 1; }
rustup target list --installed | grep -q wasm32-unknown-emscripten || rustup target add wasm32-unknown-emscripten

# bindgen reads the C headers for the wasm target: point it at Emscripten's headers, and use default
# symbol visibility (Emscripten's default hides functions, which makes bindgen skip them).
sysroot="$(em-config CACHE)/sysroot"
export BINDGEN_EXTRA_CLANG_ARGS_wasm32_unknown_emscripten="--sysroot=$sysroot -fvisibility=default"

cargo build --release -p vault-client --target wasm32-unknown-emscripten
cp target/wasm32-unknown-emscripten/release/vault-client.js target/wasm32-unknown-emscripten/release/vault_client.wasm static/
# The loader asks for vault_client.wasm next to vault-client.js; keep both in static/.

cargo build --release -p vault-server
echo
echo "Built. Start the server with:  ./target/release/vault-server"
echo "then open http://127.0.0.1:8080/"
