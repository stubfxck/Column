//! Генераторы случайных чисел, битово совместимые с ванильными (`specs/random.md`).

use crate::md5::md5;

const MASK48: i64 = (1 << 48) - 1;
const LEGACY_MUL: i64 = 0x5DEECE66D;
const GOLDEN_RATIO_64: i64 = 0x9E37_79B9_7F4A_7C15_u64 as i64;
const SILVER_RATIO_64: i64 = 0x6A09_E667_F3BC_C909_u64 as i64;
/// 2^-24 (множитель `nextFloat`).
const FLOAT_UNIT: f32 = 1.0 / 16_777_216.0;
/// 2^-53 (множитель `nextDouble`).
const DOUBLE_UNIT: f64 = 1.0 / 9_007_199_254_740_992.0;

/// Смешивание Стаффорда (вариант 13).
pub fn mix_stafford13(z: i64) -> i64 {
    let mut z = z as u64;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    (z ^ (z >> 31)) as i64
}

/// 128-битное зерно: пара (lo, hi).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Seed128 {
    pub lo: i64,
    pub hi: i64,
}

impl Seed128 {
    pub fn xor(self, lo: i64, hi: i64) -> Self {
        Self {
            lo: self.lo ^ lo,
            hi: self.hi ^ hi,
        }
    }

    pub fn mixed(self) -> Self {
        Self {
            lo: mix_stafford13(self.lo),
            hi: mix_stafford13(self.hi),
        }
    }

    /// Повышение 64-битного зерна до 128 бит с перемешиванием.
    pub fn upgrade(seed: i64) -> Self {
        let lo = seed ^ SILVER_RATIO_64;
        Self {
            lo,
            hi: lo.wrapping_add(GOLDEN_RATIO_64),
        }
        .mixed()
    }

    /// Зерно из MD5 от UTF-8 строки (две половины big-endian).
    pub fn from_hash_of(name: &str) -> Self {
        let h = md5(name.as_bytes());
        let lo = i64::from_be_bytes(h[0..8].try_into().unwrap());
        let hi = i64::from_be_bytes(h[8..16].try_into().unwrap());
        Self { lo, hi }
    }
}

/// `Mth.getSeed(x, y, z)`: произведение по x в i32, по z в i64.
pub fn get_seed(x: i32, y: i32, z: i32) -> i64 {
    let s = (x.wrapping_mul(3_129_871) as i64) ^ (z as i64).wrapping_mul(116_129_781) ^ (y as i64);
    s.wrapping_mul(s)
        .wrapping_mul(42_317_861)
        .wrapping_add(s.wrapping_mul(11))
        >> 16
}

/// Хэш строки как у `String.hashCode()` в Java (по кодам UTF-16).
pub fn java_string_hash(s: &str) -> i32 {
    s.encode_utf16()
        .fold(0i32, |h, c| h.wrapping_mul(31).wrapping_add(c as i32))
}

/// Общий интерфейс источника случайных чисел.
pub trait Random: Sized {
    type Positional: PositionalRandom;
    /// Результат `fork()`.
    type Fork: Random;

    fn set_seed(&mut self, seed: i64);
    /// `next(bits)` побитового семейства: для Legacy родной, для Xoroshiro — старшие биты `nextLong`.
    fn next_bits(&mut self, bits: u32) -> i32;
    fn next_int(&mut self) -> i32;
    fn next_int_bounded(&mut self, bound: i32) -> i32;
    fn next_long(&mut self) -> i64;
    fn next_bool(&mut self) -> bool;
    fn next_float(&mut self) -> f32;
    fn next_double(&mut self) -> f64;
    fn next_gaussian(&mut self) -> f64;
    fn fork(&mut self) -> Self::Fork;
    fn fork_positional(&mut self) -> Self::Positional;

    fn consume_count(&mut self, rounds: u32) {
        for _ in 0..rounds {
            self.next_int();
        }
    }

    fn next_int_between_inclusive(&mut self, min: i32, max_inclusive: i32) -> i32 {
        self.next_int_bounded(max_inclusive.wrapping_sub(min).wrapping_add(1))
            .wrapping_add(min)
    }

    fn next_int_range(&mut self, origin: i32, bound: i32) -> i32 {
        assert!(origin < bound, "bound - origin is non positive");
        origin.wrapping_add(self.next_int_bounded(bound.wrapping_sub(origin)))
    }

    fn triangle(&mut self, mean: f64, spread: f64) -> f64 {
        let a = self.next_double();
        let b = self.next_double();
        mean + spread * (a - b)
    }

    fn triangle_f32(&mut self, mean: f32, spread: f32) -> f32 {
        let a = self.next_float();
        let b = self.next_float();
        mean + spread * (a - b)
    }
}

