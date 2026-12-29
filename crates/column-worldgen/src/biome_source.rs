//! Источник биомов по многомерному шуму (`specs/biomes.md`).

use crate::climate::{ParameterList, Searcher, TargetPoint};
use std::cell::RefCell;

use crate::density::{Graph, Noises, PointMemo, Router};
use crate::overworld_biomes;

/// Выборка климата в точке квартовой сетки: шесть корней роутера.
pub struct ClimateSampler<'a> {
    graph: &'a Graph,
    noises: &'a Noises,
    router: Router,
    memo: RefCell<PointMemo>,
    /// Лист последнего поиска: подсказка для отсечения при следующем.
    hint: std::cell::Cell<Option<usize>>,
}

impl<'a> ClimateSampler<'a> {
    pub fn new(graph: &'a Graph, noises: &'a Noises, router: Router) -> Self {
        Self {
            graph,
            noises,
            router,
            memo: RefCell::new(PointMemo::new(graph)),
            hint: std::cell::Cell::new(None),
        }
    }

    /// Эрозия в блоковой точке без квантования (`sampler.erosion().compute`): так Энд выбирает биом.
    pub fn erosion_at(&self, x: i32, y: i32, z: i32) -> f64 {
        let mut memo = self.memo.borrow_mut();
        self.graph
            .compute_memo(self.noises, &mut memo, self.router.erosion, x, y, z)
    }

    /// `Climate.Sampler.sample`: координаты в квартах, значения приводятся к f32 и квантуются.
    pub fn sample(&self, quart_x: i32, quart_y: i32, quart_z: i32) -> TargetPoint {
        let (x, y, z) = (quart_x << 2, quart_y << 2, quart_z << 2);
        let mut memo = self.memo.borrow_mut();
        let mut f = |id| self.graph.compute_memo(self.noises, &mut memo, id, x, y, z) as f32;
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
    /// `TheEndBiomeSource`: биом выбирается по острову, таблица хранит только список биомов.
    end: bool,
}

impl MultiNoiseBiomes {
    pub fn overworld() -> Self {
        Self {
            list: ParameterList::new(overworld_biomes::overworld()),
            end: false,
        }
    }

    /// `FixedBiomeSource`: везде один биом.
    pub fn fixed(biome: &'static str) -> Self {
        let mut list = overworld_biomes::overworld();
        let point = list.swap_remove(0).0;
        Self {
            list: ParameterList::new(vec![(point, biome)]),
            end: false,
        }
    }

    pub fn nether() -> Self {
        Self {
            list: ParameterList::new(overworld_biomes::nether()),
            end: false,
        }
    }

    /// `TheEndBiomeSource`: пять биомов в порядке `collectPossibleBiomes`.
    pub fn the_end() -> Self {
        Self {
            list: ParameterList::new(overworld_biomes::the_end()),
            end: true,
        }
    }

    pub fn is_end(&self) -> bool {
        self.end
    }

