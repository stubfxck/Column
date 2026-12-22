//! Арифметика с точной семантикой Java: `Math.min/max` по-особому ведут себя
//! на NaN и знаке нуля, а `f64::min/max` в Rust нет.

macro_rules! java_minmax {
    ($min:ident, $max:ident, $t:ty) => {
        #[inline]
        pub fn $min(a: $t, b: $t) -> $t {
            if a.is_nan() {
                return a;
            }
            if a == 0.0 && b == 0.0 && b.is_sign_negative() {
                return b;
            }
            if a <= b { a } else { b }
        }

        #[inline]
        pub fn $max(a: $t, b: $t) -> $t {
            if a.is_nan() {
                return a;
            }
            if a == 0.0 && b == 0.0 && a.is_sign_negative() {
                return b;
            }
            if a >= b { a } else { b }
        }
    };
}

java_minmax!(min_f64, max_f64, f64);
java_minmax!(min_f32, max_f32, f32);

/// `Mth.clamp(double, double, double)`.
#[inline]
pub fn clamp(value: f64, min: f64, max: f64) -> f64 {
    if value < min {
        min
    } else {
        min_f64(value, max)
    }
}

/// `Mth.lerp(double, double, double)`.
#[inline]
pub fn lerp(alpha: f64, p0: f64, p1: f64) -> f64 {
    p0 + alpha * (p1 - p0)
}

/// `Mth.clampedLerp`.
#[inline]
pub fn clamped_lerp(factor: f64, min: f64, max: f64) -> f64 {
    if factor < 0.0 {
        min
    } else if factor > 1.0 {
        max
    } else {
        lerp(factor, min, max)
    }
}

/// `Mth.clampedMap`.
#[inline]
pub fn clamped_map(value: f64, from_min: f64, from_max: f64, to_min: f64, to_max: f64) -> f64 {
    clamped_lerp((value - from_min) / (from_max - from_min), to_min, to_max)
}

/// `Mth.floor(double)` = `(int)Math.floor(v)`; приведение насыщающее, NaN дает 0 (как в Rust).
#[inline]
pub fn floor(d: f64) -> i32 {
    d.floor() as i32
}

fn sin_table() -> &'static [f32; 65536] {
    static TABLE: std::sync::OnceLock<Box<[f32; 65536]>> = std::sync::OnceLock::new();
    TABLE.get_or_init(|| {
        let mut t = Box::new([0f32; 65536]);
        for (i, v) in t.iter_mut().enumerate() {
            *v = (i as f64 / 10430.378350470453).sin() as f32;
        }
        t
    })
}

/// `Mth.sin`: значение из таблицы на 65536 отсчетов.
pub fn mth_sin(x: f64) -> f32 {
    sin_table()[((x * 10430.378350470453) as i64 & 65535) as usize]
}

/// `Mth.cos`.
pub fn mth_cos(x: f64) -> f32 {
    sin_table()[((x * 10430.378350470453 + 16384.0) as i64 & 65535) as usize]
}

/// Хеш таблицы синусов (для сверки с ванилью): сумма `биты * (индекс*2+1)`.
pub fn sin_table_hash() -> i64 {
    let mut h = 0i64;
    for (i, v) in sin_table().iter().enumerate() {
        h = h.wrapping_add((v.to_bits() as i32 as i64).wrapping_mul(i as i64 * 2 + 1));
    }
    h
}
