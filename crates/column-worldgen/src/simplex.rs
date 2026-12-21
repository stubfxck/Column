//! Симплексный шум и его октавная сумма (температура биомов, острова Энда).

use crate::jmath::floor;
use crate::random::{LegacyRandom, Random};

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

pub struct SimplexNoise {
    p: [i32; 512],
    pub xo: f64,
    pub yo: f64,
    pub zo: f64,
}

fn corner(index: usize, x: f64, y: f64, z: f64, base: f64) -> f64 {
    let mut t = base - x * x - y * y - z * z;
    if t < 0.0 {
        0.0
    } else {
        t *= t;
        let g = GRADIENT[index];
        t * t * (g[0] as f64 * x + g[1] as f64 * y + g[2] as f64 * z)
    }
}

impl SimplexNoise {
    pub fn new<R: Random>(random: &mut R) -> Self {
        let xo = random.next_double() * 256.0;
        let yo = random.next_double() * 256.0;
        let zo = random.next_double() * 256.0;
        let mut p = [0i32; 512];
        for (i, v) in p.iter_mut().take(256).enumerate() {
            *v = i as i32;
        }
        for i in 0..256usize {
            let offset = random.next_int_bounded(256 - i as i32) as usize;
            p.swap(i, offset + i);
        }
        Self { p, xo, yo, zo }
    }

    fn perm(&self, x: i32) -> i32 {
        self.p[(x & 0xFF) as usize]
    }

    pub fn value2(&self, xin: f64, yin: f64) -> f64 {
        let sqrt3 = 3.0f64.sqrt();
        let f2 = 0.5 * (sqrt3 - 1.0);
        let g2 = (3.0 - sqrt3) / 6.0;
        let s = (xin + yin) * f2;
        let i = floor(xin + s);
        let j = floor(yin + s);
        let t = (i + j) as f64 * g2;
        let x0 = xin - (i as f64 - t);
        let y0 = yin - (j as f64 - t);
        let (i1, j1) = if x0 > y0 { (1, 0) } else { (0, 1) };
        let x1 = x0 - i1 as f64 + g2;
        let y1 = y0 - j1 as f64 + g2;
        let x2 = x0 - 1.0 + 2.0 * g2;
        let y2 = y0 - 1.0 + 2.0 * g2;
        let ii = i & 0xFF;
        let jj = j & 0xFF;
        let gi0 = (self.perm(ii + self.perm(jj)) % 12) as usize;
        let gi1 = (self.perm(ii + i1 + self.perm(jj + j1)) % 12) as usize;
        let gi2 = (self.perm(ii + 1 + self.perm(jj + 1)) % 12) as usize;
        let n0 = corner(gi0, x0, y0, 0.0, 0.5);
        let n1 = corner(gi1, x1, y1, 0.0, 0.5);
        let n2 = corner(gi2, x2, y2, 0.0, 0.5);
        70.0 * (n0 + n1 + n2)
    }

