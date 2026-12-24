//! Настроенные фичи (`ConfiguredFeature`): разбор конфигурации и размещение.

use std::sync::Arc;

use serde_json::Value;

use super::FRandom;
use super::coral::{Coral, CoralKind};
use super::end::{ChorusPlant, EndGateway, EndIsland, EndPlatform, EndSpike};
use super::geode::Geode;
use super::ice::{BlueIce, Iceberg, Spike, UnderwaterMagma};
use super::lake::Lake;
use super::level::FeatureLevel;
use super::loader::Loader;
use super::misc::{Bamboo, BlockBlob, BlockPile, DesertWell, FreezeTopLayer, HugeMushroom, Vines};
use super::monster_room::MonsterRoom;
use super::multiface::MultifaceGrowth;
use super::nether::{
    BasaltColumns, BasaltPillar, Delta, GlowstoneBlob, HugeFungus, NetherForestVegetation,
    ReplaceBlobs, TwistingVines, WeepingVines,
};
use super::ore::{OreConfig, place_ore, place_scattered_ore};
use super::placement::{PlaceShared, PlacedFeature};
use super::root_system::RootSystem;
use super::sculk::SculkPatch;
use super::simple::{BlockColumn, Disk, Kelp, SeaPickle, Seagrass, SimpleBlock, Spring};
use super::speleothem::{LargeDripstone, Speleothem, SpeleothemCluster};
use super::templated::{Fossil, TemplateFeature};
use super::tree::{FallenTree, TreeConfig};
use super::vegetation::VegetationPatch;
use crate::data::Result;
use crate::random::Random;