/// Позиционная фабрика: источники, привязанные к координатам или именам.
pub trait PositionalRandom {
    type Source: Random;
    fn at(&self, x: i32, y: i32, z: i32) -> Self::Source;
    fn named(&self, name: &str) -> Self::Source;
    fn seeded(&self, seed: i64) -> Self::Source;
}

/// Побитовое семейство: все методы выражены через `next_bits`.
macro_rules! bit_family {
    ($t:ty) => {
        impl $t {
            fn bit_next_int(&mut self) -> i32 {
                self.next_bits(32)
            }

            fn bit_next_int_bounded(&mut self, bound: i32) -> i32 {
                assert!(bound > 0, "Bound must be positive");
                if bound & (bound - 1) == 0 {
                    return ((bound as i64).wrapping_mul(self.next_bits(31) as i64) >> 31) as i32;
                }
                loop {
                    let sample = self.next_bits(31);
                    let modulo = sample % bound;
                    if sample.wrapping_sub(modulo).wrapping_add(bound - 1) >= 0 {
                        return modulo;
                    }
                }
            }

            fn bit_next_long(&mut self) -> i64 {
                let upper = self.next_bits(32);
                let lower = self.next_bits(32);
                ((upper as i64) << 32).wrapping_add(lower as i64)
            }

            fn bit_next_bool(&mut self) -> bool {
                self.next_bits(1) != 0
            }

            fn bit_next_float(&mut self) -> f32 {
                self.next_bits(24) as f32 * FLOAT_UNIT
            }

            fn bit_next_double(&mut self) -> f64 {
                let upper = self.next_bits(26);
                let lower = self.next_bits(27);
                let combined = ((upper as i64) << 27).wrapping_add(lower as i64);
                combined as f64 * DOUBLE_UNIT
            }
        }
    };
}

/// Гауссов генератор Марсальи с кэшем второго значения.
#[derive(Clone, Copy, Default)]
struct Gauss {
    have_next: bool,
    next: f64,
}

fn marsaglia<R: Random>(rng: &mut R, st: &mut Gauss) -> f64 {
    if st.have_next {
        st.have_next = false;
        return st.next;
    }
    loop {
        let x = 2.0 * rng.next_double() - 1.0;
        let y = 2.0 * rng.next_double() - 1.0;
        let r = x * x + y * y;
        if r < 1.0 && r != 0.0 {
            let k = (-2.0 * crate::math::ln(r) / r).sqrt();
            st.next = y * k;
            st.have_next = true;
            return x * k;
        }
    }
}

// ───────────────────────────── Legacy ─────────────────────────────

/// Линейный конгруэнтный генератор, совместимый с `java.util.Random`.
#[derive(Clone)]
pub struct LegacyRandom {
    seed: i64,
    gauss: Gauss,
}

impl LegacyRandom {
    pub fn new(seed: i64) -> Self {
        Self {
            seed: (seed ^ LEGACY_MUL) & MASK48,
            gauss: Gauss::default(),
        }
    }
}

bit_family!(LegacyRandom);

impl Random for LegacyRandom {
    type Positional = LegacyPositional;
    type Fork = LegacyRandom;

    fn set_seed(&mut self, seed: i64) {
        self.seed = (seed ^ LEGACY_MUL) & MASK48;
        self.gauss.have_next = false;
    }

    #[inline]
    fn next_bits(&mut self, bits: u32) -> i32 {
        self.seed = self.seed.wrapping_mul(LEGACY_MUL).wrapping_add(11) & MASK48;
        (self.seed >> (48 - bits)) as i32
    }

    fn next_int(&mut self) -> i32 {
        self.bit_next_int()
    }
    fn next_int_bounded(&mut self, bound: i32) -> i32 {
        self.bit_next_int_bounded(bound)
    }
    fn next_long(&mut self) -> i64 {
        self.bit_next_long()
    }
    fn next_bool(&mut self) -> bool {
        self.bit_next_bool()
    }
    fn next_float(&mut self) -> f32 {
        self.bit_next_float()
    }
    fn next_double(&mut self) -> f64 {
        self.bit_next_double()
    }

    fn next_gaussian(&mut self) -> f64 {
        let mut st = self.gauss;
        let v = marsaglia(self, &mut st);
        self.gauss = st;
        v
    }

    fn fork(&mut self) -> LegacyRandom {
        LegacyRandom::new(self.next_long())
    }

    fn fork_positional(&mut self) -> LegacyPositional {
        LegacyPositional {
            seed: self.next_long(),
        }
    }
}

pub struct LegacyPositional {
    seed: i64,
}

impl PositionalRandom for LegacyPositional {
    type Source = LegacyRandom;