    pub fn value3(&self, xin: f64, yin: f64, zin: f64) -> f64 {
        let s = (xin + yin + zin) * 0.3333333333333333;
        let i = floor(xin + s);
        let j = floor(yin + s);
        let k = floor(zin + s);
        let t = (i + j + k) as f64 * 0.16666666666666666;
        let x0 = xin - (i as f64 - t);
        let y0 = yin - (j as f64 - t);
        let z0 = zin - (k as f64 - t);
        let (i1, j1, k1, i2, j2, k2) = if x0 >= y0 {
            if y0 >= z0 {
                (1, 0, 0, 1, 1, 0)
            } else if x0 >= z0 {
                (1, 0, 0, 1, 0, 1)
            } else {
                (0, 0, 1, 1, 0, 1)
            }
        } else if y0 < z0 {
            (0, 0, 1, 0, 1, 1)
        } else if x0 < z0 {
            (0, 1, 0, 0, 1, 1)
        } else {
            (0, 1, 0, 1, 1, 0)
        };
        let x1 = x0 - i1 as f64 + 0.16666666666666666;
        let y1 = y0 - j1 as f64 + 0.16666666666666666;
        let z1 = z0 - k1 as f64 + 0.16666666666666666;
        let x2 = x0 - i2 as f64 + 0.3333333333333333;
        let y2 = y0 - j2 as f64 + 0.3333333333333333;
        let z2 = z0 - k2 as f64 + 0.3333333333333333;
        let x3 = x0 - 1.0 + 0.5;
        let y3 = y0 - 1.0 + 0.5;
        let z3 = z0 - 1.0 + 0.5;
        let ii = i & 0xFF;
        let jj = j & 0xFF;
        let kk = k & 0xFF;
        let gi0 = (self.perm(ii + self.perm(jj + self.perm(kk))) % 12) as usize;
        let gi1 = (self.perm(ii + i1 + self.perm(jj + j1 + self.perm(kk + k1))) % 12) as usize;
        let gi2 = (self.perm(ii + i2 + self.perm(jj + j2 + self.perm(kk + k2))) % 12) as usize;
        let gi3 = (self.perm(ii + 1 + self.perm(jj + 1 + self.perm(kk + 1))) % 12) as usize;
        let n0 = corner(gi0, x0, y0, z0, 0.6);
        let n1 = corner(gi1, x1, y1, z1, 0.6);
        let n2 = corner(gi2, x2, y2, z2, 0.6);
        let n3 = corner(gi3, x3, y3, z3, 0.6);
        32.0 * (n0 + n1 + n2 + n3)
    }
}

/// Сумма октав симплексного шума с заданным набором октав.
pub struct PerlinSimplexNoise {
    levels: Vec<Option<SimplexNoise>>,
    highest_input_factor: f64,
    highest_value_factor: f64,
}

impl PerlinSimplexNoise {
    /// `octaves` — набор номеров октав (может содержать отрицательные).
    pub fn new<R: Random>(random: &mut R, octaves: &[i32]) -> Self {
        assert!(!octaves.is_empty(), "нужна хотя бы одна октава");
        let lowest = *octaves.iter().min().unwrap();
        let highest = *octaves.iter().max().unwrap();
        let low_count = -lowest;
        let high_count = highest;
        let total = low_count + high_count + 1;
        assert!(total >= 1);
        let total = total as usize;
        let zero_index = high_count;
        let has = |o: i32| octaves.contains(&o);

        let zero = SimplexNoise::new(random);
        let mut levels: Vec<Option<SimplexNoise>> = (0..total).map(|_| None).collect();
        let zero_value = if high_count > 0 {
            Some(zero.value3(zero.xo, zero.yo, zero.zo))
        } else {
            None
        };
        if zero_index >= 0 && (zero_index as usize) < total && has(0) {
            levels[zero_index as usize] = Some(zero);
        }
        for i in (zero_index + 1)..total as i32 {
            if i >= 0 && has(zero_index - i) {
                levels[i as usize] = Some(SimplexNoise::new(random));
            } else {
                random.consume_count(262);
            }
        }
        if let Some(v) = zero_value {
            let seed = (v * 9.223372E18f32 as f64) as i64;
            let mut high = LegacyRandom::new(seed);
            for i in (0..zero_index).rev() {
                if (i as usize) < total && has(zero_index - i) {
                    levels[i as usize] = Some(SimplexNoise::new(&mut high));
                } else {
                    high.consume_count(262);
                }
            }
        }
        Self {
            levels,
            highest_input_factor: 2f64.powi(high_count),
            highest_value_factor: 1.0 / (2f64.powi(total as i32) - 1.0),
        }
    }

    /// `useNoiseStart` — прибавлять ли смещение октавы.
    pub fn value(&self, x: f64, y: f64, use_noise_start: bool) -> f64 {
        let mut value = 0.0;
        let mut factor = self.highest_input_factor;
        let mut value_factor = self.highest_value_factor;
        for level in &self.levels {
            if let Some(n) = level {
                let (ox, oy) = if use_noise_start {
                    (n.xo, n.yo)
                } else {
                    (0.0, 0.0)
                };
                value += n.value2(x * factor + ox, y * factor + oy) * value_factor;
            }
            factor /= 2.0;
            value_factor *= 2.0;
        }
        value
    }
}
