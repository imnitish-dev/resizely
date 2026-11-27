#!/bin/sh
# WASM build. libwebp's C is compiled for wasm32 with clang, against the headers in wasm-libc/,
# and archived with LLVM's ar (Apple's ar can't index wasm objects): `rustup component add llvm-tools`.
set -e
cd "$(dirname "$0")/.."
AR_wasm32_unknown_unknown="${AR_wasm32_unknown_unknown:-$(rustc --print sysroot)/lib/rustlib/$(rustc -vV | sed -n 's/^host: //p')/bin/llvm-ar}"
CFLAGS_wasm32_unknown_unknown="-I$PWD/wasm-libc -UWEBP_USE_THREAD" # no threads in wasm32
export AR_wasm32_unknown_unknown CFLAGS_wasm32_unknown_unknown
cargo build --release --target wasm32-unknown-unknown --features wasm
wasm-bindgen target/wasm32-unknown-unknown/release/resizely.wasm --target web --out-dir wasm --out-name resizely
