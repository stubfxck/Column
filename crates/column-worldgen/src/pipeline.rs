//! Конвейер чанков: чистые стадии (шум, поверхность, карверы) и стадия FEATURES с каноническим порядком.
//!
//! Чистые стадии зависят только от зерна и координат, поэтому идут параллельно как угодно.
//! FEATURES читает и пишет 3x3 чанка, и итог зависит от порядка соседей. Здесь порядок задает
//! вызывающий: `order` это последовательность запросов, как очередь тикетов в ванили. Результат
//! определяется только этой последовательностью и не зависит от числа потоков: задача `i`
//! стартует, когда завершены все более ранние задачи, область записи которых (3x3) пересекается
//! с ее областью, то есть чанки на расстоянии Чебышева не больше 2. Независимые области мира
//! декорируются одновременно.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Instant;

use crate::biome_source::MultiNoiseBiomes;
use crate::carver::Carvers;
use crate::data::DataDir;
use crate::dimension::Dimension;
use crate::features::Decorator;
use crate::features::level::{BlockData, ChunkData, FeatureLevel};
use crate::features::providers::Vertical;
use crate::light::{ChunkLight, Region, light_region};
use crate::noise_chunk::{NoiseChunk, WorldNoise};
use crate::paged::Paged;
use crate::structure::generate::Generator;
use crate::structure::place::PlaceEnv;
use crate::structure::world::StructureWorld;
use crate::surface::SurfaceWorld;

/// Суммарное время стадий по всем потокам, наносекунды.
#[derive(Default)]
pub struct Timing {
    pub pre_features: AtomicU64,
    pub decorate: AtomicU64,
    pub light: AtomicU64,
}

/// Общее неизменяемое состояние мира для всех потоков.
pub struct Pipeline<'a> {
    pub world: &'a WorldNoise,
    pub surface: &'a SurfaceWorld,
    pub carvers: &'a Carvers,
    pub biomes: &'a MultiNoiseBiomes,
    pub blocks: &'a BlockData,
    pub decorator: &'a Decorator,
    pub vert: Vertical,
    pub seed: i64,
    pub sea_level: i32,
    /// Измерение: от него зависят свет и правила блоков.
    pub dimension: &'static Dimension,
    /// Структуры мира и данные для их генерации; без них борода пуста.
    pub structures: Option<(&'a StructureWorld, &'a DataDir)>,
    pub timing: Timing,
}

/// Состояние задачи.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Status {
    Waiting,
    Running,
    Done,
}

struct State {
    /// Готовые чанки, которых сейчас никто не держит.
    chunks: HashMap<(i32, i32), ChunkData>,
    /// Состояние чистых стадий по чанкам охвата.
    pre: HashMap<(i32, i32), Status>,
    /// Состояние FEATURES по индексам `order`.
    decor: Vec<Status>,
    decor_left: usize,
    /// Состояние LIGHT по индексам `order`.
    light: Vec<Status>,
    light_left: usize,
}

impl<'a> Pipeline<'a> {
    /// Чанк после шума, поверхности и карверов: все, что нужно до FEATURES.
    pub fn pre_features(&self, x: i32, z: i32) -> ChunkData {
        let generator = self.generator();
        self.pre_features_with(generator.as_ref(), x, z)
    }

