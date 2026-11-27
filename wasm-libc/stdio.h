/* Minimal libc declarations so libwebp compiles for wasm32-unknown-unknown (no libc there).
   Implemented in src/wasm_libc.rs, or by Rust's compiler-builtins (memcpy, math). */
typedef struct FILE FILE;
#define stderr ((FILE *)0)
int fprintf(FILE *, const char *, ...);
int printf(const char *, ...);
#include <stddef.h>
int snprintf(char *s, size_t n, const char *fmt, ...);
int sprintf(char *s, const char *fmt, ...);
