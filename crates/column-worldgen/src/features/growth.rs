//! Деревья из саженцев: настроенные фичи, которые ставятся вне генерации, и что они изменили.

use std::collections::{HashMap, HashSet};

use serde_json::Value;

use super::FRandom;
use super::climate::ClimateNoise;
use super::feature::ConfiguredFeature;
use super::level::{BlockData, ChunkData, FeatureLevel};
use super::loader::Loader;
use super::placement::PlaceShared;
use super::providers::Vertical;
use crate::blocks::StateId;
use crate::data::{DataDir, Result};
use crate::random::LegacyRandom;
use crate::simplex::PerlinSimplexNoise;

/// Настроенные фичи, на которые ссылается `TreeGrower`.
const TREES: [&str; 18] = [
    "oak",
    "fancy_oak",
    "oak_bees_005",
    "fancy_oak_bees_005",
    "spruce",
    "mega_spruce",
    "mega_pine",
    "birch",
    "birch_bees_005",
    "jungle_tree_no_vine",
    "mega_jungle_tree",
    "acacia",
    "cherry",
    "cherry_bees_005",
    "dark_oak",
    "pale_oak_bonemeal",
    "mangrove",
    "tall_mangrove",
];

pub struct Trees {
    shared: PlaceShared,
    features: HashMap<&'static str, ConfiguredFeature>,
}

impl Trees {
    pub fn load(data: &DataDir, blocks: &BlockData, vert: Vertical) -> Result<Self> {
        let loader = Loader::new(data, blocks, vert);
        let mut features = HashMap::new();
        for id in TREES {
            let feature = loader.configured(&Value::String(format!("minecraft:{id}")))?;
            features.insert(id, feature);
        }
        Ok(Self {
            // деревьям климат и списки фич биомов не нужны
            shared: PlaceShared {
                biome_info: PerlinSimplexNoise::new(&mut LegacyRandom::new(2345), &[0]),
                climate_noise: ClimateNoise::new(),
                climates: HashMap::new(),
                biome_features: HashMap::<String, HashSet<String>>::new(),
            },
            features,
        })
    }

    /// `ConfiguredFeature.place` дерева по имени из [`TREES`].
    pub fn place(
        &self,
        id: &str,
        level: &mut FeatureLevel,
        random: &mut FRandom,
        pos: (i32, i32, i32),
    ) -> bool {
        let feature = self.features.get(id).expect("дерево из списка");
        feature.place(&self.shared, level, random, pos)
    }
}

/// Блоки, измененные фичей, относительно чанков `before` (в порядке чанков мира). Тики живого
/// мира он копит сам ([`FeatureLevel::live_ticks`]).
pub fn changes(level: &FeatureLevel, before: &[&ChunkData]) -> Vec<((i32, i32, i32), StateId)> {
    let min_y = level.min_y();
    let mut blocks = Vec::new();
    for (new, old) in level.chunks().iter().zip(before) {
        for section in 0..new.blocks.len() / 4096 {
            // нетронутая секция это та же самая страница, ее не нужно ни с чем сравнивать
            if new.blocks.same_page(&old.blocks, section) {
                continue;
            }
            let pages = new
                .blocks
                .page(section)
                .iter()
                .zip(old.blocks.page(section));
            for (i, (&state, &was)) in pages.enumerate() {
                if state != was {
                    let at = section * 4096 + i;
                    let pos = (
                        new.x * 16 + (at & 15) as i32,
                        min_y + (at >> 8) as i32,
                        new.z * 16 + (at >> 4 & 15) as i32,
                    );
                    blocks.push((pos, state));
                }
            }
        }
    }
    blocks
}
