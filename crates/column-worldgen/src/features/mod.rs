//! Стадия FEATURES: декорация мира (руды, растения, деревья...) поверх сгенерированных чанков.

pub mod block_shape;
pub mod climate;
pub mod coral;
pub mod end;
pub mod feature;
pub mod finalize;
pub mod geode;
pub mod growth;
pub mod ice;
pub mod jset;
pub mod lake;
pub mod level;
pub mod loader;
pub mod misc;
pub mod monster_room;
pub mod multiface;
pub mod nether;
pub mod ore;
pub mod placement;
pub mod predicate;
pub mod providers;
pub mod root_system;
pub mod sculk;
pub mod simple;
pub mod sorter;
pub mod spawned;
pub mod speleothem;
pub mod state_provider;
pub mod survival;
pub mod template;
pub mod templated;
pub mod tree;
pub mod vegetation;

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use serde_json::Value;

use crate::data::{DataDir, Result, full_id};
use crate::random::{LegacyRandom, WorldgenRandom, XoroshiroRandom};
use crate::simplex::PerlinSimplexNoise;
use level::{BlockData, FeatureLevel};
use loader::Loader;
use placement::{PlaceShared, PlacedFeature};
use providers::Vertical;

/// Генератор для декорирования, общий для всех областей.
pub type FRandom = WorldgenRandom<XoroshiroRandom>;

/// Число шагов генерации (`GenerationStep.Decoration`).
pub const STRUCTURE_STEPS: usize = 11;

/// Размещение структур внутри `applyBiomeDecoration`: вызывается перед фичами каждого шага.
pub trait StructurePass {
    fn place_step(
        &mut self,
        level: &mut FeatureLevel,
        random: &mut FRandom,
        decoration_seed: i64,
        step: usize,
    );
}

/// Размещенные фичи по шагам в ванильном порядке и данные биомов.
pub struct Decorator {
    shared: PlaceShared,
    /// `steps[шаг][индекс]`; `None` значит, что фича не поддержана и пропускается.
    steps: Vec<Vec<Option<Arc<PlacedFeature>>>>,
    /// Для биома (полный id) по каждому шагу лежат индексы фич внутри шага.
    biome_steps: HashMap<String, Vec<Vec<usize>>>,
    vert: Vertical,
    unsupported: BTreeMap<String, String>,
    /// Настройки плоского мира: по ним берутся не все шаги особенностей.
    pub flat: Option<&'static crate::flat::FlatSettings>,
}

impl Decorator {
    /// `biomes`: биомы в порядке первого появления в списке параметров источника биомов.
    /// Фичи, которые не удалось разобрать (нет реализации), пропускаются целиком; их список
    /// доступен через [`Decorator::unsupported`].
    pub fn new(
        data: &DataDir,
        blocks: &BlockData,
        vert: Vertical,
        biomes: &[&str],
    ) -> Result<Self> {
        let mut sources: Vec<Vec<Vec<String>>> = Vec::new();
        let mut biome_features = HashMap::new();
        let mut climates = HashMap::new();
        for b in biomes {
            let json = data.worldgen("biome", b)?;
            let steps: Vec<Vec<String>> = json
                .get("features")
                .and_then(Value::as_array)
                .ok_or("биом без features")?
                .iter()
                .map(|step| {
                    step.as_array()
                        .ok_or("шаг features: ожидался список".to_string())?
                        .iter()
                        .map(|f| {
                            f.as_str()
                                .map(full_id)
                                .ok_or("feature: ожидалась строка".to_string())
                        })
                        .collect::<Result<Vec<_>>>()
                })
                .collect::<Result<_>>()?;
            climates.insert(full_id(b), climate::Climate::parse(&json)?);
            biome_features.insert(
                full_id(b),
                steps.iter().flatten().cloned().collect::<HashSet<_>>(),
            );
            sources.push(steps);
        }
        let order = sorter::build_features_per_step(&sources)?;
        let loader = Loader::new(data, blocks, vert);
        let mut unsupported = BTreeMap::new();
        let mut steps = Vec::new();
        let mut step_index: Vec<HashMap<&str, usize>> = Vec::new();
        for step in &order {
            let mut list = Vec::new();
            let mut index = HashMap::new();
            for (i, id) in step.iter().enumerate() {
                index.insert(id.as_str(), i);
                match loader.placed_by_id(id) {
                    Ok(f) => list.push(Some(f)),
                    Err(e) => {
                        unsupported.insert(id.clone(), e);
                        list.push(None);
                    }
                }
            }
            steps.push(list);
            step_index.push(index);
        }
        let mut biome_steps = HashMap::new();
        for (b, src) in biomes.iter().zip(&sources) {
            let per_step = src
                .iter()
                .enumerate()
                .map(|(s, fs)| fs.iter().map(|f| step_index[s][f.as_str()]).collect())
                .collect();
            biome_steps.insert(full_id(b), per_step);
        }
        Ok(Self {
            shared: PlaceShared {
                biome_info: PerlinSimplexNoise::new(&mut LegacyRandom::new(2345), &[0]),
                climate_noise: climate::ClimateNoise::new(),
                climates,
                biome_features,
            },
            steps,
            biome_steps,
            vert,
            unsupported,
            flat: None,
        })
    }

