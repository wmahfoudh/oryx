//! The arithmetic of the layout, which gives the same bits as
//! JavaScript.
//!
//! A tie between two places is decided by the last bit, and the layout is
//! compared with layouts written in JavaScript. The cases where
//! Rust answers something else (a NaN, a zero with a sign, the root of a
//! sum of squares) are written here as JavaScript has them.

/// The larger of two numbers: NaN if one of them is, and 0 over -0.
pub(super) fn max(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() {
        f64::NAN
    } else if a == b {
        if a.is_sign_negative() {
            b
        } else {
            a
        }
    } else if a > b {
        a
    } else {
        b
    }
}

/// The smaller of two numbers: NaN if one of them is, and -0 under 0.
pub(super) fn min(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() {
        f64::NAN
    } else if a == b {
        if a.is_sign_negative() {
            a
        } else {
            b
        }
    } else if a < b {
        a
    } else {
        b
    }
}

/// The nearest whole number, halves up. `(x + 0.5).floor()` would round
/// 0.49999999999999994 up, since that sum is 1.
pub(super) fn round(x: f64) -> f64 {
    let mut r = x.floor();
    if x - r >= 0.5 {
        r += 1.0;
    }
    if r == 0.0 {
        0.0f64.copysign(x)
    } else {
        r
    }
}

/// `x`, or `y` when `x` is zero or NaN. A chain of these compares by a
/// first rule, then by a second one where the first says nothing.
pub(super) fn or(x: f64, y: f64) -> f64 {
    if x != 0.0 && !x.is_nan() {
        x
    } else {
        y
    }
}

/// The order that the sign of a difference gives. A NaN is a tie, so the
/// sort, which is stable, leaves the two where they were.
pub(super) fn by(x: f64) -> std::cmp::Ordering {
    if x < 0.0 {
        std::cmp::Ordering::Less
    } else if x > 0.0 {
        std::cmp::Ordering::Greater
    } else {
        std::cmp::Ordering::Equal
    }
}

/// The length of a vector. `f64::hypot` can differ in the last bit: here
/// each part is divided by the larger one and the squares are summed
/// with Kahan's compensation.
pub(super) fn hypot(a: f64, b: f64) -> f64 {
    let (a, b) = (a.abs(), b.abs());
    if a.is_infinite() || b.is_infinite() {
        return f64::INFINITY;
    }
    if a.is_nan() || b.is_nan() {
        return f64::NAN;
    }
    let m = a.max(b);
    if m == 0.0 {
        return 0.0;
    }
    let (mut sum, mut comp) = (0.0f64, 0.0f64);
    for v in [a, b] {
        let n = v / m;
        let summand = n * n - comp;
        let prelim = sum + summand;
        comp = (prelim - sum) - summand;
        sum = prelim;
    }
    sum.sqrt() * m
}
