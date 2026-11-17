// The functions of `Math` the guest's interpreter takes from its C library, exported one by
// one and linked against that same library: what `Math` gives in the guest, as a module V8
// can run (`GUEST_MATH` in retrofit.rs). Built to guest_math.wasm, after the guest (whose
// build unpacks the library), from scene-runtime/js-guest:
//
//   libc=target/patched-rquickjs-sys/vendor/wasi-libc
//   clang --target=wasm32-unknown-unknown -O2 -isystem$libc/include -c guest_math.c -o guest_math.o
//   rust-lld -flavor wasm --no-entry --strip-all -o guest_math.wasm guest_math.o $libc/lib/libc.a
//
// (a clang that targets wasm32, as build_js_guest.sh needs; `rust-lld` is in the toolchain's
// `lib/rustlib/<host>/bin`).
#include <math.h>
#define ONE(name) __attribute__((export_name(#name))) double q_##name(double x) { return name(x); }
ONE(sin) ONE(cos) ONE(tan) ONE(asin) ONE(acos) ONE(atan) ONE(sinh) ONE(cosh) ONE(tanh)
ONE(asinh) ONE(acosh) ONE(atanh) ONE(exp) ONE(expm1) ONE(log) ONE(log1p) ONE(log2) ONE(log10) ONE(cbrt)
__attribute__((export_name("atan2"))) double q_atan2(double a, double b) { return atan2(a, b); }
__attribute__((export_name("hypot"))) double q_hypot(double a, double b) { return hypot(a, b); }
// (as `js_math_pow` in quickjs.c)
__attribute__((export_name("pow"))) double q_pow(double a, double b) {
    if (__builtin_expect(!isfinite(b), 0) && fabs(a) == 1) return NAN;
    return pow(a, b);
}
