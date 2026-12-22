//! Модификаторы размещения (`PlacementModifier`) и размещенные фичи (`PlacedFeature`).
//!
//! Ванильный конвейер ленивый: каждая позиция проходит все модификаторы и размещается до
//! того, как возьмется следующая, поэтому вызовы ГСЧ чередуются. Здесь это рекурсия.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use serde_json::Value;

use super::FRandom;
use super::feature::ConfiguredFeature;
use super::level::{BlockData, FeatureLevel, Heightmap, flag};
use super::loader::Loader;
use super::predicate::BlockPredicate;
use super::providers::{HeightProvider, IntProvider};
use crate::data::{Result, full_id};
use crate::random::Random;
use crate::simplex::PerlinSimplexNoise;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    Up,
    Down,
}

#[derive(Debug, Clone)]
pub enum Modifier {
    Count(IntProvider),
    InSquare,
    HeightRange(HeightProvider),
    Heightmap(Heightmap),
    Biome,
    RarityFilter(i32),
    BlockPredicateFilter(BlockPredicate),
    RandomOffset {
        xz: IntProvider,
        y: IntProvider,
    },
    EnvironmentScan {
        direction: Direction,
        target: BlockPredicate,
        allowed: BlockPredicate,
        max_steps: i32,
    },
    CountOnEveryLayer(IntProvider),
    /// `FixedPlacement`: заданные позиции, лежащие в том же чанке, что и точка размещения.
    Fixed(Vec<(i32, i32, i32)>),
    NoiseBasedCount {
        ratio: i32,
        factor: f64,
        offset: f64,
    },
    NoiseThresholdCount {
        level: f64,
        below: i32,
        above: i32,
    },
    SurfaceRelativeThreshold {
        map: Heightmap,
        min: i32,
        max: i32,
    },
    SurfaceWaterDepth(i32),
}

impl Modifier {
    pub fn parse(ctx: &Loader, v: &Value) -> Result<Self> {
        let t = v
            .get("type")
            .and_then(Value::as_str)
            .ok_or("модификатор без type")?;
        let t = t.strip_prefix("minecraft:").unwrap_or(t);
        let int = |key: &str| -> Result<i32> {
            v.get(key)
                .and_then(Value::as_i64)
                .map(|n| n as i32)
                .ok_or_else(|| format!("нет {key}"))
        };
        let float = |key: &str| -> Result<f64> {
            v.get(key)
                .and_then(Value::as_f64)
                .ok_or_else(|| format!("нет {key}"))
        };
        Ok(match t {
            "count" => Self::Count(IntProvider::parse(v.get("count").ok_or("нет count")?)?),
            "in_square" => Self::InSquare,
            "height_range" => Self::HeightRange(HeightProvider::parse(
                v.get("height").ok_or("нет height")?,
                ctx.vert,
            )?),
            "heightmap" => Self::Heightmap(Heightmap::parse(
                v.get("heightmap")
                    .and_then(Value::as_str)
                    .ok_or("нет heightmap")?,
            )?),
            "biome" => Self::Biome,
            "rarity_filter" => Self::RarityFilter(int("chance")?),
            "block_predicate_filter" => Self::BlockPredicateFilter(BlockPredicate::parse(
                ctx.blocks,
                v.get("predicate").ok_or("нет predicate")?,
            )?),
            "random_offset" => Self::RandomOffset {
                xz: IntProvider::parse(v.get("xz_spread").ok_or("нет xz_spread")?)?,
                y: IntProvider::parse(v.get("y_spread").ok_or("нет y_spread")?)?,
            },
            "environment_scan" => Self::EnvironmentScan {
                direction: match v.get("direction_of_search").and_then(Value::as_str) {
                    Some("up") => Direction::Up,
                    Some("down") => Direction::Down,
                    other => return Err(format!("направление {other:?} не поддержано")),
                },
                target: BlockPredicate::parse(
                    ctx.blocks,
                    v.get("target_condition").ok_or("нет target_condition")?,
                )?,
                allowed: match v.get("allowed_search_condition") {
                    Some(a) => BlockPredicate::parse(ctx.blocks, a)?,
                    None => BlockPredicate::True,
                },
                max_steps: int("max_steps")?,
            },
            "fixed_placement" => Self::Fixed(
                v.get("positions")
                    .and_then(Value::as_array)
                    .ok_or("нет positions")?
                    .iter()
                    .map(|p| {
                        let c = p.as_array().filter(|c| c.len() == 3).ok_or("позиция")?;
                        let n = |i: usize| c[i].as_i64().ok_or("координата").map(|v| v as i32);
                        Ok((n(0)?, n(1)?, n(2)?))
                    })
                    .collect::<Result<Vec<_>>>()?,
            ),
            "count_on_every_layer" => {
                Self::CountOnEveryLayer(IntProvider::parse(v.get("count").ok_or("нет count")?)?)
            }
            "noise_based_count" => Self::NoiseBasedCount {
                ratio: int("noise_to_count_ratio")?,
                factor: float("noise_factor")?,
                offset: v.get("noise_offset").and_then(Value::as_f64).unwrap_or(0.0),
            },
            "noise_threshold_count" => Self::NoiseThresholdCount {
                level: float("noise_level")?,
                below: int("below_noise")?,
                above: int("above_noise")?,
            },
            "surface_relative_threshold_filter" => Self::SurfaceRelativeThreshold {
                map: Heightmap::parse(
                    v.get("heightmap")
                        .and_then(Value::as_str)
                        .ok_or("нет heightmap")?,
                )?,
                min: v
                    .get("min_inclusive")
                    .and_then(Value::as_i64)
                    .unwrap_or(i32::MIN as i64) as i32,
                max: v
                    .get("max_inclusive")
                    .and_then(Value::as_i64)
                    .unwrap_or(i32::MAX as i64) as i32,
            },
            "surface_water_depth_filter" => Self::SurfaceWaterDepth(int("max_water_depth")?),
            other => return Err(format!("модификатор {other} не поддержан")),
        })
    }
}

