//! Поиск ближайших биома и структуры (`/locate`, позже карты и око Края). Перебор идет в
//! несколько потоков, а находка всегда та же, что у последовательного перебора ванили.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use crate::biome_source::{ClimateSampler, obfuscate_seed, zoom_quart};
use crate::climate::Searcher;
use crate::pipeline::Pipeline;

/// Шаг поиска биома по горизонтали и высоте (`findClosestBiome3d` из `locate`).
const BIOME_STEP: i32 = 32;
const BIOME_HEIGHT_STEP: i32 = 64;
/// Сколько колонок поток берет за раз.
const BIOME_BLOCK: usize = 64;

/// Точка находки и что там нашлось.
pub type Found<T> = ((i32, i32, i32), T);

/// Сколькими потоками искать и не пора ли бросить.
#[derive(Clone, Copy)]
pub struct Effort<'a> {
    pub threads: usize,
    pub cancel: &'a AtomicBool,
}

/// Первое по порядку `places` подходящее. Потоки берут куски по очереди и останавливаются, когда
/// их кусок дальше уже найденного, поэтому все, что раньше находки, просмотрено.
pub(crate) fn first_match<P: Send, W, R: Send>(
    places: impl Iterator<Item = P> + Send,
    block: usize,
    effort: Effort,
    state: impl Fn() -> W + Sync,
    check: impl Fn(&mut W, P) -> Option<R> + Sync,
) -> Option<R> {
    let places = Mutex::new(places.enumerate());
    let best = AtomicUsize::new(usize::MAX);
    let found: Mutex<Option<(usize, R)>> = Mutex::new(None);
    let work = || {
        let mut own = None;
        loop {
            let chunk: Vec<(usize, P)> = {
                let mut places = places.lock().expect("поиск");
                places.by_ref().take(block).collect()
            };
            let past = chunk
                .first()
                .is_none_or(|&(at, _)| at > best.load(Ordering::Acquire));
            if past || effort.cancel.load(Ordering::Relaxed) {
                return;
            }
            for (at, place) in chunk {
                if at > best.load(Ordering::Acquire) {
                    break;
                }
                let own = own.get_or_insert_with(&state);
                let Some(result) = check(own, place) else {
                    continue;
                };
                let mut found = found.lock().expect("поиск");
                if found.as_ref().is_none_or(|&(earlier, _)| at < earlier) {
                    *found = Some((at, result));
                    best.store(at, Ordering::Release);
                }
                break;
            }
        }
    };
    std::thread::scope(|scope| {
        for _ in 1..effort.threads {
            scope.spawn(work);
        }
        work();
    });
    let found = found.into_inner().expect("поиск");
    found.map(|(_, result)| result)
}

/// Спираль вокруг нуля в порядке `BlockPos.spiralAround` (восток, юг).
fn spiral(radius: i32) -> impl Iterator<Item = (i32, i32)> + Send {
    const TURNS: [(i32, i32); 4] = [(1, 0), (0, 1), (-1, 0), (0, -1)];
    let (mut x, mut z) = (0, 1);
    let (mut leg, mut size, mut index) = (-1i32, 0, 0);
    std::iter::from_fn(move || {
        let (dx, dz) = TURNS[((leg + 4) % 4) as usize];
        (x, z) = (x + dx, z + dz);
        if index >= size {
            if leg >= 4 * radius {
                return None;
            }
            leg += 1;
            index = 0;
            size = leg / 2 + 1;
        }
        index += 1;
        Some((x, z))
    })
}

/// Высоты от исходной попеременно вверх и вниз (`Mth.outFromOrigin`).
fn outward(origin: i32, low: i32, high: i32, step: i32) -> Vec<i32> {
    let start = origin.clamp(low, high);
    let mut out = Vec::new();
    let mut at = start;
    loop {
        let distance = (start - at).abs();
        if start - distance < low && start + distance > high {
            return out;
        }
        out.push(at);
        let below = at <= start;
        let can_rise = start + distance + step <= high;
        let fall = start - distance - if below { step } else { 0 };
        at = if (!below || !can_rise) && fall >= low {
            fall
        } else {
            start + distance + step
        };
    }
}