    /// Генератор структур для одного потока (его кэши не разделяются между потоками).
    pub fn generator(&self) -> Option<Generator<'a>> {
        self.structures
            .map(|(_, data)| Generator::new(self.world, self.biomes, self.seed, data, self.blocks))
    }

    pub fn pre_features_with(&self, generator: Option<&Generator>, x: i32, z: i32) -> ChunkData {
        let started = Instant::now();
        let mut blocks = vec![0u16; self.vert.height as usize * 256];
        let mut noise = NoiseChunk::new(self.world, x, z);
        // в плоском мире только слои: без бороды построек, поверхности и карверов
        let shaped = self.world.flat.is_none();
        if let (Some((world, _)), Some(generator), true) = (self.structures, generator, shaped) {
            noise = noise.with_beardifier(world.beardifier(generator, x, z));
        }
        let mut marks = noise.fill(x, z, &mut blocks);
        if shaped {
            marks.extend(
                self.surface
                    .build_surface(self.world, self.biomes, x, z, &mut blocks),
            );
            marks.extend(self.carvers.carve_chunk(
                self.world,
                self.surface,
                self.biomes,
                x,
                z,
                &mut blocks,
            ));
        }
        let mut chunk = ChunkData::new(x, z, blocks, self.blocks, self.vert.min_y);
        chunk.mark_cells(&marks);
        chunk.biomes = Arc::new(self.chunk_biomes(x, z));
        self.timing
            .pre_features
            .fetch_add(started.elapsed().as_nanos() as u64, Ordering::Relaxed);
        chunk
    }

    /// Биомы чанка по четвертям (`ChunkData::biomes`), как стадия BIOMES ванили.
    fn chunk_biomes(&self, x: i32, z: i32) -> Vec<&'static str> {
        let mut lookup = self.surface.biome_lookup(self.world, self.biomes);
        let (qx0, qz0, qy0) = (x << 2, z << 2, self.vert.min_y >> 2);
        let height = self.vert.height >> 2;
        let mut out = Vec::with_capacity(height as usize * 16);
        for qy in 0..height {
            for qz in 0..4 {
                for qx in 0..4 {
                    out.push(lookup.noise_biome(qx0 + qx, qy0 + qy, qz0 + qz));
                }
            }
        }
        out
    }

    /// FEATURES центра `center`: `chunks` это 3x3 в порядке z снаружи, x внутри (центр пятый).
    pub fn decorate(
        &self,
        generator: Option<&Generator>,
        center: (i32, i32),
        chunks: Vec<ChunkData>,
    ) -> Vec<ChunkData> {
        let started = Instant::now();
        let lookup = self.surface.biome_lookup(self.world, self.biomes);
        let mut level = FeatureLevel::new(
            self.blocks,
            self.vert,
            self.seed,
            self.sea_level,
            center,
            chunks,
            lookup,
        );
        match (self.structures, generator) {
            (Some((world, _)), Some(generator)) => {
                let env = PlaceEnv {
                    generator,
                    blocks: self.blocks,
                    decorator: self.decorator,
                };
                let mut pass = world.pass(env, generator, center);
                self.decorator.decorate_with(&mut level, Some(&mut pass));
            }
            _ => self.decorator.decorate(&mut level),
        }
        let chunks = level.into_chunks();
        self.timing
            .decorate
            .fetch_add(started.elapsed().as_nanos() as u64, Ordering::Relaxed);
        chunks
    }

    /// Последовательная эталонная реализация: чанки охвата строятся по порядку, затем декорация.
    pub fn generate_sequential(&self, order: &[(i32, i32)]) -> HashMap<(i32, i32), ChunkData> {
        let mut chunks: HashMap<(i32, i32), ChunkData> = HashMap::new();
        let generator = self.generator();
        for &(cx, cz) in order {
            for dz in -1..=1 {
                for dx in -1..=1 {
                    let key = (cx + dx, cz + dz);
                    chunks.entry(key).or_insert_with(|| {
                        self.pre_features_with(generator.as_ref(), key.0, key.1)
                    });
                }
            }
            let keys = footprint(cx, cz);
            let taken: Vec<ChunkData> = keys.iter().map(|k| chunks.remove(k).unwrap()).collect();
            for c in self.decorate(generator.as_ref(), (cx, cz), taken) {
                chunks.insert((c.x, c.z), c);
            }
        }
        for &(cx, cz) in order {
            let region = self.gather_light(footprint(cx, cz).iter().map(|k| &chunks[k]));
            let light = self.light(&region);
            chunks.get_mut(&(cx, cz)).unwrap().light = Some(Box::new(light));
        }
        chunks
    }

    pub(crate) fn gather_light<'c>(&self, chunks: impl Iterator<Item = &'c ChunkData>) -> Region {
        let blocks: Vec<&Paged<u16>> = chunks.map(|c| &c.blocks).collect();
        let mut region = Region::gather(self.blocks, &blocks, self.vert.height);
        region.sky = self.dimension.sky_light;
        region
    }

    /// LIGHT центра по собранной области.
    pub fn light(&self, region: &Region) -> ChunkLight {
        let started = Instant::now();
        let light = light_region(self.blocks, region);
        self.timing
            .light
            .fetch_add(started.elapsed().as_nanos() as u64, Ordering::Relaxed);
        light
    }

    /// Параллельная генерация. Результат равен `generate_sequential(order)` при любом `threads`.
    ///
    /// Каждый центр в `order` должен встречаться один раз.
    pub fn generate(&self, order: &[(i32, i32)], threads: usize) -> HashMap<(i32, i32), ChunkData> {
        let n = order.len();
        let index: HashMap<(i32, i32), usize> =
            order.iter().enumerate().map(|(i, &c)| (c, i)).collect();
        assert_eq!(index.len(), n, "центры в порядке не должны повторяться");
        // Чанки охвата по возрастанию наименьшего индекса задачи, которой они нужны.
        let mut first_need: HashMap<(i32, i32), usize> = HashMap::new();
        for (i, &(cx, cz)) in order.iter().enumerate() {
            for k in footprint(cx, cz) {
                first_need.entry(k).or_insert(i);
            }
        }
        let mut queue: Vec<((i32, i32), usize)> = first_need.into_iter().collect();
        queue.sort_by_key(|&(k, i)| (i, k));
        let state = Mutex::new(State {
            chunks: HashMap::new(),
            pre: queue.iter().map(|&(k, _)| (k, Status::Waiting)).collect(),
            decor: vec![Status::Waiting; n],
            decor_left: n,
            light: vec![Status::Waiting; n],
            light_left: n,
        });
        let cv = Condvar::new();
        std::thread::scope(|scope| {
            for _ in 0..threads.max(1) {
                scope.spawn(|| self.worker(order, &index, &queue, &state, &cv));
            }
        });
        state.into_inner().unwrap().chunks
    }

    fn worker(
        &self,
        order: &[(i32, i32)],
        index: &HashMap<(i32, i32), usize>,
        queue: &[((i32, i32), usize)],
        state: &Mutex<State>,
        cv: &Condvar,
    ) {
        let generator = self.generator();
        enum Task {
            Pre((i32, i32)),
            Decorate(usize, Vec<ChunkData>),
            Light(usize, Region),
        }
        loop {
            let task = {
                let mut st = state.lock().unwrap();
                loop {
                    if st.decor_left == 0 && st.light_left == 0 {
                        return;
                    }
                    if let Some(i) = ready_decoration(order, index, &st) {
                        let (cx, cz) = order[i];
                        st.decor[i] = Status::Running;
                        let taken = footprint(cx, cz)
                            .iter()
                            .map(|k| st.chunks.remove(k).expect("чанк охвата отсутствует"))
                            .collect();
                        break Task::Decorate(i, taken);
                    }
                    if let Some(i) = ready_light(order, index, &st) {
                        let (cx, cz) = order[i];
                        st.light[i] = Status::Running;
                        let region =
                            self.gather_light(footprint(cx, cz).iter().map(|k| &st.chunks[k]));
                        break Task::Light(i, region);
                    }
                    if let Some(&(k, _)) = queue.iter().find(|(k, _)| st.pre[k] == Status::Waiting)
                    {
                        st.pre.insert(k, Status::Running);
                        break Task::Pre(k);
                    }
                    st = cv.wait(st).unwrap();
                }
            };
            match task {
                Task::Pre((x, z)) => {
                    let chunk = self.pre_features_with(generator.as_ref(), x, z);
                    let mut st = state.lock().unwrap();
                    st.chunks.insert((x, z), chunk);
                    st.pre.insert((x, z), Status::Done);
                }
                Task::Decorate(i, taken) => {
                    let out = self.decorate(generator.as_ref(), order[i], taken);
                    let mut st = state.lock().unwrap();
                    for c in out {
                        st.chunks.insert((c.x, c.z), c);
                    }
                    st.decor[i] = Status::Done;
                    st.decor_left -= 1;
                }
                Task::Light(i, region) => {
                    let light = self.light(&region);
                    let mut st = state.lock().unwrap();
                    st.chunks
                        .get_mut(&order[i])
                        .expect("чанк света отсутствует")
                        .light = Some(Box::new(light));
                    st.light[i] = Status::Done;
                    st.light_left -= 1;
                }
            }
            cv.notify_all();
        }
    }
}