/// Разделяемое состояние размещения: шум биомов и принадлежность фич биомам.
pub struct PlaceShared {
    /// `Biome.BIOME_INFO_NOISE`.
    pub biome_info: PerlinSimplexNoise,
    /// Шумы температуры биомов.
    pub climate_noise: super::climate::ClimateNoise,
    /// Климат каждого биома (полный идентификатор).
    pub climates: HashMap<String, super::climate::Climate>,
    /// Размещенные фичи каждого биома (все шаги): для фильтра `biome`.
    pub biome_features: HashMap<String, HashSet<String>>,
}

impl std::fmt::Debug for PlacedFeature {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "PlacedFeature({})", self.id)
    }
}

pub struct PlacedFeature {
    pub id: String,
    pub feature: Arc<ConfiguredFeature>,
    pub modifiers: Vec<Modifier>,
}

impl PlacedFeature {
    /// `placeWithBiomeCheck`: фильтр `biome` сверяет биом с этой (верхней) фичей.
    pub fn place_with_biome_check(
        &self,
        shared: &PlaceShared,
        level: &mut FeatureLevel,
        random: &mut FRandom,
        origin: (i32, i32, i32),
    ) -> bool {
        let mut placed = false;
        self.run(
            0,
            shared,
            Some(&self.id),
            level,
            random,
            origin,
            &mut placed,
        );
        placed
    }

    /// `place`: вложенная фича без верхней (фильтр `biome` тут запрещен).
    pub fn place(
        &self,
        shared: &PlaceShared,
        level: &mut FeatureLevel,
        random: &mut FRandom,
        origin: (i32, i32, i32),
    ) -> bool {
        let mut placed = false;
        self.run(0, shared, None, level, random, origin, &mut placed);
        placed
    }

