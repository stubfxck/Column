//! Шумы ImprovedNoise, PerlinNoise, NormalNoise (`specs/noise.md`).

use crate::random::{PositionalRandom, Random};

const GRADIENT: [[i32; 3]; 16] = [
    [1, 1, 0],
    [-1, 1, 0],
    [1, -1, 0],
    [-1, -1, 0],
    [1, 0, 1],
    [-1, 0, 1],
    [1, 0, -1],
    [-1, 0, -1],
    [0, 1, 1],
    [0, -1, 1],
    [0, 1, -1],
    [0, -1, -1],
    [1, 1, 0],
    [0, -1, 1],
    [-1, 1, 0],
    [0, -1, -1],
];

/// Число `1.0E-7F` из ванили: float, расширенный до double.
const SHIFT_UP_EPSILON: f64 = 1.0E-7_f32 as f64;

#[inline]
fn floor_i32(v: f64) -> i32 {
    v.floor() as i32
}

#[inline]
fn lerp(a: f64, p0: f64, p1: f64) -> f64 {
    p0 + a * (p1 - p0)
}

#[inline]
fn lerp2(a1: f64, a2: f64, x00: f64, x10: f64, x01: f64, x11: f64) -> f64 {
    lerp(a2, lerp(a1, x00, x10), lerp(a1, x01, x11))
}

#[inline]
#[allow(clippy::too_many_arguments)]
fn lerp3(
    a1: f64,
    a2: f64,
    a3: f64,
    x000: f64,
    x100: f64,
    x010: f64,
    x110: f64,
    x001: f64,
    x101: f64,
    x011: f64,
    x111: f64,
) -> f64 {
    lerp(
        a3,
        lerp2(a1, a2, x000, x100, x010, x110),
        lerp2(a1, a2, x001, x101, x011, x111),
    )
}

#[inline]
fn smoothstep(x: f64) -> f64 {
    x * x * x * (x * (x * 6.0 - 15.0) + 10.0)
}

/// Градиенты уже в `f64`: так не нужны три преобразования целых на каждое скалярное произведение.
const GRADIENT_F: [[f64; 3]; 16] = {
    let mut t = [[0.0; 3]; 16];
    let mut i = 0;
    while i < 16 {
        t[i] = [
            GRADIENT[i][0] as f64,
            GRADIENT[i][1] as f64,
            GRADIENT[i][2] as f64,
        ];
        i += 1;
    }
    t
};

#[inline]
fn grad_dot(hash: i32, x: f64, y: f64, z: f64) -> f64 {
    let g = &GRADIENT_F[(hash & 15) as usize];
    g[0] * x + g[1] * y + g[2] * z
}

/// Один октавный слой шума Перлина.
#[derive(Clone)]
pub struct ImprovedNoise {
    p: [u8; 256],
    pub xo: f64,
    pub yo: f64,
    pub zo: f64,
}

impl ImprovedNoise {
    pub fn new<R: Random>(random: &mut R) -> Self {
        let xo = random.next_double() * 256.0;
        let yo = random.next_double() * 256.0;
        let zo = random.next_double() * 256.0;
        let mut p = [0u8; 256];
        for (i, v) in p.iter_mut().enumerate() {
            *v = i as u8;
        }
        for i in 0..256usize {
            let offset = random.next_int_bounded(256 - i as i32) as usize;
            p.swap(i, i + offset);
        }
        Self { p, xo, yo, zo }
    }

    #[inline]
    fn perm(&self, x: i32) -> i32 {
        self.p[(x & 0xFF) as usize] as i32
    }

    #[inline]
    pub fn noise(&self, x: f64, y: f64, z: f64) -> f64 {
        self.noise_scaled(x, y, z, 0.0, 0.0)
    }

    /// `noise_scaled` при `yScale = 0` (обычные шумы): подгонки по высоте нет, `yr - 0.0 == yr`.
    #[inline]
    pub fn noise_plain(&self, x: f64, y: f64, z: f64) -> f64 {
        let x = x + self.xo;
        let y = y + self.yo;
        let z = z + self.zo;
        let xf = floor_i32(x);
        let yf = floor_i32(y);
        let zf = floor_i32(z);
        let yr = y - yf as f64;
        self.sample_and_lerp(xf, yf, zf, x - xf as f64, yr, z - zf as f64, yr)
    }