/// 3x3 вокруг центра в порядке `FeatureLevel` (z снаружи, x внутри).
pub(crate) fn footprint(cx: i32, cz: i32) -> [(i32, i32); 9] {
    // по строкам с запада на восток, сначала северная; без выделения памяти: зовется на каждом
    // чанке с тиками и по девять раз на правку
    std::array::from_fn(|i| (cx + i as i32 % 3 - 1, cz + i as i32 / 3 - 1))
}

/// Первая по порядку задача FEATURES, которую можно начинать.
fn ready_decoration(
    order: &[(i32, i32)],
    index: &HashMap<(i32, i32), usize>,
    st: &State,
) -> Option<usize> {
    'tasks: for (i, &(cx, cz)) in order.iter().enumerate() {
        if st.decor[i] != Status::Waiting {
            continue;
        }
        // Все 9 чанков охвата готовы и свободны.
        if !footprint(cx, cz).iter().all(|k| st.chunks.contains_key(k)) {
            continue;
        }
        // Более ранние задачи с пересекающейся областью записи завершены.
        for dz in -2..=2 {
            for dx in -2..=2 {
                if let Some(&j) = index.get(&(cx + dx, cz + dz)) {
                    if j < i && st.decor[j] != Status::Done {
                        continue 'tasks;
                    }
                }
            }
        }
        return Some(i);
    }
    None
}

/// Первая по порядку задача LIGHT, которую можно начинать: блоки области 3x3 окончательны, когда
/// завершены все FEATURES центров на расстоянии Чебышева <= 2.
fn ready_light(
    order: &[(i32, i32)],
    index: &HashMap<(i32, i32), usize>,
    st: &State,
) -> Option<usize> {
    'tasks: for (i, &(cx, cz)) in order.iter().enumerate() {
        if st.light[i] != Status::Waiting {
            continue;
        }
        for dz in -2..=2 {
            for dx in -2..=2 {
                if let Some(&j) = index.get(&(cx + dx, cz + dz)) {
                    if st.decor[j] != Status::Done {
                        continue 'tasks;
                    }
                }
            }
        }
        if footprint(cx, cz).iter().all(|k| st.chunks.contains_key(k)) {
            return Some(i);
        }
    }
    None
}
