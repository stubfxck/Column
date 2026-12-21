//! Настроенные фичи (`ConfiguredFeature`): разбор конфигурации и размещение.

use std::sync::Arc;

use serde_json::Value;

use super::FRandom;
use super::level::FeatureLevel;
use super::loader::Loader;
use super::ore::{OreConfig, place_ore, place_scattered_ore};
use super::placement::{PlaceShared, PlacedFeature};
use super::simple::{BlockColumn, Disk, Kelp, SeaPickle, Seagrass, SimpleBlock, Spring};
use super::tree::{FallenTree, TreeConfig};
use crate::data::Result;
use crate::random::Random;

#[derive(Debug)]
pub enum ConfiguredFeature {
    Ore(OreConfig),
    ScatteredOre(OreConfig),
    SimpleBlock(SimpleBlock),
    Disk(Disk),
    Spring(Spring),
    BlockColumn(BlockColumn),
    Seagrass(Seagrass),
    Kelp(Kelp),
    SeaPickle(SeaPickle),
    Tree(Box<TreeConfig>),
    FallenTree(Box<FallenTree>),
    RandomSelector {
        features: Vec<(Arc<PlacedFeature>, f32)>,
        default: Arc<PlacedFeature>,
    },
    SimpleRandomSelector(Vec<Arc<PlacedFeature>>),
    RandomBooleanSelector {
        on_true: Arc<PlacedFeature>,
        on_false: Arc<PlacedFeature>,
    },
    Sequence(Vec<Arc<PlacedFeature>>),
}

fn placed_list(loader: &Loader, v: &Value, key: &str) -> Result<Vec<Arc<PlacedFeature>>> {
    v.get(key)
        .and_then(Value::as_array)
        .ok_or_else(|| format!("нет {key}"))?
        .iter()
        .map(|p| loader.placed(p))
        .collect()
}

impl ConfiguredFeature {
    pub fn parse(loader: &Loader, kind: &str, config: &Value) -> Result<Self> {
        let blocks = loader.blocks;
        Ok(match kind {
            "minecraft:ore" => Self::Ore(OreConfig::parse(blocks, config)?),
            "minecraft:scattered_ore" => Self::ScatteredOre(OreConfig::parse(blocks, config)?),
            "minecraft:simple_block" => Self::SimpleBlock(SimpleBlock::parse(blocks, config)?),
            "minecraft:disk" => Self::Disk(Disk::parse(blocks, config)?),
            "minecraft:spring_feature" => Self::Spring(Spring::parse(blocks, config)?),
            "minecraft:block_column" => Self::BlockColumn(BlockColumn::parse(blocks, config)?),
            "minecraft:seagrass" => Self::Seagrass(Seagrass::parse(config)?),
            "minecraft:kelp" => Self::Kelp(Kelp::new(blocks)?),
            "minecraft:sea_pickle" => Self::SeaPickle(SeaPickle::parse(blocks, config)?),
            "minecraft:tree" => Self::Tree(Box::new(TreeConfig::parse(loader, config)?)),
            "minecraft:fallen_tree" => {
                Self::FallenTree(Box::new(FallenTree::parse(loader, config)?))
            }
            "minecraft:random_selector" => {
                let mut features = Vec::new();
                for f in config
                    .get("features")
                    .and_then(Value::as_array)
                    .ok_or("нет features")?
                {
                    let chance = f
                        .get("chance")
                        .and_then(Value::as_f64)
                        .ok_or("нет chance")? as f32;
                    features.push((
                        loader.placed(f.get("feature").ok_or("нет feature")?)?,
                        chance,
                    ));
                }
                Self::RandomSelector {
                    features,
                    default: loader.placed(config.get("default").ok_or("нет default")?)?,
                }
            }
            "minecraft:simple_random_selector" => {
                Self::SimpleRandomSelector(placed_list(loader, config, "features")?)
            }
            "minecraft:random_boolean_selector" => Self::RandomBooleanSelector {
                on_true: loader.placed(config.get("feature_true").ok_or("нет feature_true")?)?,
                on_false: loader.placed(config.get("feature_false").ok_or("нет feature_false")?)?,
            },
            "minecraft:sequence" => Self::Sequence(placed_list(loader, config, "features")?),
            other => return Err(format!("фича {other} не поддержана")),
        })
    }

    /// `Feature.place(config, level, generator, random, origin)`: сначала проверка записи в начале.
    pub fn place(
        &self,
        shared: &PlaceShared,
        level: &mut FeatureLevel,
        random: &mut FRandom,
        origin: (i32, i32, i32),
    ) -> bool {
        if !level.can_write(origin.0, origin.2) {
            return false;
        }
        match self {
            Self::Ore(c) => place_ore(level, random, c, origin),
            Self::ScatteredOre(c) => place_scattered_ore(level, random, c, origin),
            Self::SimpleBlock(c) => c.place(level, random, origin),
            Self::Disk(c) => c.place(level, random, origin),
            Self::Spring(c) => c.place(level, origin),
            Self::BlockColumn(c) => c.place(level, random, origin),
            Self::Seagrass(c) => c.place(level, random, origin),
            Self::Kelp(c) => c.place(level, random, origin),
            Self::SeaPickle(c) => c.place(level, random, origin),
            Self::Tree(c) => c.place(level, random, origin),
            Self::FallenTree(c) => c.place(level, random, origin),
            Self::RandomSelector { features, default } => {
                for (f, chance) in features {
                    if random.next_float() < *chance {
                        return f.place(shared, level, random, origin);
                    }
                }
                default.place(shared, level, random, origin)
            }
            Self::SimpleRandomSelector(features) => {
                let i = random.next_int_bounded(features.len() as i32) as usize;
                features[i].place(shared, level, random, origin)
            }
            Self::RandomBooleanSelector { on_true, on_false } => {
                if random.next_bool() {
                    on_true.place(shared, level, random, origin)
                } else {
                    on_false.place(shared, level, random, origin)
                }
            }
            Self::Sequence(features) => {
                for f in features {
                    if !f.place(shared, level, random, origin) {
                        return false;
                    }
                }
                true
            }
        }
    }
}
