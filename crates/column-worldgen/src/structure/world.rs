//! Структуры мира: старты по чанкам, ссылки на них и борода для стадии шума.
//!
//! Старты это чистая функция зерна: любой поток может посчитать старт любого чанка, результат
//! кэшируется и разделяется. Ссылки чанка (`STRUCTURE_REFERENCES`): старты из квадрата 17x17
//! вокруг него, чьи объемы пересекают чанк по горизонтали.

use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use super::beardifier::{Adjustment, Beardifier};
use super::generate::{Generator, Start, Structures};
use super::piece::Piece;
use super::place::{PlaceEnv, place_in_chunk};
use super::placement::{Kind, StructureSets};
use crate::biome_source::{ClimateSampler, MultiNoiseBiomes};
use crate::climate::Searcher;
use crate::data::{DataDir, Result};
use crate::features::level::FeatureLevel;
use crate::features::{FRandom, STRUCTURE_STEPS, StructurePass};
use crate::noise_chunk::WorldNoise;
use crate::search::{Effort, Found, first_match};

/// Радиус поиска ссылок: самые дальние старты, чьи части могут достичь чанка (`createReferences`).
const REFERENCE_RANGE: i32 = 8;
/// Сторона окна ссылок в чанках.
const WINDOW: usize = 2 * REFERENCE_RANGE as usize + 1;

/// Клетки кольца решетки: по `x`, внутри по `z`.
fn perimeter(ring: i32) -> impl Iterator<Item = (i32, i32)> + Send {
    (-ring..=ring).flat_map(move |x| {
        // внутри кольца нужны только два края
        let step = if x.abs() == ring { 1 } else { 2 * ring };
        (-ring..=ring)
            .step_by(step.max(1) as usize)
            .map(move |z| (x, z))
    })
}

/// Старт и "живое" состояние его частей, меняющееся при размещении (см. `place`).
pub struct StartEntry {
    pub start: Arc<Start>,
    live: Mutex<Option<Vec<Piece>>>,
}

impl StartEntry {
    fn new(start: Start) -> Self {
        Self {
            start: Arc::new(start),
            live: Mutex::new(None),
        }
    }

    /// `StructureStart.placeInChunk` над живыми частями.
    pub fn place(
        &self,
        env: &PlaceEnv,
        level: &mut FeatureLevel,
        random: &mut FRandom,
        chunk: (i32, i32),
    ) {
        let mut live = self.live.lock().unwrap();
        let pieces = live.get_or_insert_with(|| self.start.pieces.clone());
        place_in_chunk(pieces, env, level, random, chunk);
    }
}

/// Старты одного чанка.
#[derive(Default)]
struct StartCell {
    /// Взят потоком на расчет: подсказка остальным, что значение уже в работе.
    claimed: AtomicBool,
    starts: OnceLock<Starts>,
}

type Cell = Arc<StartCell>;
type Starts = Arc<Vec<Arc<StartEntry>>>;

pub struct StructureWorld {
    sets: StructureSets,
    structures: Structures,
    /// Старты по чанкам (в том числе пустые), в порядке наборов.
    starts: Mutex<HashMap<(i32, i32), Cell>>,
    adjustments: HashMap<String, Adjustment>,
    /// Структуры реестра по шагам: порядок задает `index` в `setFeatureSeed`.
    step_order: Vec<Vec<String>>,
}