    /// `TheEndBiomeSource.getNoiseBiome`.
    pub fn end_biome_at(
        &self,
        sampler: &ClimateSampler,
        quart_x: i32,
        quart_y: i32,
        quart_z: i32,
    ) -> &'static str {
        let (block_x, block_y, block_z) = (quart_x << 2, quart_y << 2, quart_z << 2);
        let (chunk_x, chunk_z) = (block_x >> 4, block_z >> 4);
        if (chunk_x as i64) * (chunk_x as i64) + (chunk_z as i64) * (chunk_z as i64) <= 4096 {
            return "the_end";
        }
        let weird_x = (chunk_x * 2 + 1) * 8;
        let weird_z = (chunk_z * 2 + 1) * 8;
        let height = sampler.erosion_at(weird_x, block_y, weird_z);
        if height > 0.25 {
            "end_highlands"
        } else if height >= -0.0625 {
            "end_midlands"
        } else if height < -0.21875 {
            "small_end_islands"
        } else {
            "end_barrens"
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
        if self.end {
            return self.end_biome_at(sampler, quart_x, quart_y, quart_z);
        }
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
    let uniform = ((r >> 24) & 1023) as f64 / 1024.0;
    (uniform - 0.5) * 0.9
}

/// Сдвиги угла квартовой сетки по осям (зависят только от угла и зерна).
fn corner_fiddles(seed: i64, x: i32, y: i32, z: i32) -> [f64; 3] {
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
    [fx, fy, fz]
}

/// `BiomeManager.obfuscateSeed`.
pub fn obfuscate_seed(seed: i64) -> i64 {
    crate::sha256::hash_long(seed)
}

/// Квартовый блок, чье значение дает биом в блоковой точке (с "размытием" границ).
pub fn zoom_quart(zoom_seed: i64, x: i32, y: i32, z: i32) -> (i32, i32, i32) {
    zoom_quart_with(x, y, z, |cx, cy, cz| corner_fiddles(zoom_seed, cx, cy, cz))
}

/// То же, но сдвиги углов берутся у вызывающего (он может их запоминать).
#[inline]
fn zoom_quart_with(
    x: i32,
    y: i32,
    z: i32,
    mut fiddles: impl FnMut(i32, i32, i32) -> [f64; 3],
) -> (i32, i32, i32) {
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
        let f = fiddles(cx, cy, cz);
        let sq = |v: f64| v * v;
        let d = sq(dz + f[2]) + sq(dy + f[1]) + sq(dx + f[0]);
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

/// Запись кэша углов: ключ и сдвиги.
#[derive(Clone, Copy)]
struct Corner {
    x: i32,
    y: i32,
    z: i32,
    f: [f64; 3],
}

const CORNER_CACHE: usize = 8192;

/// Хранилище биомов чанков мира.
///
/// Ванильный чанк хранит биом каждой квартовой ячейки: стадия BIOMES заполняет секции снизу
/// вверх, внутри секции `x`, затем `y`, затем `z`. Поиск по R-дереву помнит прошлый результат
/// (кандидат), поэтому при равных расстояниях биом зависит от предыдущей ячейки заполнения.
/// Мы фиксируем это поведение: каждый чанк "заполняется" свежим поиском (как в новом потоке),
/// но ячейки считаются лениво и точно: результат ячейки равен результату предыдущей, если та
/// на том же наименьшем расстоянии, иначе первому листу обхода; при единственном лучшем листе
/// история не нужна вовсе.
type ChunkSlots = crate::fxhash::FxHashMap<(i32, i32), std::sync::Arc<std::sync::Mutex<Vec<u16>>>>;

/// Число независимых частей таблицы чанков: потоки редко берут одну и ту же блокировку.
const SHARDS: usize = 64;

pub struct BiomeStore {
    min_quart: i32,
    cells_y: i32,
    shards: Vec<std::sync::Mutex<ChunkSlots>>,
}

impl BiomeStore {
    pub fn new(min_y: i32, height: i32) -> Self {
        Self {
            min_quart: min_y >> 2,
            cells_y: height >> 2,
            shards: (0..SHARDS).map(|_| Default::default()).collect(),
        }
    }

    fn shard_of(chunk: (i32, i32)) -> usize {
        (chunk.0.wrapping_mul(31).wrapping_add(chunk.1) as u32 as usize) % SHARDS
    }

    /// Забывает биомы чанка (выгрузка): они пересчитаются с тем же результатом.
    pub fn forget_chunk(&self, chunk_x: i32, chunk_z: i32) {
        let chunk = (chunk_x, chunk_z);
        self.shards[Self::shard_of(chunk)]
            .lock()
            .unwrap()
            .remove(&chunk);
    }

    pub fn min_quart(&self) -> i32 {
        self.min_quart
    }

    pub fn max_quart(&self) -> i32 {
        self.min_quart + self.cells_y - 1
    }

    /// Порядковый номер ячейки в порядке заполнения чанка.
    fn order(&self, qx: i32, qy_rel: i32, qz: i32) -> usize {
        ((qy_rel >> 2) as usize) * 64
            + ((qx & 3) as usize) * 16
            + ((qy_rel & 3) as usize) * 4
            + (qz & 3) as usize
    }

    fn resolve(
        &self,
        memo: &mut [u16],
        sampler: &ClimateSampler,
        biomes: &MultiNoiseBiomes,
        (cx, cz): (i32, i32),
        order: usize,
    ) -> usize {
        if memo[order] != 0 {
            return memo[order] as usize - 1;
        }
        let section = (order >> 6) as i32;
        let rest = (order & 63) as i32;
        let qx = (cx << 2) + (rest >> 4);
        let qy = self.min_quart + section * 4 + ((rest >> 2) & 3);
        let qz = (cz << 2) + (rest & 3);
        let target = sampler.sample(qx, qy, qz);
        let list = biomes.list();
        let info = list.tie_info_hinted(&target, sampler.hint.get());
        sampler.hint.set(Some(info.first));
        let leaf = if info.unique || order == 0 {
            info.first
        } else {
            let previous = self.resolve(memo, sampler, biomes, (cx, cz), order - 1);
            if list.distance_to(previous, &target) == info.distance {
                previous
            } else {
                info.first
            }
        };
        memo[order] = leaf as u16 + 1;
        leaf
    }

    /// Биом квартовой ячейки (высота зажимается в границы мира).
    pub fn noise_biome(
        &self,
        sampler: &ClimateSampler,
        biomes: &MultiNoiseBiomes,
        qx: i32,
        qy: i32,
        qz: i32,
    ) -> &'static str {
        if biomes.is_end() {
            let qy = qy.clamp(self.min_quart, self.max_quart());
            return biomes.end_biome_at(sampler, qx, qy, qz);
        }
        biomes
            .list()
            .value(self.noise_leaf(sampler, biomes, qx, qy, qz))
    }

    /// Лист таблицы параметров для квартовой ячейки (не для Энда).
    pub fn noise_leaf(
        &self,
        sampler: &ClimateSampler,
        biomes: &MultiNoiseBiomes,
        qx: i32,
        qy: i32,
        qz: i32,
    ) -> usize {
        let qy = qy.clamp(self.min_quart, self.max_quart());
        let chunk = (qx >> 2, qz >> 2);
        let slot = {
            let mut map = self.shards[Self::shard_of(chunk)].lock().unwrap();
            map.entry(chunk)
                .or_insert_with(|| {
                    std::sync::Arc::new(std::sync::Mutex::new(vec![
                        0;
                        (self.cells_y as usize) << 4
                    ]))
                })
                .clone()
        };
        let mut memo = slot.lock().unwrap();
        let order = self.order(qx, qy - self.min_quart, qz);
        self.resolve(&mut memo, sampler, biomes, chunk, order)
    }
}

/// Биомы мира: квартовая сетка из хранилища и зум до блоков.
pub struct BiomeLookup<'a> {
    sampler: ClimateSampler<'a>,
    biomes: &'a MultiNoiseBiomes,
    store: &'a BiomeStore,
    zoom_seed: i64,
    corners: Vec<Corner>,
}

impl<'a> BiomeLookup<'a> {
    pub fn new(
        sampler: ClimateSampler<'a>,
        biomes: &'a MultiNoiseBiomes,
        store: &'a BiomeStore,
        world_seed: i64,
    ) -> Self {
        Self {
            sampler,
            biomes,
            store,
            zoom_seed: obfuscate_seed(world_seed),
            corners: vec![
                Corner {
                    x: i32::MIN,
                    y: 0,
                    z: 0,
                    f: [0.0; 3],
                };
                CORNER_CACHE
            ],
        }
    }