    pub fn disable(&mut self, id: &str) {
        for step in &mut self.steps {
            for f in step.iter_mut() {
                if f.as_ref().is_some_and(|p| p.id == id) {
                    *f = None;
                }
            }
        }
    }

    /// Размещенные фичи, которые пока пропускаются, и причина.
    pub fn unsupported(&self) -> &BTreeMap<String, String> {
        &self.unsupported
    }

    /// Настроенная фича по идентификатору (для сверки отдельных типов фич с ванилью).
    pub fn configured(
        &self,
        data: &DataDir,
        blocks: &BlockData,
        id: &str,
    ) -> Result<feature::ConfiguredFeature> {
        Loader::new(data, blocks, self.vert).configured(&Value::String(id.to_string()))
    }

    /// ГСЧ принудительной посадки: `setFeatureSeed(setDecorationSeed(seed, x, z), salt, 0)`.
    pub fn forced_random(seed: i64, cx: i32, cz: i32, salt: i32) -> FRandom {
        let mut random = FRandom::new(XoroshiroRandom::new(0));
        let decoration_seed = random.set_decoration_seed(seed, cx * 16, cz * 16);
        random.set_feature_seed(decoration_seed, salt, 0);
        random
    }

    /// `PlacedFeature.place(level, generator, random, pos)`: вложенная размещенная фича.
    pub fn place_placed(
        &self,
        placed: &PlacedFeature,
        level: &mut FeatureLevel,
        random: &mut FRandom,
        origin: (i32, i32, i32),
    ) -> bool {
        placed.place(&self.shared, level, random, origin)
    }

    /// Ставит настроенную фичу в `origin`.
    pub fn place_feature(
        &self,
        feature: &feature::ConfiguredFeature,
        level: &mut FeatureLevel,
        random: &mut FRandom,
        origin: (i32, i32, i32),
    ) -> bool {
        feature.place(&self.shared, level, random, origin)
    }

    /// `ChunkGenerator.applyBiomeDecoration` без структур.
    pub fn decorate(&self, level: &mut FeatureLevel) {
        self.decorate_with(level, None);
    }

    /// `ChunkGenerator.applyBiomeDecoration` для центрального чанка области: на каждом шаге
    /// сначала структуры (`pass`), затем фичи.
    pub fn decorate_with(
        &self,
        level: &mut FeatureLevel,
        mut pass: Option<&mut dyn StructurePass>,
    ) {
        let (cx, cz) = level.center();
        let (ox, oz) = (cx * 16, cz * 16);
        let origin = (ox, self.vert.min_y, oz);
        let mut random = FRandom::new(XoroshiroRandom::new(0));
        let decoration_seed = random.set_decoration_seed(level.seed, ox, oz);
        let mut possible: BTreeSet<&str> = BTreeSet::new();
        let min_q = self.vert.min_y >> 2;
        let cells_y = self.vert.height >> 2;
        for dx in -1..=1 {
            for dz in -1..=1 {
                for qx in 0..4 {
                    for qz in 0..4 {
                        for qy in 0..cells_y {
                            let b = level.noise_biome(
                                (((cx + dx) * 16) >> 2) + qx,
                                min_q + qy,
                                (((cz + dz) * 16) >> 2) + qz,
                            );
                            possible.insert(b);
                        }
                    }
                }
            }
        }
        let possible: Vec<&Vec<Vec<usize>>> = possible
            .into_iter()
            .filter_map(|b| self.biome_steps.get(full_id(b).as_str()))
            .collect();
        let step_count = self.steps.len().max(STRUCTURE_STEPS);
        for step in 0..step_count {
            if let Some(pass) = pass.as_deref_mut() {
                pass.place_step(level, &mut random, decoration_seed, step);
            }
            let Some(features) = self.steps.get(step) else {
                continue;
            };
            if self.flat.is_some_and(|flat| !flat.has_step(step)) {
                continue;
            }
            let mut this_step = BTreeSet::new();
            for steps in &possible {
                if let Some(list) = steps.get(step) {
                    this_step.extend(list.iter().copied());
                }
            }
            for index in this_step {
                random.set_feature_seed(decoration_seed, index as i32, step as i32);
                if let Some(feature) = &features[index] {
                    feature.place_with_biome_check(&self.shared, level, &mut random, origin);
                }
            }
        }
    }
}