impl StructureWorld {
    /// Загружает наборы и считает кольца стронгхолдов (`generateRingPositions`).
    pub fn new(
        data: &DataDir,
        world: &WorldNoise,
        biomes: &MultiNoiseBiomes,
        seed: i64,
        // `structure_overrides` плоского мира: только эти наборы
        only: Option<&[String]>,
    ) -> Result<Self> {
        let possible: BTreeSet<String> = biomes
            .list()
            .values()
            .iter()
            .map(|(_, b)| b.to_string())
            .collect();
        let mut sets = StructureSets::load(data, seed, &possible)?;
        if let Some(only) = only {
            let short = |id: &str| id.strip_prefix("minecraft:").unwrap_or(id).to_string();
            let only: BTreeSet<String> = only.iter().map(|id| short(id)).collect();
            sets.sets.retain(|set| only.contains(&short(&set.id)));
        }
        {
            let sampler = ClimateSampler::new(&world.graph, &world.noises, world.router);
            let searcher = RefCell::new(Searcher::new());
            sets.generate_rings(&|qx, qy, qz| {
                biomes.biome_at(&sampler, &mut searcher.borrow_mut(), qx, qy, qz)
            });
        }
        let structures = Structures::load(data, &sets.sets)?;
        let adjustments = structures
            .by_id
            .iter()
            .map(|(id, s)| (id.clone(), Adjustment::parse(&s.terrain_adaptation)))
            .collect();
        let step_order = registry_order(data)?;
        Ok(Self {
            sets,
            structures,
            starts: Mutex::new(HashMap::new()),
            adjustments,
            step_order,
        })
    }

    /// Ближайшая к `from` структура из `wanted`, `radius` это число колец решетки размещения.
    /// Отдает точку метки и имя; порядок выбора как у `findNearestMapStructure`.
    pub(crate) fn nearest<'g>(
        &self,
        generator: &(dyn Fn() -> Generator<'g> + Sync),
        wanted: &[String],
        from: (i32, i32, i32),
        radius: i32,
        effort: Effort,
        taken: &(dyn Fn((i32, i32)) -> bool + Sync),
    ) -> Option<Found<String>> {
        // наборы в порядке появления нужных структур
        let mut scans: Vec<(usize, Vec<&String>)> = Vec::new();
        for name in wanted {
            for (index, set) in self.sets.sets.iter().enumerate() {
                if !set.structures.iter().any(|e| &e.structure == name)
                    || !self.structures.set_supported(set)
                {
                    continue;
                }
                match scans.iter_mut().find(|(i, _)| *i == index) {
                    Some((_, names)) => names.push(name),
                    None => scans.push((index, vec![name])),
                }
            }
        }
        let distance = |(x, y, z): (i32, i32, i32)| {
            let square = |a: i32, b: i32| (f64::from(a) - f64::from(b)).powi(2);
            square(x, from.0) + square(y, from.1) + square(z, from.2)
        };
        let found_at = |generator: &mut Generator,
                        index: usize,
                        names: &[&String],
                        (cx, cz): (i32, i32)| {
            if !self.sets.is_structure_chunk(index, cx, cz) || taken((cx, cz)) {
                return None;
            }
            let set = &self.sets.sets[index];
            // сначала только нужные: там, где ни одна не подходит, жребий не тянется
            let possible = |name: &&String| self.structures.possible(generator, name, cx, cz);
            if set.structures.len() > 1 && !names.iter().any(possible) {
                return None;
            }
            // постройки не собираются: ответу нужно только имя
            let picked = self.structures.pick_for_set(generator, set, cx, cz)?;
            let (x, y, z) = set.placement.locate_offset;
            names
                .iter()
                .any(|name| *name == picked)
                .then(|| (((cx << 4) + x, y, (cz << 4) + z), picked.to_string()))
        };
        let mut nearest: Option<Found<String>> = None;
        let mut best = f64::MAX;
        let mut consider = |found: Found<String>| {
            if distance(found.0) < best {
                best = distance(found.0);
                nearest = Some(found);
            }
        };
        let mut spread = Vec::new();
        for (index, names) in &scans {
            match self.sets.sets[*index].placement.kind {
                Kind::ConcentricRings { .. } => {
                    let mut ring = self
                        .sets
                        .ring_positions(*index)
                        .unwrap_or_default()
                        .to_vec();
                    // от ближних к дальним, равные остаются в прежнем порядке
                    ring.sort_by(|a, b| {
                        let at = |(cx, cz): (i32, i32)| ((cx << 4) + 8, 32, (cz << 4) + 8);
                        distance(at(*a)).total_cmp(&distance(at(*b)))
                    });
                    let found = first_match(ring.into_iter(), 1, effort, generator, |g, chunk| {
                        found_at(g, *index, names, chunk)
                    });
                    found.into_iter().for_each(&mut consider);
                }
                Kind::RandomSpread { spacing, .. } => spread.push((*index, names, spacing)),
            }
        }
        let (origin_x, origin_z) = (from.0 >> 4, from.2 >> 4);
        let candidates = |index: usize, spacing: i32, ring: i32| {
            perimeter(ring).filter_map(move |(x, z)| {
                let sector = (origin_x + spacing * x, origin_z + spacing * z);
                self.sets.candidate(index, sector.0, sector.1)
            })
        };
        // один набор: первая находка по кольцам и есть ответ, потоки идут по всем кольцам разом
        if let [(index, names, spacing)] = spread.as_slice() {
            let all = (0..=radius).flat_map(|ring| candidates(*index, *spacing, ring));
            let found = first_match(all, 1, effort, generator, |g, chunk| {
                found_at(g, *index, names, chunk)
            });
            found.into_iter().for_each(&mut consider);
            return nearest;
        }
        for ring in 0..=radius {
            let mut any = false;
            for &(index, names, spacing) in &spread {
                let all = candidates(index, spacing, ring);
                let found = first_match(all, 1, effort, generator, |g, chunk| {
                    found_at(g, index, names, chunk)
                });
                any |= found.is_some();
                found.into_iter().for_each(&mut consider);
            }
            if any || effort.cancel.load(Ordering::Relaxed) {
                break;
            }
        }
        nearest
    }