    /// Биом квартовой ячейки, как он хранится в чанке.
    pub fn noise_biome(&mut self, qx: i32, qy: i32, qz: i32) -> &'static str {
        self.store
            .noise_biome(&self.sampler, self.biomes, qx, qy, qz)
    }

    /// Лист квартовой ячейки (только для миров с таблицей параметров, не для Энда).
    pub fn noise_leaf(&mut self, qx: i32, qy: i32, qz: i32) -> usize {
        self.store
            .noise_leaf(&self.sampler, self.biomes, qx, qy, qz)
    }

    /// Границы квартовой высоты хранилища.
    pub fn quart_range(&self) -> (i32, i32) {
        (self.store.min_quart(), self.store.max_quart())
    }

    /// `BiomeManager.getBiome(pos)`.
    pub fn biome_at(&mut self, x: i32, y: i32, z: i32) -> &'static str {
        let seed = self.zoom_seed;
        let corners = &mut self.corners;
        let (qx, qy, qz) = zoom_quart_with(x, y, z, |cx, cy, cz| {
            let i = (((cy & 127) as usize) << 6) | (((cx & 7) as usize) << 3) | (cz & 7) as usize;
            let c = &mut corners[i];
            if c.x != cx || c.y != cy || c.z != cz {
                *c = Corner {
                    x: cx,
                    y: cy,
                    z: cz,
                    f: corner_fiddles(seed, cx, cy, cz),
                };
            }
            c.f
        });
        self.noise_biome(qx, qy, qz)
    }
}