    fn at(&self, x: i32, y: i32, z: i32) -> LegacyRandom {
        LegacyRandom::new(get_seed(x, y, z) ^ self.seed)
    }

    fn named(&self, name: &str) -> LegacyRandom {
        LegacyRandom::new(java_string_hash(name) as i64 ^ self.seed)
    }

    fn seeded(&self, seed: i64) -> LegacyRandom {
        LegacyRandom::new(seed)
    }
}

// ─────────────────────────── Xoroshiro128++ ───────────────────────────

#[derive(Clone)]
pub struct XoroshiroRandom {
    lo: u64,
    hi: u64,
    gauss: Gauss,
}

impl XoroshiroRandom {
    pub fn new(seed: i64) -> Self {
        Self::from_seed128(Seed128::upgrade(seed))
    }

    pub fn from_seed128(s: Seed128) -> Self {
        Self::from_lo_hi(s.lo, s.hi)
    }

    pub fn from_lo_hi(lo: i64, hi: i64) -> Self {
        let (lo, hi) = if lo | hi == 0 {
            (GOLDEN_RATIO_64, SILVER_RATIO_64)
        } else {
            (lo, hi)
        };
        Self {
            lo: lo as u64,
            hi: hi as u64,
            gauss: Gauss::default(),
        }
    }

    #[inline]
    fn step(&mut self) -> i64 {
        let (s0, mut s1) = (self.lo, self.hi);
        let result = s0.wrapping_add(s1).rotate_left(17).wrapping_add(s0);
        s1 ^= s0;
        self.lo = s0.rotate_left(49) ^ s1 ^ (s1 << 21);
        self.hi = s1.rotate_left(28);
        result as i64
    }
}

impl Random for XoroshiroRandom {
    type Positional = XoroshiroPositional;
    type Fork = XoroshiroRandom;

    fn set_seed(&mut self, seed: i64) {
        *self = Self::new(seed);
    }

    #[inline]
    fn next_bits(&mut self, bits: u32) -> i32 {
        ((self.step() as u64) >> (64 - bits)) as i32
    }

    fn next_int(&mut self) -> i32 {
        self.step() as i32
    }

    fn next_int_bounded(&mut self, bound: i32) -> i32 {
        assert!(bound > 0, "Bound must be positive");
        let bound_u = bound as u32 as u64;
        let mut bits = self.step() as u32 as u64;
        let mut multiplied = bits * bound_u;
        let mut frac = multiplied & 0xFFFF_FFFF;
        if frac < bound_u {
            let threshold = ((!(bound as u32)).wrapping_add(1) % bound as u32) as u64;
            while frac < threshold {
                bits = self.step() as u32 as u64;
                multiplied = bits * bound_u;
                frac = multiplied & 0xFFFF_FFFF;
            }
        }
        (multiplied >> 32) as i32
    }

    fn next_long(&mut self) -> i64 {
        self.step()
    }

    fn next_bool(&mut self) -> bool {
        self.step() & 1 != 0
    }

    fn next_float(&mut self) -> f32 {
        ((self.step() as u64) >> 40) as f32 * FLOAT_UNIT
    }

    fn next_double(&mut self) -> f64 {
        ((self.step() as u64) >> 11) as f64 * DOUBLE_UNIT
    }

    fn next_gaussian(&mut self) -> f64 {
        let mut st = self.gauss;
        let v = marsaglia(self, &mut st);
        self.gauss = st;
        v
    }

    fn consume_count(&mut self, rounds: u32) {
        for _ in 0..rounds {
            self.step();
        }
    }

    fn fork(&mut self) -> XoroshiroRandom {
        let lo = self.step();
        let hi = self.step();
        XoroshiroRandom::from_lo_hi(lo, hi)
    }

    fn fork_positional(&mut self) -> XoroshiroPositional {
        let lo = self.step();
        let hi = self.step();
        XoroshiroPositional { lo, hi }
    }
}

pub struct XoroshiroPositional {
    lo: i64,
    hi: i64,
}

impl PositionalRandom for XoroshiroPositional {
    type Source = XoroshiroRandom;

    fn at(&self, x: i32, y: i32, z: i32) -> XoroshiroRandom {
        XoroshiroRandom::from_lo_hi(get_seed(x, y, z) ^ self.lo, self.hi)
    }

    fn named(&self, name: &str) -> XoroshiroRandom {
        XoroshiroRandom::from_seed128(Seed128::from_hash_of(name).xor(self.lo, self.hi))
    }

    fn seeded(&self, seed: i64) -> XoroshiroRandom {
        XoroshiroRandom::from_lo_hi(seed ^ self.lo, seed ^ self.hi)
    }
}