impl Pipeline<'_> {
    /// `BiomeSource.findClosestBiome3d`: ближайшая по спирали клетка с биомом из `wanted` (имена
    /// без пространства) не дальше `radius` блоков.
    pub fn find_biome(
        &self,
        wanted: &[&str],
        from: (i32, i32, i32),
        radius: i32,
        effort: Effort,
    ) -> Option<Found<&'static str>> {
        let possible = self.biomes.list().values();
        if !possible.iter().any(|(_, biome)| wanted.contains(biome)) {
            return None;
        }
        let (low, high) = (self.vert.min_y + 1, self.vert.min_y + self.vert.height);
        let heights = outward(from.1, low, high, BIOME_HEIGHT_STEP);
        let world = self.world;
        first_match(
            spiral(radius / BIOME_STEP),
            BIOME_BLOCK,
            effort,
            || {
                let sampler = ClimateSampler::new(&world.graph, &world.noises, world.router);
                (sampler, Searcher::new())
            },
            |(sampler, searcher), (x, z)| {
                let (x, z) = (from.0 + x * BIOME_STEP, from.2 + z * BIOME_STEP);
                heights.iter().find_map(|&y| {
                    let biome = self
                        .biomes
                        .biome_at(sampler, searcher, x >> 2, y >> 2, z >> 2);
                    wanted.contains(&biome).then_some(((x, y, z), biome))
                })
            },
        )
    }

    /// `ChunkGenerator.findNearestMapStructure`: ближайшая структура из `wanted` (полные имена),
    /// `rings` это число колец решетки размещения.
    pub fn find_structure(
        &self,
        wanted: &[String],
        from: (i32, i32, i32),
        rings: i32,
        effort: Effort,
    ) -> Option<Found<String>> {
        self.find_structure_except(wanted, from, rings, effort, &|_| false)
    }

    /// То же, но постройки, начинающиеся в чанках `taken`, пропускаются (так ваниль не продает
    /// вторую карту к той же постройке).
    pub fn find_structure_except(
        &self,
        wanted: &[String],
        from: (i32, i32, i32),
        rings: i32,
        effort: Effort,
        taken: &(dyn Fn((i32, i32)) -> bool + Sync),
    ) -> Option<Found<String>> {
        let (structures, _) = self.structures?;
        let generator = || self.generator().expect("структуры есть");
        structures.nearest(&generator, wanted, from, rings, effort, taken)
    }

    /// Какие клетки сетки `side` на `side` с шагом `step` блоков от `origin` на высоте 0 лежат в
    /// биомах `wanted` (границы размыты, как у `BiomeManager`). Строки по `x`.
    pub fn biome_mask(
        &self,
        wanted: &[&str],
        seed: i64,
        origin: (i32, i32),
        step: i32,
        side: usize,
        threads: usize,
    ) -> Vec<bool> {
        let mut mask = vec![false; side * side];
        let zoom = obfuscate_seed(seed);
        let world = self.world;
        let rows = side.div_ceil(threads.max(1));
        std::thread::scope(|scope| {
            for (part, cells) in mask.chunks_mut(rows * side).enumerate() {
                scope.spawn(move || {
                    let sampler =
                        ClimateSampler::new(&world.graph, &world.noises, world.router);
                    let mut searcher = Searcher::new();
                    for (at, cell) in cells.iter_mut().enumerate() {
                        let (row, column) = (part * rows + at / side, at % side);
                        let x = origin.0 + column as i32 * step;
                        let z = origin.1 + row as i32 * step;
                        let (qx, qy, qz) = zoom_quart(zoom, x, 0, z);
                        let biome =
                            self.biomes
                                .biome_at(&sampler, &mut searcher, qx, qy, qz);
                        *cell = wanted.contains(&biome);
                    }
                });
            }
        });
        mask
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn walks_the_spiral_and_heights_like_vanilla() {
        let start: Vec<_> = spiral(1).take(9).collect();
        let ring = [(0, 0), (1, 0), (1, 1), (0, 1), (-1, 1), (-1, 0), (-1, -1)];
        assert_eq!(start[..7], ring);
        assert_eq!(start[7..], [(0, -1), (1, -1)]);
        assert_eq!(spiral(2).count(), 25);
        assert_eq!(outward(64, -63, 320, 64), [64, 128, 0, 192, 256, 320]);
    }

    #[test]
    fn many_threads_find_what_one_thread_finds() {
        let cancel = AtomicBool::new(false);
        for threads in [1, 8] {
            let effort = Effort {
                threads,
                cancel: &cancel,
            };
            let found = first_match(0..100_000, 7, effort, || (), |(), n| {
                (n % 977 == 976 && n > 5000).then_some(n)
            });
            assert_eq!(found, Some(5861));
        }
    }
}