    #[allow(clippy::too_many_arguments)]
    fn run(
        &self,
        idx: usize,
        shared: &PlaceShared,
        top: Option<&str>,
        level: &mut FeatureLevel,
        random: &mut FRandom,
        pos: (i32, i32, i32),
        placed: &mut bool,
    ) {
        let Some(m) = self.modifiers.get(idx) else {
            if self.feature.place(shared, level, random, pos) {
                *placed = true;
            }
            return;
        };
        let (x, y, z) = pos;
        match m {
            Modifier::Count(p) => {
                let n = p.sample(random);
                for _ in 0..n {
                    self.run(idx + 1, shared, top, level, random, pos, placed);
                }
            }
            Modifier::Fixed(positions) => {
                for p in positions {
                    if p.0 >> 4 == x >> 4 && p.2 >> 4 == z >> 4 {
                        self.run(idx + 1, shared, top, level, random, *p, placed);
                    }
                }
            }
            Modifier::InSquare => {
                let nx = random.next_int_bounded(16) + x;
                let nz = random.next_int_bounded(16) + z;
                self.run(idx + 1, shared, top, level, random, (nx, y, nz), placed);
            }
            Modifier::HeightRange(h) => {
                let ny = h.sample(random);
                self.run(idx + 1, shared, top, level, random, (x, ny, z), placed);
            }
            Modifier::Heightmap(map) => {
                let h = level.height(*map, x, z);
                if h > level.min_y() {
                    self.run(idx + 1, shared, top, level, random, (x, h, z), placed);
                }
            }
            Modifier::Biome => {
                let biome = level.biome(x, y, z);
                if shared
                    .biome_features
                    .get(full_id(biome).as_str())
                    .is_some_and(|f| f.contains(top.expect("фильтр biome вне верхней фичи")))
                {
                    self.run(idx + 1, shared, top, level, random, pos, placed);
                }
            }
            Modifier::RarityFilter(chance) => {
                if random.next_float() < 1.0 / *chance as f32 {
                    self.run(idx + 1, shared, top, level, random, pos, placed);
                }
            }
            Modifier::BlockPredicateFilter(p) => {
                if p.test(level, x, y, z) {
                    self.run(idx + 1, shared, top, level, random, pos, placed);
                }
            }
            Modifier::RandomOffset { xz, y: ys } => {
                let nx = x + xz.sample(random);
                let ny = y + ys.sample(random);
                let nz = z + xz.sample(random);
                self.run(idx + 1, shared, top, level, random, (nx, ny, nz), placed);
            }
            Modifier::EnvironmentScan {
                direction,
                target,
                allowed,
                max_steps,
            } => {
                let dy = if *direction == Direction::Up { 1 } else { -1 };
                let mut cy = y;
                if !allowed.test(level, x, cy, z) {
                    return;
                }
                for _ in 0..*max_steps {
                    if target.test(level, x, cy, z) {
                        self.run(idx + 1, shared, top, level, random, (x, cy, z), placed);
                        return;
                    }
                    cy += dy;
                    if level.is_outside_build_height(cy) {
                        return;
                    }
                    if !allowed.test(level, x, cy, z) {
                        break;
                    }
                }
                if target.test(level, x, cy, z) {
                    self.run(idx + 1, shared, top, level, random, (x, cy, z), placed);
                }
            }
            Modifier::CountOnEveryLayer(count) => {
                let mut positions = Vec::new();
                let mut layer = 0;
                loop {
                    let mut found_any = false;
                    let mut i = 0;
                    while i < count.sample(random) {
                        let nx = random.next_int_bounded(16) + x;
                        let nz = random.next_int_bounded(16) + z;
                        let start_y = level.height(Heightmap::MotionBlocking, nx, nz);
                        let ny = find_on_ground(level, nx, start_y, nz, layer);
                        if ny != i32::MAX {
                            positions.push((nx, ny, nz));
                            found_any = true;
                        }
                        i += 1;
                    }
                    layer += 1;
                    if !found_any {
                        break;
                    }
                }
                for p in positions {
                    self.run(idx + 1, shared, top, level, random, p, placed);
                }
            }
            Modifier::NoiseBasedCount {
                ratio,
                factor,
                offset,
            } => {
                let noise = shared
                    .biome_info
                    .value(x as f64 / factor, z as f64 / factor, false);
                let n = ((noise + offset) * *ratio as f64).ceil() as i32;
                for _ in 0..n.max(0) {
                    self.run(idx + 1, shared, top, level, random, pos, placed);
                }
            }
            Modifier::NoiseThresholdCount {
                level: threshold,
                below,
                above,
            } => {
                let noise = shared
                    .biome_info
                    .value(x as f64 / 200.0, z as f64 / 200.0, false);
                let n = if noise < *threshold { *below } else { *above };
                for _ in 0..n.max(0) {
                    self.run(idx + 1, shared, top, level, random, pos, placed);
                }
            }
            Modifier::SurfaceRelativeThreshold { map, min, max } => {
                let surface = level.height(*map, x, z) as i64;
                if surface + *min as i64 <= y as i64 && y as i64 <= surface + *max as i64 {
                    self.run(idx + 1, shared, top, level, random, pos, placed);
                }
            }
            Modifier::SurfaceWaterDepth(max) => {
                let floor = level.height(Heightmap::OceanFloor, x, z);
                let surface = level.height(Heightmap::WorldSurface, x, z);
                if surface - floor <= *max {
                    self.run(idx + 1, shared, top, level, random, pos, placed);
                }
            }
        }
    }
}

fn find_on_ground(
    level: &FeatureLevel,
    x: i32,
    y_start: i32,
    z: i32,
    layer_to_place_on: i32,
) -> i32 {
    let is_empty = |s| {
        let f = level.data.flags(s);
        f & flag::AIR != 0 || is_water_or_lava_block(level.data, s)
    };
    let bedrock = level.data.bedrock;
    let mut current_layer = 0;
    let mut current = level.get(x, y_start, z);
    let mut y = y_start;
    while y > level.min_y() {
        let below = level.get(x, y - 1, z);
        if !is_empty(below) && is_empty(current) && below != bedrock {
            if current_layer == layer_to_place_on {
                return y;
            }
            current_layer += 1;
        }
        current = below;
        y -= 1;
    }
    i32::MAX
}

/// Состояние это блок воды или лавы (`is(Blocks.WATER)`/`is(Blocks.LAVA)`); жидкость внутри блока не в счет.
fn is_water_or_lava_block(data: &BlockData, s: u16) -> bool {
    data.is_water_or_lava_block(s)
}