    /// Вариант с `yScale`/`yFudge` (устаревший, нужен для BlendedNoise).
    pub fn noise_scaled(&self, x: f64, y: f64, z: f64, y_scale: f64, y_fudge: f64) -> f64 {
        let x = x + self.xo;
        let y = y + self.yo;
        let z = z + self.zo;
        let xf = floor_i32(x);
        let yf = floor_i32(y);
        let zf = floor_i32(z);
        let xr = x - xf as f64;
        let yr = y - yf as f64;
        let zr = z - zf as f64;
        let yr_fudge = if y_scale != 0.0 {
            let limit = if y_fudge >= 0.0 && y_fudge < yr {
                y_fudge
            } else {
                yr
            };
            floor_i32(limit / y_scale + SHIFT_UP_EPSILON) as f64 * y_scale
        } else {
            0.0
        };
        self.sample_and_lerp(xf, yf, zf, xr, yr - yr_fudge, zr, yr)
    }

    #[allow(clippy::too_many_arguments)]
    fn sample_and_lerp(
        &self,
        x: i32,
        y: i32,
        z: i32,
        xr: f64,
        yr: f64,
        zr: f64,
        yr_original: f64,
    ) -> f64 {
        let x0 = self.perm(x);
        let x1 = self.perm(x.wrapping_add(1));
        let xy00 = self.perm(x0.wrapping_add(y));
        let xy01 = self.perm(x0.wrapping_add(y).wrapping_add(1));
        let xy10 = self.perm(x1.wrapping_add(y));
        let xy11 = self.perm(x1.wrapping_add(y).wrapping_add(1));
        let d000 = grad_dot(self.perm(xy00.wrapping_add(z)), xr, yr, zr);
        let d100 = grad_dot(self.perm(xy10.wrapping_add(z)), xr - 1.0, yr, zr);
        let d010 = grad_dot(self.perm(xy01.wrapping_add(z)), xr, yr - 1.0, zr);
        let d110 = grad_dot(self.perm(xy11.wrapping_add(z)), xr - 1.0, yr - 1.0, zr);
        let d001 = grad_dot(
            self.perm(xy00.wrapping_add(z).wrapping_add(1)),
            xr,
            yr,
            zr - 1.0,
        );
        let d101 = grad_dot(
            self.perm(xy10.wrapping_add(z).wrapping_add(1)),
            xr - 1.0,
            yr,
            zr - 1.0,
        );
        let d011 = grad_dot(
            self.perm(xy01.wrapping_add(z).wrapping_add(1)),
            xr,
            yr - 1.0,
            zr - 1.0,
        );
        let d111 = grad_dot(
            self.perm(xy11.wrapping_add(z).wrapping_add(1)),
            xr - 1.0,
            yr - 1.0,
            zr - 1.0,
        );
        let xa = smoothstep(xr);
        let ya = smoothstep(yr_original);
        let za = smoothstep(zr);
        lerp3(xa, ya, za, d000, d100, d010, d110, d001, d101, d011, d111)
    }
}

/// Приведение координаты к диапазону, где double не теряет точность.
#[inline]
pub fn wrap(x: f64) -> f64 {
    x - ((x / 33_554_432.0 + 0.5).floor() as i64) as f64 * 33_554_432.0
}

fn edge_sum(
    present: impl Iterator<Item = bool>,
    amplitudes: &[f64],
    lowest_value_factor: f64,
    noise_value: f64,
) -> f64 {
    let mut value = 0.0;
    let mut value_factor = lowest_value_factor;
    for (present, &amp) in present.zip(amplitudes) {
        if present {
            value += amp * noise_value * value_factor;
        }
        value_factor /= 2.0;
    }
    value
}

/// Сумма октав.
#[derive(Clone)]
pub struct PerlinNoise {
    levels: Vec<Option<ImprovedNoise>>,
    amplitudes: Vec<f64>,
    lowest_freq_input_factor: f64,
    lowest_freq_value_factor: f64,
    max_value: f64,
}