    /// Старты, созданные в чанке (`ChunkAccess.getAllStarts`): общий кэш всех потоков.
    fn fill(&self, cell: &StartCell, generator: &Generator, cx: i32, cz: i32) -> Starts {
        cell.starts
            .get_or_init(|| {
                let mut out = Vec::new();
                for (index, set) in self.sets.sets.iter().enumerate() {
                    if !self.structures.set_supported(set)
                        || !self.sets.is_structure_chunk(index, cx, cz)
                    {
                        continue;
                    }
                    if let Some(start) = self.structures.create_for_set(generator, set, cx, cz) {
                        out.push(Arc::new(StartEntry::new(start)));
                    }
                }
                Arc::new(out)
            })
            .clone()
    }

    /// Старты чанков окна ссылок вокруг `(cx, cz)`: по `z`, внутри по `x`. Сначала поток считает
    /// ничьи чанки и только потом ждет те, что взяли другие.
    fn window(&self, generator: &Generator, cx: i32, cz: i32) -> Vec<Starts> {
        let at = |i: usize| {
            (
                cx - REFERENCE_RANGE + (i % WINDOW) as i32,
                cz - REFERENCE_RANGE + (i / WINDOW) as i32,
            )
        };
        let cells: Vec<Cell> = {
            let mut map = self.starts.lock().unwrap();
            (0..WINDOW * WINDOW)
                .map(|i| map.entry(at(i)).or_default().clone())
                .collect()
        };
        for (i, cell) in cells.iter().enumerate() {
            if !cell.claimed.swap(true, Ordering::Relaxed) {
                let (x, z) = at(i);
                self.fill(cell, generator, x, z);
            }
        }
        cells
            .iter()
            .enumerate()
            .map(|(i, cell)| {
                let (x, z) = at(i);
                self.fill(cell, generator, x, z)
            })
            .collect()
    }

    /// Старты, ссылающиеся на чанк, у которых подгонка рельефа не `none`
    /// (`StructureManager.startsForStructure` по ссылкам).
    pub fn references(
        &self,
        generator: &Generator,
        cx: i32,
        cz: i32,
    ) -> Vec<(Arc<Start>, Adjustment)> {
        let (min_x, min_z) = (cx * 16, cz * 16);
        let mut out = Vec::new();
        for starts in self.window(generator, cx, cz) {
            for entry in starts.iter() {
                let start = &entry.start;
                let adjustment = self.adjustments[&start.structure];
                if adjustment == Adjustment::None {
                    continue;
                }
                if start
                    .bounding_box()
                    .intersects_xz(min_x, min_z, min_x + 15, min_z + 15)
                {
                    out.push((start.clone(), adjustment));
                }
            }
        }
        out
    }

