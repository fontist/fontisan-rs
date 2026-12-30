//! Ruby floating-point helpers (`Float#round`, `Enumerable#sum`).

/// `Float#round`: nearest integer, half away from zero (`f64::round`).
pub(crate) fn ruby_round(v: f64) -> i64 {
    v.round() as i64
}

/// Ruby `Enumerable#sum` over floats (Kahan-Babuska); `0.0` for no terms.
/// Same accumulation as `Variation::Instancing::ItemVariationStore`, so
/// linear-path evaluation matches Ruby's `expression.sum { ... }` bit for bit.
pub(crate) fn ruby_sum(xs: &[f64]) -> f64 {
    if xs.is_empty() {
        return 0.0;
    }
    let (mut f, mut c) = (0.0f64, 0.0f64);
    for &x in xs {
        if f.is_nan() {
            continue;
        }
        if x.is_nan() {
            f = x;
            continue;
        }
        if x.is_infinite() {
            f = if f.is_infinite() && x.is_sign_negative() != f.is_sign_negative() {
                f64::NAN
            } else {
                x
            };
            continue;
        }
        if f.is_infinite() {
            continue;
        }
        let t = f + x;
        if f.abs() >= x.abs() {
            c += (f - t) + x;
        } else {
            c += (x - t) + f;
        }
        f = t;
    }
    f + c
}

/// F2DOT14 quantization (`(value * 16384).round.clamp(-16384, 16384)`).
pub(crate) fn f2dot14(value: f64) -> i16 {
    ruby_round(value * 16384.0).clamp(-16384, 16384) as i16
}