/// Хранится за `Arc`, размер вариантов не важен.
#[allow(clippy::large_enum_variant)]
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
    Vines(Vines),
    BlockBlob(BlockBlob),
    BlockPile(BlockPile),
    FreezeTopLayer(FreezeTopLayer),
    DesertWell(DesertWell),
    Bamboo(Bamboo),
    HugeMushroom(HugeMushroom),
    Geode(Geode),
    Template(TemplateFeature),
    Coral(Coral),
    SculkPatch(Box<SculkPatch>),
    RootSystem(Box<RootSystem>),
    Fossil(Box<Fossil>),
    Speleothem(Speleothem),
    SpeleothemCluster(SpeleothemCluster),
    LargeDripstone(LargeDripstone),
    Lake(Lake),
    MonsterRoom(MonsterRoom),
    MultifaceGrowth(MultifaceGrowth),
    BlueIce(BlueIce),
    Spike(Spike),
    Iceberg(Box<Iceberg>),
    UnderwaterMagma(UnderwaterMagma),
    VegetationPatch(Box<VegetationPatch>),
    EndPlatform(EndPlatform),
    EndIsland(EndIsland),
    EndGateway(EndGateway),
    EndSpike(EndSpike),
    ChorusPlant(ChorusPlant),
    GlowstoneBlob(GlowstoneBlob),
    BasaltPillar(BasaltPillar),
    BasaltColumns(BasaltColumns),
    ReplaceBlobs(ReplaceBlobs),
    NetherForestVegetation(Box<NetherForestVegetation>),
    WeepingVines(WeepingVines),
    TwistingVines(TwistingVines),
    Delta(Delta),
    HugeFungus(Box<HugeFungus>),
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
    WeightedRandomSelector {
        features: Vec<(Arc<PlacedFeature>, i32)>,
        total_weight: i32,
    },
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
            "minecraft:vines" => Self::Vines(Vines::new(blocks)?),
            "minecraft:block_blob" => Self::BlockBlob(BlockBlob::parse(blocks, config)?),
            "minecraft:block_pile" => Self::BlockPile(BlockPile::parse(blocks, config)?),
            "minecraft:freeze_top_layer" => Self::FreezeTopLayer(FreezeTopLayer::new(blocks)?),
            "minecraft:desert_well" => Self::DesertWell(DesertWell::new(blocks)?),
            "minecraft:bamboo" => Self::Bamboo(Bamboo::parse(blocks, config)?),
            "minecraft:huge_red_mushroom" => {
                Self::HugeMushroom(HugeMushroom::parse(blocks, config, true)?)
            }
            "minecraft:huge_brown_mushroom" => {
                Self::HugeMushroom(HugeMushroom::parse(blocks, config, false)?)
            }
            "minecraft:root_system" => {
                Self::RootSystem(Box::new(RootSystem::parse(loader, config)?))
            }
            "minecraft:sculk_patch" => {
                Self::SculkPatch(Box::new(SculkPatch::parse(blocks, config)?))
            }
            "minecraft:coral_tree" => Self::Coral(Coral::parse(loader, CoralKind::Tree)?),
            "minecraft:coral_claw" => Self::Coral(Coral::parse(loader, CoralKind::Claw)?),
            "minecraft:coral_mushroom" => Self::Coral(Coral::parse(loader, CoralKind::Mushroom)?),
            "minecraft:template" => Self::Template(TemplateFeature::parse(loader, config)?),
            "minecraft:fossil" => Self::Fossil(Box::new(Fossil::parse(loader, config)?)),
            "minecraft:weighted_random_selector" => {
                let mut features = Vec::new();
                for f in config
                    .get("features")
                    .and_then(Value::as_array)
                    .ok_or("нет features")?
                {
                    let weight = f
                        .get("weight")
                        .and_then(Value::as_i64)
                        .ok_or("нет weight")? as i32;
                    features.push((loader.placed(f.get("data").ok_or("нет data")?)?, weight));
                }
                let total_weight = features.iter().map(|(_, w)| *w).sum();
                Self::WeightedRandomSelector {
                    features,
                    total_weight,
                }
            }
            "minecraft:geode" => Self::Geode(Geode::parse(blocks, config)?),
            "minecraft:speleothem" => Self::Speleothem(Speleothem::parse(blocks, config)?),
            "minecraft:speleothem_cluster" => {
                Self::SpeleothemCluster(SpeleothemCluster::parse(blocks, config)?)
            }
            "minecraft:large_dripstone" => {
                Self::LargeDripstone(LargeDripstone::parse(blocks, config)?)
            }
            "minecraft:lake" => Self::Lake(Lake::parse(blocks, config)?),
            "minecraft:monster_room" => Self::MonsterRoom(MonsterRoom::new(blocks)?),
            "minecraft:multiface_growth" => {
                Self::MultifaceGrowth(MultifaceGrowth::parse(blocks, config)?)
            }
            "minecraft:blue_ice" => Self::BlueIce(BlueIce::new(blocks)?),
            "minecraft:spike" => Self::Spike(Spike::parse(blocks, config)?),
            "minecraft:iceberg" => Self::Iceberg(Box::new(Iceberg::parse(blocks, config)?)),
            "minecraft:underwater_magma" => {
                Self::UnderwaterMagma(UnderwaterMagma::parse(blocks, config)?)
            }
            "minecraft:vegetation_patch" => {
                Self::VegetationPatch(Box::new(VegetationPatch::parse(loader, config, false)?))
            }
            "minecraft:waterlogged_vegetation_patch" => {
                Self::VegetationPatch(Box::new(VegetationPatch::parse(loader, config, true)?))
            }
            "minecraft:end_platform" => Self::EndPlatform(EndPlatform::new(blocks)?),
            "minecraft:end_island" => Self::EndIsland(EndIsland::new(blocks)?),
            "minecraft:end_gateway" => Self::EndGateway(EndGateway::new(blocks, config)?),
            "minecraft:end_spike" => Self::EndSpike(EndSpike::parse(blocks, config)?),
            "minecraft:chorus_plant" => Self::ChorusPlant(ChorusPlant::new(blocks)?),
            "minecraft:glowstone_blob" => Self::GlowstoneBlob(GlowstoneBlob::new(blocks)?),
            "minecraft:basalt_pillar" => Self::BasaltPillar(BasaltPillar::new(blocks)?),
            "minecraft:basalt_columns" => {
                Self::BasaltColumns(BasaltColumns::parse(blocks, config)?)
            }
            "minecraft:netherrack_replace_blobs" => {
                Self::ReplaceBlobs(ReplaceBlobs::parse(blocks, config)?)
            }
            "minecraft:nether_forest_vegetation" => Self::NetherForestVegetation(Box::new(
                NetherForestVegetation::parse(blocks, config)?,
            )),
            "minecraft:weeping_vines" => Self::WeepingVines(WeepingVines::new(blocks)?),
            "minecraft:twisting_vines" => {
                Self::TwistingVines(TwistingVines::parse(blocks, config)?)
            }
            "minecraft:delta_feature" => Self::Delta(Delta::parse(blocks, config)?),
            "minecraft:huge_fungus" => {
                Self::HugeFungus(Box::new(HugeFungus::parse(blocks, config)?))
            }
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
            Self::Vines(c) => c.place(level, origin),
            Self::BlockBlob(c) => c.place(level, random, origin),
            Self::BlockPile(c) => c.place(level, random, origin),
            Self::FreezeTopLayer(c) => c.place(shared, level, origin),
            Self::DesertWell(c) => c.place(level, random, origin),
            Self::Bamboo(c) => c.place(level, random, origin),
            Self::HugeMushroom(c) => c.place(level, random, origin),
            Self::Geode(c) => c.place(level, random, origin),
            Self::Template(c) => c.place(level, random, origin),
            Self::Coral(c) => c.place(level, random, origin),
            Self::SculkPatch(c) => c.place(level, random, origin),
            Self::RootSystem(c) => c.place(shared, level, random, origin),
            Self::Fossil(c) => c.place(level, random, origin),
            Self::Speleothem(c) => c.place(level, random, origin),
            Self::SpeleothemCluster(c) => c.place(level, random, origin),
            Self::LargeDripstone(c) => c.place(level, random, origin),
            Self::Lake(c) => c.place(shared, level, random, origin),
            Self::MonsterRoom(c) => c.place(level, random, origin),
            Self::MultifaceGrowth(c) => c.place(level, random, origin),
            Self::BlueIce(c) => c.place(level, random, origin),
            Self::Spike(c) => c.place(level, random, origin),
            Self::Iceberg(c) => c.place(level, random, origin),
            Self::UnderwaterMagma(c) => c.place(level, random, origin),
            Self::VegetationPatch(c) => c.place(shared, level, random, origin),
            Self::EndPlatform(c) => c.place(level, origin),
            Self::EndIsland(c) => c.place(level, random, origin),
            Self::EndGateway(c) => c.place(level, origin),
            Self::EndSpike(c) => c.place(level, random, origin),
            Self::ChorusPlant(c) => c.place(level, random, origin),
            Self::GlowstoneBlob(c) => c.place(level, random, origin),
            Self::BasaltPillar(c) => c.place(level, random, origin),
            Self::BasaltColumns(c) => c.place(level, random, origin),
            Self::ReplaceBlobs(c) => c.place(level, random, origin),
            Self::NetherForestVegetation(c) => c.place(level, random, origin),
            Self::WeepingVines(c) => c.place(level, random, origin),
            Self::TwistingVines(c) => c.place(level, random, origin),
            Self::Delta(c) => c.place(level, random, origin),
            Self::HugeFungus(c) => c.place(level, random, origin),
            Self::Tree(c) => c.place(shared, level, random, origin),
            Self::FallenTree(c) => c.place(shared, level, random, origin),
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
            Self::WeightedRandomSelector {
                features,
                total_weight,
            } => {
                // `WeightedList.getRandom`: пустой (нулевой вес) список ничего не размещает.
                if *total_weight == 0 {
                    return false;
                }
                let mut selection = random.next_int_bounded(*total_weight);
                for (f, weight) in features {
                    selection -= weight;
                    if selection < 0 {
                        return f.place(shared, level, random, origin);
                    }
                }
                false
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