impl PerlinNoise {
    /// Создание по "новой" схеме: слои из позиционной фабрики по хэшу `octave_N`.
    pub fn create<R: Random>(random: &mut R, first_octave: i32, amplitudes: &[f64]) -> Self {
        let n = amplitudes.len();
        let positional = random.fork_positional();
        let mut levels = Vec::with_capacity(n);
        for (i, &amp) in amplitudes.iter().enumerate() {
            if amp != 0.0 {
                let octave = first_octave + i as i32;
                let mut r = positional.named(&format!("octave_{octave}"));
                levels.push(Some(ImprovedNoise::new(&mut r)));
            } else {
                levels.push(None);
            }
        }
        Self::assemble(levels, amplitudes, first_octave)
    }

    /// "Старая" схема для шумов биомов Нижнего мира (`createLegacyForLegacyNetherBiome`): слои идут из
    /// одного генератора подряд: сначала нулевая октава, затем все более низкие частоты; пропущенные октавы
    /// тратят по 262 шага генератора.
    pub fn create_legacy_nether<R: Random>(
        random: &mut R,
        first_octave: i32,
        amplitudes: &[f64],
    ) -> Self {
        let n = amplitudes.len();
        let zero_index = -first_octave;
        let mut levels: Vec<Option<ImprovedNoise>> = (0..n).map(|_| None).collect();
        let zero = ImprovedNoise::new(random);
        if zero_index >= 0 && (zero_index as usize) < n && amplitudes[zero_index as usize] != 0.0 {
            levels[zero_index as usize] = Some(zero);
        }
        for i in (0..zero_index).rev() {
            let i = i as usize;
            if i < n && amplitudes[i] != 0.0 {
                levels[i] = Some(ImprovedNoise::new(random));
            } else {
                random.consume_count(262);
            }
        }
        assert!(zero_index >= n as i32 - 1, "положительные октавы отключены");
        Self::assemble(levels, amplitudes, first_octave)
    }

    /// "Старая" схема для BlendedNoise: октавы `-(n-1)..=0`, все амплитуды 1.
    /// Слои берутся из одного генератора подряд: сначала нулевая октава, затем
    /// все более низкие частоты.
    pub fn create_legacy_blended<R: Random>(random: &mut R, octaves: usize) -> Self {
        let first_octave = 1 - octaves as i32;
        let mut levels: Vec<Option<ImprovedNoise>> = (0..octaves).map(|_| None).collect();
        for slot in levels.iter_mut().rev() {
            *slot = Some(ImprovedNoise::new(random));
        }
        Self::assemble(levels, &vec![1.0; octaves], first_octave)
    }

    fn assemble(levels: Vec<Option<ImprovedNoise>>, amplitudes: &[f64], first_octave: i32) -> Self {
        let n = amplitudes.len();
        let mut me = Self {
            levels,
            amplitudes: amplitudes.to_vec(),
            lowest_freq_input_factor: 2f64.powi(first_octave),
            lowest_freq_value_factor: 2f64.powi(n as i32 - 1) / (2f64.powi(n as i32) - 1.0),
            max_value: 0.0,
        };
        me.max_value = me.edge_value(2.0);
        me
    }

    /// Максимум суммы октав. Зависит только от амплитуд, не от зерна.
    pub fn max_value_of(amplitudes: &[f64]) -> f64 {
        let n = amplitudes.len() as i32;
        edge_sum(
            amplitudes.iter().map(|&a| a != 0.0),
            amplitudes,
            2f64.powi(n - 1) / (2f64.powi(n) - 1.0),
            2.0,
        )
    }

    pub fn max_value(&self) -> f64 {
        self.max_value
    }

    /// То же, что `max_broken_value`, но только по амплитудам.
    pub fn max_broken_value_of(amplitudes: &[f64], y_scale: f64) -> f64 {
        let n = amplitudes.len() as i32;
        edge_sum(
            amplitudes.iter().map(|&a| a != 0.0),
            amplitudes,
            2f64.powi(n - 1) / (2f64.powi(n) - 1.0),
            y_scale + 2.0,
        )
    }

