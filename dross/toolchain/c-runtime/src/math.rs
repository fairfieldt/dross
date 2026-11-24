macro_rules! unary{($($name:ident),*)=>{$(#[unsafe(no_mangle)]pub extern "C" fn $name(x:f64)->f64{libm::$name(x)})*};}
macro_rules! binary{($($name:ident),*)=>{$(#[unsafe(no_mangle)]pub extern "C" fn $name(x:f64,y:f64)->f64{libm::$name(x,y)})*};}
unary!(
    sqrt, sin, cos, tan, asin, acos, atan, sinh, cosh, tanh, exp, exp2, log, log2, log10, floor,
    ceil, trunc, fabs, cbrt, erf, erfc, expm1, log1p, atanh
);
binary!(
    pow, atan2, fmod, remainder, hypot, copysign, fmin, fmax, nextafter
);
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sincos(x: f64, s: *mut f64, c: *mut f64) {
    let (a, b) = libm::sincos(x);
    *s = a;
    *c = b;
}
#[unsafe(no_mangle)]
pub extern "C" fn ldexp(x: f64, e: i32) -> f64 {
    libm::ldexp(x, e)
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn frexp(x: f64, e: *mut i32) -> f64 {
    let (a, b) = libm::frexp(x);
    *e = b;
    a
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn modf(x: f64, i: *mut f64) -> f64 {
    let (a, b) = libm::modf(x);
    *i = b;
    a
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn modff(x: f32, i: *mut f32) -> f32 {
    let (fraction, integer) = libm::modff(x);
    *i = integer;
    fraction
}

#[unsafe(no_mangle)]
pub extern "C" fn scalbn(x: f64, n: i32) -> f64 {
    libm::scalbn(x, n)
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn frexpf(x: f32, exponent: *mut i32) -> f32 {
    let (value, power) = libm::frexpf(x);
    unsafe {
        *exponent = power;
    }
    value
}

#[unsafe(no_mangle)]
pub extern "C" fn nextafterf(x: f32, y: f32) -> f32 { libm::nextafterf(x, y) }

#[unsafe(no_mangle)]
pub extern "C" fn ilogbf(x: f32) -> i32 { libm::ilogbf(x) }

#[unsafe(no_mangle)]
pub extern "C" fn atanhf(x: f32) -> f32 { libm::atanhf(x) }
