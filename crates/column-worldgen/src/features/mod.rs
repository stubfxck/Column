//! Стадия FEATURES: декорация мира (руды, растения, деревья…) поверх сгенерированных чанков.

pub mod feature;
pub mod level;
pub mod ore;
pub mod placement;
pub mod predicate;
pub mod providers;
pub mod sorter;

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use serde_json::Value;

use crate::data::{DataDir, Result, full_id};
use crate::random::{LegacyRandom, WorldgenRandom, XoroshiroRandom};
use crate::simplex::PerlinSimplexNoise;
use feature::ConfiguredFeature;
use level::{BlockData, FeatureLevel};
use placement::{Modifier, ParseCtx, PlaceShared, PlacedFeature};
use providers::Vertical;

/// Генератор для декорирования, общий для всех областей.
pub type FRandom = WorldgenRandom<XoroshiroRandom>;

/// Размещённые фичи по шагам в ванильном порядке и данные биомов.
pub struct Decorator {
    shared: PlaceShared,
    /// `steps[шаг][индекс]`; `None` — фича отключена (тип вне разрешённого набора).
    steps: Vec<Vec<Option<PlacedFeature>>>,
    /// Для биома (полный id): по шагам — индексы фич внутри шага.
    biome_steps: HashMap<String, Vec<Vec<usize>>>,
    vert: Vertical,
}

fn placed_feature(
    data: &DataDir,
    ctx: &ParseCtx,
    enabled: &BTreeSet<String>,
    id: &str,
) -> Result<Option<PlacedFeature>> {
    let json = data.worldgen("placed_feature", id)?;
    let feature = json.get("feature").ok_or("placed_feature без feature")?;
    let configured: Value = match feature {
        Value::String(name) => data.worldgen("configured_feature", name)?,
        inline => inline.clone(),
    };
    let kind = full_id(
        configured
            .get("type")
            .and_then(Value::as_str)
            .ok_or("configured_feature без type")?,
    );
    if !enabled.contains(&kind) {
        return Ok(None);
    }
    let config = configured.get("config").ok_or("нет config")?;
    let modifiers = json
        .get("placement")
        .and_then(Value::as_array)
        .ok_or("нет placement")?
        .iter()
        .map(|m| Modifier::parse(ctx, m))
        .collect::<Result<Vec<_>>>()
        .map_err(|e| format!("{id}: {e}"))?;
    Ok(Some(PlacedFeature {
        id: id.to_string(),
        feature: Arc::new(
            ConfiguredFeature::parse(ctx, &kind, config).map_err(|e| format!("{id}: {e}"))?,
        ),
        modifiers,
    }))
}

impl Decorator {
    /// `biomes` — биомы в порядке первого появления в списке параметров источника биомов;
    /// `enabled` — типы фич, которые нужно размещать (остальные пропускаются).
    pub fn new(
        data: &DataDir,
        blocks: &BlockData,
        vert: Vertical,
        biomes: &[&str],
        enabled: &BTreeSet<String>,
    ) -> Result<Self> {
        let mut sources: Vec<Vec<Vec<String>>> = Vec::new();
        let mut biome_features = HashMap::new();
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
            biome_features.insert(
                full_id(b),
                steps.iter().flatten().cloned().collect::<HashSet<_>>(),
            );
            sources.push(steps);
        }
        let order = sorter::build_features_per_step(&sources)?;
        let ctx = ParseCtx { data: blocks, vert };
        let mut steps = Vec::new();
        let mut step_index: Vec<HashMap<&str, usize>> = Vec::new();
        for step in &order {
            let mut list = Vec::new();
            let mut index = HashMap::new();
            for (i, id) in step.iter().enumerate() {
                index.insert(id.as_str(), i);
                list.push(placed_feature(data, &ctx, enabled, id)?);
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
                biome_features,
            },
            steps,
            biome_steps,
            vert,
        })
    }

    /// `ChunkGenerator.applyBiomeDecoration` для центрального чанка области.
    pub fn decorate(&self, level: &mut FeatureLevel) {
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
        for (step, features) in self.steps.iter().enumerate() {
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
