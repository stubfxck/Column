//! Структуры мира: старты по чанкам, ссылки на них и борода для стадии шума.
//!
//! Старты — чистая функция зерна: любой поток может посчитать старт любого чанка, результат
//! кэшируется и разделяется. Ссылки чанка (`STRUCTURE_REFERENCES`) — старты из квадрата 17×17
//! вокруг него, чьи объёмы пересекают чанк по горизонтали.

use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, Mutex, OnceLock};

use super::beardifier::{Adjustment, Beardifier};
use super::generate::{Generator, Start, Structures};
use super::placement::StructureSets;
use crate::biome_source::{ClimateSampler, MultiNoiseBiomes};
use crate::climate::Searcher;
use crate::data::{DataDir, Result};
use crate::noise_chunk::WorldNoise;

/// Радиус поиска ссылок: самые дальние старты, чьи части могут достичь чанка (`createReferences`).
const REFERENCE_RANGE: i32 = 8;

type Cell = Arc<OnceLock<Arc<Vec<Arc<Start>>>>>;

pub struct StructureWorld {
    sets: StructureSets,
    structures: Structures,
    /// Старты по чанкам (в том числе пустые), в порядке наборов.
    starts: Mutex<HashMap<(i32, i32), Cell>>,
    adjustments: HashMap<String, Adjustment>,
}

impl StructureWorld {
    /// Загружает наборы и считает кольца стронгхолдов (`generateRingPositions`).
    pub fn new(
        data: &DataDir,
        world: &WorldNoise,
        biomes: &MultiNoiseBiomes,
        seed: i64,
    ) -> Result<Self> {
        let possible: BTreeSet<String> = biomes
            .list()
            .values()
            .iter()
            .map(|(_, b)| b.to_string())
            .collect();
        let mut sets = StructureSets::load(data, seed, &possible)?;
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
        Ok(Self {
            sets,
            structures,
            starts: Mutex::new(HashMap::new()),
            adjustments,
        })
    }

    /// Старты, созданные в чанке (`ChunkAccess.getAllStarts`): общий кэш всех потоков.
    pub fn starts_in(&self, generator: &Generator, cx: i32, cz: i32) -> Arc<Vec<Arc<Start>>> {
        let cell = {
            let mut map = self.starts.lock().unwrap();
            map.entry((cx, cz)).or_default().clone()
        };
        cell.get_or_init(|| {
            let mut out = Vec::new();
            for (index, set) in self.sets.sets.iter().enumerate() {
                if !self.structures.set_supported(set)
                    || !self.sets.is_structure_chunk(index, cx, cz)
                {
                    continue;
                }
                if let Some(start) = self.structures.create_for_set(generator, set, cx, cz) {
                    out.push(Arc::new(start));
                }
            }
            Arc::new(out)
        })
        .clone()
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
        for sz in cz - REFERENCE_RANGE..=cz + REFERENCE_RANGE {
            for sx in cx - REFERENCE_RANGE..=cx + REFERENCE_RANGE {
                for start in self.starts_in(generator, sx, sz).iter() {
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
        }
        out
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