    /// Структуры реестра по шагам: порядок задает `index` в `setFeatureSeed`.
    pub fn step_order(&self) -> &[Vec<String>] {
        &self.step_order
    }

    /// Все старты, ссылающиеся на чанк (без разбора подгонки рельефа), по чанкам-источникам.
    pub fn all_references(&self, generator: &Generator, cx: i32, cz: i32) -> Vec<Arc<StartEntry>> {
        let (min_x, min_z) = (cx * 16, cz * 16);
        // `createReferences`: x снаружи, z внутри; ссылки каждой структуры копятся в
        // `LongOpenHashSet`, и старты отдаются в порядке обхода этого множества.
        let mut by_structure: Vec<(Vec<(i32, i32)>, Vec<Arc<StartEntry>>)> = Vec::new();
        let mut index: HashMap<String, usize> = HashMap::new();
        let window = self.window(generator, cx, cz);
        for (dx, sx) in (cx - REFERENCE_RANGE..=cx + REFERENCE_RANGE).enumerate() {
            for (dz, sz) in (cz - REFERENCE_RANGE..=cz + REFERENCE_RANGE).enumerate() {
                for entry in window[dz * WINDOW + dx].iter() {
                    if !entry.start.bounding_box().intersects_xz(
                        min_x,
                        min_z,
                        min_x + 15,
                        min_z + 15,
                    ) {
                        continue;
                    }
                    let slot = *index
                        .entry(entry.start.structure.clone())
                        .or_insert_with(|| {
                            by_structure.push((Vec::new(), Vec::new()));
                            by_structure.len() - 1
                        });
                    by_structure[slot].0.push((sx, sz));
                    by_structure[slot].1.push(entry.clone());
                }
            }
        }
        let mut out = Vec::new();
        for (keys, entries) in by_structure {
            for i in long_open_hash_set_order(&keys) {
                out.push(entries[i].clone());
            }
        }
        out
    }

    /// Размещение структур центрального чанка области для `Decorator::decorate_with`.
    pub fn pass<'a>(
        &'a self,
        env: PlaceEnv<'a, 'a>,
        generator: &Generator,
        chunk: (i32, i32),
    ) -> Pass<'a> {
        Pass {
            world: self,
            env,
            refs: self.all_references(generator, chunk.0, chunk.1),
            chunk,
        }
    }

    /// Борода для стадии шума чанка.
    pub fn beardifier(&self, generator: &Generator, cx: i32, cz: i32) -> Arc<Beardifier> {
        Arc::new(Beardifier::for_chunk(
            &self.references(generator, cx, cz),
            cx,
            cz,
        ))
    }
}

/// Размещение структур одного чанка (`StructurePass`).
pub struct Pass<'a> {
    world: &'a StructureWorld,
    env: PlaceEnv<'a, 'a>,
    refs: Vec<Arc<StartEntry>>,
    chunk: (i32, i32),
}

impl StructurePass for Pass<'_> {
    fn place_step(
        &mut self,
        level: &mut FeatureLevel,
        random: &mut FRandom,
        decoration_seed: i64,
        step: usize,
    ) {
        let Some(structures) = self.world.step_order.get(step) else {
            return;
        };
        for (index, id) in structures.iter().enumerate() {
            random.set_feature_seed(decoration_seed, index as i32, step as i32);
            for entry in self.refs.iter().filter(|e| &e.start.structure == id) {
                entry.place(&self.env, level, random, self.chunk);
            }
        }
    }
}