    /// Предел для "сломанного" значения (используется для границ BlendedNoise).
    pub fn max_broken_value(&self, y_scale: f64) -> f64 {
        self.edge_value(y_scale + 2.0)
    }

    /// Октава по индексу от самой высокой частоты (как `getOctaveNoise`).
    pub fn octave_noise(&self, i: usize) -> Option<&ImprovedNoise> {
        self.levels[self.levels.len() - 1 - i].as_ref()
    }

    fn edge_value(&self, noise_value: f64) -> f64 {
        edge_sum(
            self.levels.iter().map(|l| l.is_some()),
            &self.amplitudes,
            self.lowest_freq_value_factor,
            noise_value,
        )
    }

    pub fn get_value(&self, x: f64, y: f64, z: f64) -> f64 {
        let mut value = 0.0;
        let mut factor = self.lowest_freq_input_factor;
        let mut value_factor = self.lowest_freq_value_factor;
        for (level, &amp) in self.levels.iter().zip(&self.amplitudes) {
            if let Some(noise) = level {
                let v = noise.noise_plain(wrap(x * factor), wrap(y * factor), wrap(z * factor));
                value += amp * v * value_factor;
            }
            factor *= 2.0;
            value_factor /= 2.0;
        }
        value
    }
}

/// Два Perlin-шума с разными частотами: основа density functions.
#[derive(Clone)]
pub struct NormalNoise {
    value_factor: f64,
    first: PerlinNoise,
    second: PerlinNoise,
    max_value: f64,
}

const INPUT_FACTOR: f64 = 1.0181268882175227;

impl NormalNoise {
    pub fn create<R: Random>(random: &mut R, first_octave: i32, amplitudes: &[f64]) -> Self {
        let first = PerlinNoise::create(random, first_octave, amplitudes);
        let second = PerlinNoise::create(random, first_octave, amplitudes);
        let value_factor = Self::value_factor_of(amplitudes);
        let max_value = (first.max_value() + second.max_value()) * value_factor;
        Self {
            value_factor,
            first,
            second,
            max_value,
        }
    }

    /// `NormalNoise.createLegacyNetherBiome`.
    pub fn create_legacy_nether<R: Random>(
        random: &mut R,
        first_octave: i32,
        amplitudes: &[f64],
    ) -> Self {
        let first = PerlinNoise::create_legacy_nether(random, first_octave, amplitudes);
        let second = PerlinNoise::create_legacy_nether(random, first_octave, amplitudes);
        let value_factor = Self::value_factor_of(amplitudes);
        let max_value = (first.max_value() + second.max_value()) * value_factor;
        Self {
            value_factor,
            first,
            second,
            max_value,
        }
    }

    fn value_factor_of(amplitudes: &[f64]) -> f64 {
        let nonzero = || {
            amplitudes
                .iter()
                .enumerate()
                .filter(|(_, a)| **a != 0.0)
                .map(|(i, _)| i)
        };
        let min_octave = nonzero()
            .min()
            .expect("нужна хотя бы одна ненулевая амплитуда");
        let max_octave = nonzero().max().unwrap();
        let span = (max_octave - min_octave) as i32;
        0.16666666666666666 / (0.1 * (1.0 + 1.0 / (span + 1) as f64))
    }

    /// Максимум шума. Зависит только от амплитуд, не от зерна.
    pub fn max_value_of(amplitudes: &[f64]) -> f64 {
        let p = PerlinNoise::max_value_of(amplitudes);
        (p + p) * Self::value_factor_of(amplitudes)
    }

    pub fn max_value(&self) -> f64 {
        self.max_value
    }

    pub fn get_value(&self, x: f64, y: f64, z: f64) -> f64 {
        let x2 = x * INPUT_FACTOR;
        let y2 = y * INPUT_FACTOR;
        let z2 = z * INPUT_FACTOR;
        (self.first.get_value(x, y, z) + self.second.get_value(x2, y2, z2)) * self.value_factor
    }
}
