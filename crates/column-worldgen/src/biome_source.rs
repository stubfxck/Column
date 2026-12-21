//! Источник биомов по многомерному шуму (`specs/biomes.md`).

use crate::climate::{ParameterList, Searcher, TargetPoint};
use crate::density::{Graph, Noises, Router};
use crate::overworld_biomes;

/// Выборка климата в точке квартовой сетки: шесть корней роутера.
pub struct ClimateSampler<'a> {
    graph: &'a Graph,
    noises: &'a Noises,
    router: Router,
}

impl<'a> ClimateSampler<'a> {
    pub fn new(graph: &'a Graph, noises: &'a Noises, router: Router) -> Self {
        Self {
            graph,
            noises,
            router,
        }
    }

    /// `Climate.Sampler.sample`: координаты в квартах, значения приводятся к f32 и квантуются.
    pub fn sample(&self, quart_x: i32, quart_y: i32, quart_z: i32) -> TargetPoint {
        let (x, y, z) = (quart_x << 2, quart_y << 2, quart_z << 2);
        let f = |id| self.graph.compute(self.noises, id, x, y, z) as f32;
        let r = &self.router;
        TargetPoint::from_floats(
            f(r.temperature),
            f(r.vegetation),
            f(r.continents),
            f(r.erosion),
            f(r.depth),
            f(r.ridges),
        )
    }
}

/// Биомы по таблице климатических параметров.
pub struct MultiNoiseBiomes {
    list: ParameterList<&'static str>,
}

impl MultiNoiseBiomes {
    pub fn overworld() -> Self {
        Self {
            list: ParameterList::new(overworld_biomes::overworld()),
        }
    }

    pub fn nether() -> Self {
        Self {
            list: ParameterList::new(overworld_biomes::nether()),
        }
    }

    pub fn list(&self) -> &ParameterList<&'static str> {
        &self.list
    }

    pub fn biome_at(
        &self,
        sampler: &ClimateSampler,
        searcher: &mut Searcher,
        quart_x: i32,
        quart_y: i32,
        quart_z: i32,
    ) -> &'static str {
        self.list
            .find(&sampler.sample(quart_x, quart_y, quart_z), searcher)
    }
}

/// `LinearCongruentialGenerator.next`.
fn lcg_next(r: i64, c: i64) -> i64 {
    r.wrapping_mul(
        r.wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407),
    )
    .wrapping_add(c)
}

fn fiddle(r: i64) -> f64 {
    let uniform = (r >> 24).rem_euclid(1024) as f64 / 1024.0;
    (uniform - 0.5) * 0.9
}

#[allow(clippy::too_many_arguments)]
fn fiddled_distance(seed: i64, x: i32, y: i32, z: i32, dx: f64, dy: f64, dz: f64) -> f64 {
    let (xl, yl, zl) = (x as i64, y as i64, z as i64);
    let mut r = seed;
    r = lcg_next(r, xl);
    r = lcg_next(r, yl);
    r = lcg_next(r, zl);
    r = lcg_next(r, xl);
    r = lcg_next(r, yl);
    r = lcg_next(r, zl);
    let fx = fiddle(r);
    r = lcg_next(r, seed);
    let fy = fiddle(r);
    r = lcg_next(r, seed);
    let fz = fiddle(r);
    let sq = |v: f64| v * v;
    sq(dz + fz) + sq(dy + fy) + sq(dx + fx)
}

/// `BiomeManager.obfuscateSeed`.
pub fn obfuscate_seed(seed: i64) -> i64 {
    crate::sha256::hash_long(seed)
}

/// Квартовый блок, чьё значение даёт биом в блоковой точке (с «размытием» границ).
pub fn zoom_quart(zoom_seed: i64, x: i32, y: i32, z: i32) -> (i32, i32, i32) {
    let (ax, ay, az) = (x - 2, y - 2, z - 2);
    let (px, py, pz) = (ax >> 2, ay >> 2, az >> 2);
    let (fx, fy, fz) = (
        (ax & 3) as f64 / 4.0,
        (ay & 3) as f64 / 4.0,
        (az & 3) as f64 / 4.0,
    );
    let mut best = 0;
    let mut best_d = f64::INFINITY;
    for i in 0..8 {
        let x_even = i & 4 == 0;
        let y_even = i & 2 == 0;
        let z_even = i & 1 == 0;
        let cx = if x_even { px } else { px + 1 };
        let cy = if y_even { py } else { py + 1 };
        let cz = if z_even { pz } else { pz + 1 };
        let dx = if x_even { fx } else { fx - 1.0 };
        let dy = if y_even { fy } else { fy - 1.0 };
        let dz = if z_even { fz } else { fz - 1.0 };
        let d = fiddled_distance(zoom_seed, cx, cy, cz, dx, dy, dz);
        if best_d > d {
            best = i;
            best_d = d;
        }
    }
    (
        if best & 4 == 0 { px } else { px + 1 },
        if best & 2 == 0 { py } else { py + 1 },
        if best & 1 == 0 { pz } else { pz + 1 },
    )
}

/// Биомы мира: квартовая сетка из климата и зум до блоков.
pub struct BiomeLookup<'a> {
    sampler: ClimateSampler<'a>,
    biomes: &'a MultiNoiseBiomes,
    searcher: Searcher,
    zoom_seed: i64,
    min_quart: i32,
    max_quart: i32,
    cache: std::collections::HashMap<(i32, i32, i32), &'static str>,
}

impl<'a> BiomeLookup<'a> {
    /// `min_y` и `height` — границы по высоте, за ними квартовые координаты зажимаются.
    pub fn new(
        sampler: ClimateSampler<'a>,
        biomes: &'a MultiNoiseBiomes,
        world_seed: i64,
        min_y: i32,
        height: i32,
    ) -> Self {
        let min_quart = min_y >> 2;
        Self {
            sampler,
            biomes,
            searcher: Searcher::new(),
            zoom_seed: obfuscate_seed(world_seed),
            min_quart,
            max_quart: min_quart + (height >> 2) - 1,
            cache: std::collections::HashMap::new(),
        }
    }

    /// Биом квартовой ячейки (высота зажимается в границы мира).
    pub fn noise_biome(&mut self, qx: i32, qy: i32, qz: i32) -> &'static str {
        let qy = qy.clamp(self.min_quart, self.max_quart);
        if let Some(b) = self.cache.get(&(qx, qy, qz)) {
            return b;
        }
        let b = self
            .biomes
            .biome_at(&self.sampler, &mut self.searcher, qx, qy, qz);
        self.cache.insert((qx, qy, qz), b);
        b
    }

    /// `BiomeManager.getBiome(pos)`.
    pub fn biome_at(&mut self, x: i32, y: i32, z: i32) -> &'static str {
        let (qx, qy, qz) = zoom_quart(self.zoom_seed, x, y, z);
        self.noise_biome(qx, qy, qz)
    }
}