/// Структуры реестра по шагам генерации в порядке реестра (по идентификатору).
fn registry_order(data: &DataDir) -> Result<Vec<Vec<String>>> {
    let dir = data.root().join("data/minecraft/worldgen/structure");
    let mut names: Vec<String> = std::fs::read_dir(&dir)
        .map_err(|e| format!("{}: {e}", dir.display()))?
        .filter_map(|e| e.ok())
        .filter_map(|e| e.file_name().to_str().map(str::to_string))
        .filter_map(|n| n.strip_suffix(".json").map(str::to_string))
        .collect();
    names.sort();
    let mut order = vec![Vec::new(); STRUCTURE_STEPS];
    for name in names {
        let id = format!("minecraft:{name}");
        let json = data.worldgen("structure", &id)?;
        let step = json
            .get("step")
            .and_then(|s| s.as_str())
            .ok_or("у структуры нет step")?;
        let index = [
            "raw_generation",
            "lakes",
            "local_modifications",
            "underground_structures",
            "surface_structures",
            "strongholds",
            "underground_ores",
            "underground_decoration",
            "fluid_springs",
            "vegetal_decoration",
            "top_layer_modification",
        ]
        .iter()
        .position(|s| *s == step)
        .ok_or_else(|| format!("неизвестный шаг {step}"))?;
        order[index].push(id);
    }
    Ok(order)
}

/// Порядок обхода `it.unimi.dsi.fastutil.longs.LongOpenHashSet` после добавления ключей
/// `ChunkPos.pack` в заданном порядке: индексы ключей в порядке итератора.
///
/// Таблица открытой адресации с линейным пробированием: начальный размер 32, коэффициент 0,75,
/// при заполнении удвоение с переносом ключей от конца таблицы; итератор идет с конца.
fn long_open_hash_set_order(keys: &[(i32, i32)]) -> Vec<usize> {
    fn mix(x: u64) -> u64 {
        let h = x.wrapping_mul(0x9E37_79B9_7F4A_7C15);
        let h = h ^ (h >> 32);
        h ^ (h >> 16)
    }
    fn array_size(expected: usize) -> usize {
        let need = (expected as f64 / 0.75).ceil() as usize;
        need.next_power_of_two().max(2)
    }
    let pack = |(x, z): (i32, i32)| (x as u32 as u64) | ((z as u32 as u64) << 32);
    let mut n = array_size(16);
    let mut max_fill = ((n as f64 * 0.75).ceil() as usize).min(n - 1);
    // Ячейка: индекс ключа + 1 (0, если пусто), чтобы помнить исходный порядок.
    let mut table: Vec<usize> = vec![0; n];
    let mut raw: Vec<u64> = vec![0; n];
    let mut has_null = None;
    let mut size = 0usize;
    for (i, &k) in keys.iter().enumerate() {
        let key = pack(k);
        if key == 0 {
            if has_null.is_none() {
                has_null = Some(i);
                size += 1;
            }
            continue;
        }
        let mask = n - 1;
        let mut pos = (mix(key) as usize) & mask;
        let mut present = false;
        while table[pos] != 0 {
            if raw[pos] == key {
                present = true;
                break;
            }
            pos = (pos + 1) & mask;
        }
        if present {
            continue;
        }
        table[pos] = i + 1;
        raw[pos] = key;
        let before = size;
        size += 1;
        if before >= max_fill {
            let new_n = array_size(size + 1);
            let mut new_table = vec![0usize; new_n];
            let mut new_raw = vec![0u64; new_n];
            let new_mask = new_n - 1;
            for old in (0..n).rev() {
                if table[old] == 0 {
                    continue;
                }
                let mut p = (mix(raw[old]) as usize) & new_mask;
                while new_table[p] != 0 {
                    p = (p + 1) & new_mask;
                }
                new_table[p] = table[old];
                new_raw[p] = raw[old];
            }
            n = new_n;
            max_fill = ((n as f64 * 0.75).ceil() as usize).min(n - 1);
            table = new_table;
            raw = new_raw;
        }
    }
    let mut order = Vec::with_capacity(size);
    if let Some(i) = has_null {
        order.push(i);
    }
    for pos in (0..n).rev() {
        if table[pos] != 0 {
            order.push(table[pos] - 1);
        }
    }
    order
}
