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

/// `Mth.atan2`: приближение с таблицей арксинусов на 257 отсчетов; от точного значения оно
/// отличается уже в знаках `float`. Таблица считается здешними `asin` и `cos`, и часть ее значений
/// расходится с Java на последний бит.
pub fn mth_atan2(y: f64, x: f64) -> f64 {
    const BIAS: f64 = f64::from_bits(4_805_340_802_404_319_232);
    static TABLE: std::sync::OnceLock<[(f64, f64); 257]> = std::sync::OnceLock::new();
    let table = TABLE.get_or_init(|| {
        std::array::from_fn(|i| {
            let angle = (i as f64 / 256.0).asin();
            (angle, angle.cos())
        })
    });
    let square = x * x + y * y;
    if square.is_nan() {
        return f64::NAN;
    }
    let (mut a, mut b) = (x.abs(), y.abs());
    let steep = b > a;
    if steep {
        std::mem::swap(&mut a, &mut b);
    }
    // `fastInvSqrt`
    let shifted = (square.to_bits() as i64 >> 1) as u64;
    let guess = f64::from_bits(6_910_469_410_427_058_090_u64.wrapping_sub(shifted));
    let inverse = guess * (1.5 - 0.5 * square * guess * guess);
    let (a, b) = (a * inverse, b * inverse);
    let biased = BIAS + b;
    let (phi, cos_phi) = table[biased.to_bits() as u32 as usize];
    let sin_phi = biased - BIAS;
    let rest = b * cos_phi - a * sin_phi;
    let mut theta = phi + (6.0 + rest * rest) * rest * 0.16666666666666666;
    if steep {
        theta = std::f64::consts::FRAC_PI_2 - theta;
    }
    if x < 0.0 {
        theta = std::f64::consts::PI - theta;
    }
    if y < 0.0 { -theta } else { theta }
}

/// Хеш таблицы синусов (для сверки с ванилью): сумма `биты * (индекс*2+1)`.
pub fn sin_table_hash() -> i64 {
    let mut h = 0i64;
    for (i, v) in sin_table().iter().enumerate() {
        h = h.wrapping_add((v.to_bits() as i32 as i64).wrapping_mul(i as i64 * 2 + 1));
    }
    h
}
