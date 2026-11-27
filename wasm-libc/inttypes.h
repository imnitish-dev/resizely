/* Minimal libc declarations so libwebp compiles for wasm32-unknown-unknown (no libc there).
   Implemented in src/wasm_libc.rs, or by Rust's compiler-builtins (memcpy, math). */
#include <stdint.h>
