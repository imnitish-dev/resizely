/* Minimal libc declarations so libwebp compiles for wasm32-unknown-unknown (no libc there).
   Implemented in src/wasm_libc.rs, or by Rust's compiler-builtins (memcpy, math).
   Stable Rust can't define C varargs functions, so printing is a no-op macro: libwebp only uses
   it for warnings and error strings (an encoder error then reads as an empty message). */
#include <stddef.h>
typedef struct FILE FILE;
#define stderr ((FILE *)0)
#define fprintf(...) 0
#define printf(...) 0
#define fwrite(p, size, n, f) (n)
#define snprintf(s, n, ...) ((n) > 0 ? ((s)[0] = 0) : 0)
#define sprintf(s, ...) ((s)[0] = 0)