// ─────────────────────────── WorldgenRandom ───────────────────────────

/// Обёртка из генерации мира: все методы идут через `next(bits)` обёрнутого генератора.
pub struct WorldgenRandom<R: Random> {
    inner: R,
    gauss: Gauss,
    count: i32,
}

impl<R: Random> WorldgenRandom<R> {
    pub fn new(inner: R) -> Self {
        Self {
            inner,
            gauss: Gauss::default(),
            count: 0,
        }
    }

    pub fn count(&self) -> i32 {
        self.count
    }

    pub fn set_decoration_seed(&mut self, seed: i64, block_x: i32, block_z: i32) -> i64 {
        self.set_seed(seed);
        let x_scale = self.next_long() | 1;
        let z_scale = self.next_long() | 1;
        let result = (block_x as i64)
            .wrapping_mul(x_scale)
            .wrapping_add((block_z as i64).wrapping_mul(z_scale))
            ^ seed;
        self.set_seed(result);
        result
    }

    pub fn set_feature_seed(&mut self, seed: i64, index: i32, step: i32) {
        let result = seed
            .wrapping_add(index as i64)
            .wrapping_add(10000i32.wrapping_mul(step) as i64);
        self.set_seed(result);
    }

    pub fn set_large_feature_seed(&mut self, seed: i64, chunk_x: i32, chunk_z: i32) {
        self.set_seed(seed);
        let x_scale = self.next_long();
        let z_scale = self.next_long();
        let result =
            (chunk_x as i64).wrapping_mul(x_scale) ^ (chunk_z as i64).wrapping_mul(z_scale) ^ seed;
        self.set_seed(result);
    }

    pub fn set_large_feature_with_salt(&mut self, seed: i64, x: i32, z: i32, salt: i32) {
        let result = (x as i64)
            .wrapping_mul(341_873_128_712)
            .wrapping_add((z as i64).wrapping_mul(132_897_987_541))
            .wrapping_add(seed)
            .wrapping_add(salt as i64);
        self.set_seed(result);
    }
}

/// Зерно проверки «слизневого» чанка: части с x в i32, у `z*z` произведение в i32, затем в i64.
pub fn slime_chunk_seed(x: i32, z: i32, seed: i64, salt: i64) -> i64 {
    seed.wrapping_add(x.wrapping_mul(x).wrapping_mul(4_987_142) as i64)
        .wrapping_add(x.wrapping_mul(5_947_611) as i64)
        .wrapping_add((z.wrapping_mul(z) as i64).wrapping_mul(4_392_871))
        .wrapping_add(z.wrapping_mul(389_711) as i64)
        ^ salt
}

impl<R: Random> WorldgenRandom<R> {
    fn bits(&mut self, bits: u32) -> i32 {
        self.count += 1;
        self.inner.next_bits(bits)
    }
}

impl<R: Random> Random for WorldgenRandom<R> {
    type Positional = R::Positional;
    type Fork = R::Fork;

    fn set_seed(&mut self, seed: i64) {
        self.inner.set_seed(seed);
    }

    fn next_bits(&mut self, bits: u32) -> i32 {
        self.bits(bits)
    }

    fn next_int(&mut self) -> i32 {
        self.bits(32)
    }

    fn next_int_bounded(&mut self, bound: i32) -> i32 {
        assert!(bound > 0, "Bound must be positive");
        if bound & (bound - 1) == 0 {
            return ((bound as i64).wrapping_mul(self.bits(31) as i64) >> 31) as i32;
        }
        loop {
            let sample = self.bits(31);
            let modulo = sample % bound;
            if sample.wrapping_sub(modulo).wrapping_add(bound - 1) >= 0 {
                return modulo;
            }
        }
    }

    fn next_long(&mut self) -> i64 {
        let upper = self.bits(32);
        let lower = self.bits(32);
        ((upper as i64) << 32).wrapping_add(lower as i64)
    }

    fn next_bool(&mut self) -> bool {
        self.bits(1) != 0
    }

    fn next_float(&mut self) -> f32 {
        self.bits(24) as f32 * FLOAT_UNIT
    }

    fn next_double(&mut self) -> f64 {
        let upper = self.bits(26);
        let lower = self.bits(27);
        (((upper as i64) << 27).wrapping_add(lower as i64)) as f64 * DOUBLE_UNIT
    }

    fn next_gaussian(&mut self) -> f64 {
        let mut st = self.gauss;
        let v = marsaglia(self, &mut st);
        self.gauss = st;
        v
    }

    fn fork(&mut self) -> R::Fork {
        self.inner.fork()
    }

    fn fork_positional(&mut self) -> R::Positional {
        self.inner.fork_positional()
    }
}
