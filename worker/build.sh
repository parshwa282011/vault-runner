#!/usr/bin/env bash
# Builds the Worker (wrangler runs this; see wrangler.toml). Needs: Homebrew LLVM (a clang that can
# target wasm32), Emscripten (its libc headers and libc.a) and worker-build.
#   brew install llvm emscripten && cargo install worker-build
set -euo pipefail
cd "$(dirname "$0")"

llvm="${LLVM_PREFIX:-$(brew --prefix llvm 2>/dev/null || echo /opt/homebrew/opt/llvm)}"
sysroot="$(em-config CACHE)/sysroot"
[ -x "$llvm/bin/clang" ] || { echo "need a clang with the wasm32 target: brew install llvm"; exit 1; }
[ -f "$sysroot/lib/wasm32-emscripten/libc.a" ] || { echo "need Emscripten's libc: brew install emscripten"; exit 1; }

# The C sources of the libraries compile with LLVM's clang against Emscripten's libc headers.
export CC_wasm32_unknown_unknown="$llvm/bin/clang"
export AR_wasm32_unknown_unknown="$llvm/bin/llvm-ar"
export CFLAGS_wasm32_unknown_unknown="-isystem $sysroot/include -fvisibility=default"
export BINDGEN_EXTRA_CLANG_ARGS_wasm32_unknown_unknown="-isystem $sysroot/include -fvisibility=default"

# The crates ask for -lm on Unix-like targets; the math they use is in libc.a, so an empty libm does.
stub="target/libm-stub"
mkdir -p "$stub"
[ -f "$stub/libm.a" ] || "$llvm/bin/llvm-ar" rc "$stub/libm.a"
export RUSTFLAGS="-L $PWD/$stub -C link-arg=$sysroot/lib/wasm32-emscripten/libc.a ${RUSTFLAGS:-}"

worker-build --release
