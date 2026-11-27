/* Minimal libc declarations so libwebp compiles for wasm32-unknown-unknown (no libc there).
   Implemented in src/wasm_libc.rs, or by Rust's compiler-builtins (memcpy, math). */
#pragma once
double pow(double, double);
float powf(float, float);
double log(double);
float logf(float);
double log2(double);
float log2f(float);
double log10(double);
float log10f(float);
double log1p(double);
float log1pf(float);
double exp(double);
float expf(float);
double exp2(double);
float exp2f(float);
double expm1(double);
float expm1f(float);
double sqrt(double);
float sqrtf(float);
double cbrt(double);
float cbrtf(float);
double floor(double);
float floorf(float);
double ceil(double);
float ceilf(float);
double fabs(double);
float fabsf(float);
double round(double);
float roundf(float);
double trunc(double);
float truncf(float);
double fmod(double, double);
float fmodf(float, float);
double sin(double);
float sinf(float);
double cos(double);
float cosf(float);
double tan(double);
float tanf(float);
double atan(double);
float atanf(float);
double atan2(double, double);
float atan2f(float, float);
double fmin(double, double);
float fminf(float, float);
double fmax(double, double);
float fmaxf(float, float);
double ldexp(double, int);
float ldexpf(float, int);
double frexp(double, int *);
float frexpf(float, int *);
long lrint(double); long lrintf(float); long lround(double);
#define HUGE_VAL __builtin_huge_val()
#define INFINITY __builtin_inff()
#define NAN __builtin_nanf("")
