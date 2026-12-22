//! Небольшие фичи: одиночный блок, диск, источник, колонна, подводные растения.

use serde_json::Value;

use super::FRandom;
use super::level::{BlockData, BlockView, FeatureLevel, Heightmap, flag};
use super::predicate::{BlockPredicate, block_table};
use super::providers::IntProvider;
use super::state_provider::StateProvider;
use super::survival;
use crate::blocks::StateId;
use crate::data::Result;
use crate::fluid::Fluid;
use crate::random::Random;

type Pos = (i32, i32, i32);

fn field<'a>(v: &'a Value, name: &str) -> Result<&'a Value> {
    v.get(name).ok_or_else(|| format!("нет поля {name}"))
}

pub(crate) fn check_supported(data: &BlockData, provider: &StateProvider) -> Result<()> {
    let mut states = Vec::new();
    provider.possible_states(&mut states);
    for s in states {
        if !survival::is_supported(data, s) {
            return Err(format!(
                "canSurvive не разобран для {}",
                data.reg.block_of(s).kind
            ));
        }
    }
    Ok(())
}

/// `DoublePlantBlock`: блок с половинками `half`.
fn is_double_plant(data: &BlockData, state: StateId) -> bool {
    matches!(
        data.reg.block_of(state).kind.as_str(),
        "minecraft:double_plant"
            | "minecraft:tall_flower"
            | "minecraft:tall_seagrass"
            | "minecraft:small_dripleaf"
    )
}

/// `copyWaterloggedFrom`: у блока с `waterlogged` значение берется из воды в точке.
fn copy_waterlogged(level: &FeatureLevel, state: StateId, (x, y, z): Pos) -> StateId {
    let reg = &level.data.reg;
    if reg.has_property(state, "waterlogged") {
        let water = level.data.has(level.get(x, y, z), flag::WATER);
        reg.with_property(state, "waterlogged", if water { "true" } else { "false" })
            .unwrap()
    } else {
        state
    }
}

/// `DoublePlantBlock.placeAt`.
fn place_double_plant(level: &mut FeatureLevel, state: StateId, (x, y, z): Pos) {
    let reg = level.data.reg.clone();
    let lower = reg.with_property(state, "half", "lower").unwrap();
    let upper = reg.with_property(state, "half", "upper").unwrap();
    let lower = copy_waterlogged(level, lower, (x, y, z));
    level.set(x, y, z, lower);
    let upper = copy_waterlogged(level, upper, (x, y + 1, z));
    level.set(x, y + 1, z, upper);
}

const HORIZONTAL: [(&str, (i32, i32, i32)); 4] = [
    ("north", (0, 0, -1)),
    ("east", (1, 0, 0)),
    ("south", (0, 0, 1)),
    ("west", (-1, 0, 0)),
];

fn is_pale_carpet(level: &impl BlockView, s: StateId) -> bool {
    level.data().reg.block_of(s).kind == "minecraft:mossy_carpet"
}

/// `MossyCarpetBlock.getUpdatedState`.
pub fn mossy_updated_state(
    level: &impl BlockView,
    mut state: StateId,
    (x, y, z): Pos,
    create_sides: bool,
) -> StateId {
    let reg = &level.data().reg;
    let base = reg.property(state, "bottom") == Some("true");
    let create_sides = create_sides || base;
    let above = level.get(x, y + 1, z);
    let below = level.get(x, y - 1, z);
    for (name, d) in HORIZONTAL {
        let supported = survival::vine_acceptable(level, (x + d.0, y, z + d.2), d);
        let mut side = if !supported {
            "none"
        } else if create_sides {
            "low"
        } else {
            reg.property(state, name).unwrap()
        };
        if side == "low" {
            if is_pale_carpet(level, above)
                && reg.property(above, name) != Some("none")
                && reg.property(above, "bottom") != Some("true")
            {
                side = "tall";
            }
            if !base && is_pale_carpet(level, below) && reg.property(below, name) == Some("none") {
                side = "none";
            }
        }
        state = reg.with_property(state, name, side).unwrap();
    }
    state
}

pub fn mossy_has_faces(level: &impl BlockView, s: StateId) -> bool {
    let reg = &level.data().reg;
    reg.property(s, "bottom") == Some("true")
        || HORIZONTAL
            .iter()
            .any(|(name, _)| reg.property(s, name) != Some("none"))
}

/// `MossyCarpetBlock.createTopperWithSideChance`: верхняя часть над ковром у `(x, y, z)`, каждая
/// сторона остается по броску `coin`. Воздух, если верхней части не нужно.
pub fn mossy_topper(
    level: &impl BlockView,
    (x, y, z): Pos,
    mut coin: impl FnMut() -> bool,
) -> StateId {
    let above_pos = (x, y + 1, z);
    let previous = level.get(above_pos.0, above_pos.1, above_pos.2);
    let is_carpet = is_pale_carpet(level, previous);
    let data = level.data();
    let previous_base = data.reg.property(previous, "bottom") == Some("true");
    let replaceable = data.has(previous, flag::REPLACEABLE);
    if (!is_carpet || !previous_base) && (is_carpet || replaceable) {
        let reg = &data.reg;
        let carpet = reg.default_state("minecraft:pale_moss_carpet").unwrap();
        let no_base = reg.with_property(carpet, "bottom", "false").unwrap();
        let mut above_state = mossy_updated_state(level, no_base, above_pos, true);
        for (name, _) in HORIZONTAL {
            if reg.property(above_state, name) != Some("none") && !coin() {
                above_state = reg.with_property(above_state, name, "none").unwrap();
            }
        }
        if mossy_has_faces(level, above_state) && above_state != previous {
            return above_state;
        }
    }
    data.air
}

/// `MossyCarpetBlock.placeAt`.
fn place_mossy_carpet(level: &mut FeatureLevel, pos: Pos) {
    let carpet = level
        .data
        .reg
        .default_state("minecraft:pale_moss_carpet")
        .unwrap();
    let adjusted = mossy_updated_state(level, carpet, pos, true);
    level.set(pos.0, pos.1, pos.2, adjusted);
    let mut random = level.region_random().clone();
    let topper = mossy_topper(level, pos, || random.next_bool());
    *level.region_random() = random;
    if !level.data.has(topper, flag::AIR) {
        level.set(pos.0, pos.1 + 1, pos.2, topper);
        let bottom = mossy_updated_state(level, adjusted, pos, true);
        level.set(pos.0, pos.1, pos.2, bottom);
    }
}

#[derive(Debug)]
pub struct SimpleBlock {
    provider: StateProvider,
    schedule_tick: bool,
}

impl SimpleBlock {
    pub fn parse(data: &BlockData, config: &Value) -> Result<Self> {
        let provider = StateProvider::parse(data, field(config, "to_place")?)?;
        check_supported(data, &provider)?;
        let schedule_tick = config
            .get("schedule_tick")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        Ok(Self {
            provider,
            schedule_tick,
        })
    }

    pub fn place(&self, level: &mut FeatureLevel, random: &mut FRandom, pos: Pos) -> bool {
        let Some(state) = self.provider.get_optional(level, random, pos) else {
            return false;
        };
        if !survival::can_survive(level, state, pos.0, pos.1, pos.2) {
            return false;
        }
        if is_double_plant(level.data, state) {
            if !level.is_air(pos.0, pos.1 + 1, pos.2) {
                return false;
            }
            place_double_plant(level, state, pos);
        } else if level.data.reg.block_of(state).kind == "minecraft:mossy_carpet" {
            place_mossy_carpet(level, pos);
        } else {
            level.set(pos.0, pos.1, pos.2, state);
        }
        if self.schedule_tick {
            let placed = level.get(pos.0, pos.1, pos.2);
            let block = level.data.reg.block_index_of(placed);
            BlockView::schedule_block_tick(level, pos.0, pos.1, pos.2, block, 1);
        }
        true
    }
}

#[derive(Debug)]
pub struct Disk {
    provider: StateProvider,
    target: BlockPredicate,
    radius: IntProvider,
    half_height: i32,
}

impl Disk {
    pub fn parse(data: &BlockData, config: &Value) -> Result<Self> {
        Ok(Self {
            provider: StateProvider::parse(data, field(config, "state_provider")?)?,
            target: BlockPredicate::parse(data, field(config, "target")?)?,
            radius: IntProvider::parse(field(config, "radius")?)?,
            half_height: field(config, "half_height")?
                .as_i64()
                .ok_or("half_height")? as i32,
        })
    }

    pub fn place(&self, level: &mut FeatureLevel, random: &mut FRandom, origin: Pos) -> bool {
        let (ox, oy, oz) = origin;
        let top = oy + self.half_height;
        let bottom = oy - self.half_height - 1;
        let r = self.radius.sample(random);
        let mut placed_any = false;
        // `BlockPos.betweenClosed`: x быстрее всего, затем y, затем z (y здесь не меняется).
        for z in oz - r..=oz + r {
            for x in ox - r..=ox + r {
                let (xd, zd) = (x - ox, z - oz);
                if xd * xd + zd * zd <= r * r {
                    placed_any |= self.place_column(level, random, x, z, top, bottom);
                }
            }
        }
        placed_any
    }

    fn place_column(
        &self,
        level: &mut FeatureLevel,
        random: &mut FRandom,
        x: i32,
        z: i32,
        top: i32,
        bottom: i32,
    ) -> bool {
        let mut placed_any = false;
        let mut placed_above = false;
        let mut y = top;
        while y > bottom {
            if self.target.test(level, x, y, z) {
                if let Some(state) = self.provider.get_optional(level, random, (x, y, z)) {
                    level.set(x, y, z, state);
                    if !placed_above {
                        level.mark_above_for_post_processing(x, y, z);
                    }
                    placed_any = true;
                    placed_above = true;
                }
            } else {
                placed_above = false;
            }
            y -= 1;
        }
        placed_any
    }
}

#[derive(Debug)]
pub struct Spring {
    state: StateId,
    valid: std::sync::Arc<Vec<bool>>,
    requires_block_below: bool,
    rock_count: i32,
    hole_count: i32,
}

impl Spring {
    pub fn parse(data: &BlockData, config: &Value) -> Result<Self> {
        let fluid = field(config, "state")?;
        let name = fluid
            .get("Name")
            .and_then(Value::as_str)
            .ok_or("нет Name")?;
        // `FluidState.createLegacyBlock`: у источника уровень 0 (свойство `falling` из конфигурации
        // у источников не существует и игнорируется).
        if name.contains("flowing") {
            return Err("spring_feature: текучая жидкость не поддержана".into());
        }
        let base = data.reg.default_state(name).ok_or("неизвестная жидкость")?;
        let state = data
            .reg
            .with_property(base, "level", "0")
            .ok_or("у жидкости нет level")?;
        Ok(Self {
            state,
            valid: block_table(data, field(config, "valid_blocks")?)?,
            requires_block_below: config
                .get("requires_block_below")
                .and_then(Value::as_bool)
                .unwrap_or(true),
            rock_count: config
                .get("rock_count")
                .and_then(Value::as_i64)
                .unwrap_or(4) as i32,
            hole_count: config
                .get("hole_count")
                .and_then(Value::as_i64)
                .unwrap_or(1) as i32,
        })
    }

    pub fn place(&self, level: &mut FeatureLevel, (x, y, z): Pos) -> bool {
        let valid = |level: &FeatureLevel, x, y, z| self.valid[level.get(x, y, z) as usize];
        if !valid(level, x, y + 1, z) {
            return false;
        }
        if self.requires_block_below && !valid(level, x, y - 1, z) {
            return false;
        }
        let current = level.get(x, y, z);
        if !level.data.has(current, flag::AIR) && !self.valid[current as usize] {
            return false;
        }
        let sides = [(-1, 0, 0), (1, 0, 0), (0, 0, -1), (0, 0, 1), (0, -1, 0)];
        let rocks = sides
            .iter()
            .filter(|d| valid(level, x + d.0, y + d.1, z + d.2))
            .count() as i32;
        let holes = sides
            .iter()
            .filter(|d| level.is_air(x + d.0, y + d.1, z + d.2))
            .count() as i32;
        if rocks == self.rock_count && holes == self.hole_count {
            level.set(x, y, z, self.state);
            if let Some(f) = Fluid::of(level.data, self.state) {
                BlockView::schedule_fluid_tick(level, x, y, z, f.kind(), 0);
            }
            return true;
        }
        false
    }
}

#[derive(Debug)]
pub struct BlockColumn {
    layers: Vec<(IntProvider, StateProvider)>,
    /// +1 вверх, -1 вниз.
    direction: i32,
    allowed: BlockPredicate,
    prioritize_tip: bool,
}

impl BlockColumn {
    pub fn parse(data: &BlockData, config: &Value) -> Result<Self> {
        let mut layers = Vec::new();
        for l in field(config, "layers")?.as_array().ok_or("layers")? {
            let provider = StateProvider::parse(data, field(l, "provider")?)?;
            check_supported(data, &provider)?;
            layers.push((IntProvider::parse(field(l, "height")?)?, provider));
        }
        Ok(Self {
            layers,
            direction: match field(config, "direction")?.as_str() {
                Some("up") => 1,
                Some("down") => -1,
                other => return Err(format!("направление {other:?} не поддержано")),
            },
            allowed: BlockPredicate::parse(data, field(config, "allowed_placement")?)?,
            prioritize_tip: field(config, "prioritize_tip")?
                .as_bool()
                .ok_or("prioritize_tip")?,
        })
    }

    pub fn place(&self, level: &mut FeatureLevel, random: &mut FRandom, (x, y, z): Pos) -> bool {
        let mut heights: Vec<i32> = self.layers.iter().map(|l| l.0.sample(random)).collect();
        let total: i32 = heights.iter().sum();
        if total == 0 {
            return false;
        }
        let mut ny = y + self.direction;
        for step in 0..total {
            if !self.allowed.test(level, x, ny, z) {
                truncate(&mut heights, total, step, self.prioritize_tip);
                break;
            }
            ny += self.direction;
        }
        let mut py = y;
        for (i, (_, provider)) in self.layers.iter().enumerate() {
            for _ in 0..heights[i] {
                let state = provider.get(level, random, (x, py, z));
                level.set(x, py, z, state);
                py += self.direction;
            }
        }
        true
    }
}

fn truncate(heights: &mut [i32], total: i32, new_height: i32, prioritize_tip: bool) {
    let mut remove = total - new_height;
    let order: Vec<usize> = if prioritize_tip {
        (0..heights.len()).collect()
    } else {
        (0..heights.len()).rev().collect()
    };
    for i in order {
        if remove <= 0 {
            break;
        }
        let take = heights[i].min(remove);
        remove -= take;
        heights[i] -= take;
    }
}

fn is_water_block(level: &FeatureLevel, x: i32, y: i32, z: i32) -> bool {
    let s = level.get(x, y, z);
    level.data.reg.block_index_of(s) == level.data.water_block()
}

#[derive(Debug)]
pub struct Seagrass {
    probability: f64,
}

impl Seagrass {
    pub fn parse(config: &Value) -> Result<Self> {
        Ok(Self {
            probability: field(config, "probability")?
                .as_f64()
                .ok_or("probability")? as f32 as f64,
        })
    }

    pub fn place(&self, level: &mut FeatureLevel, random: &mut FRandom, (ox, _, oz): Pos) -> bool {
        let x = random.next_int_bounded(8) - random.next_int_bounded(8);
        let z = random.next_int_bounded(8) - random.next_int_bounded(8);
        let (gx, gz) = (ox + x, oz + z);
        let gy = level.height(Heightmap::OceanFloor, gx, gz);
        if !is_water_block(level, gx, gy, gz) {
            return false;
        }
        let tall = random.next_double() < self.probability;
        let reg = level.data.reg.clone();
        let state = reg
            .default_state(if tall {
                "minecraft:tall_seagrass"
            } else {
                "minecraft:seagrass"
            })
            .unwrap();
        if !survival::can_survive(level, state, gx, gy, gz) {
            return false;
        }
        if tall {
            let upper = reg.with_property(state, "half", "upper").unwrap();
            if is_water_block(level, gx, gy + 1, gz) {
                level.set(gx, gy, gz, state);
                level.set(gx, gy + 1, gz, upper);
            }
        } else {
            level.set(gx, gy, gz, state);
        }
        true
    }
}

#[derive(Debug)]
pub struct Kelp {
    top: StateId,
    plant: StateId,
}

impl Kelp {
    pub fn new(data: &BlockData) -> Result<Self> {
        Ok(Self {
            top: data.reg.default_state("minecraft:kelp").ok_or("нет kelp")?,
            plant: data
                .reg
                .default_state("minecraft:kelp_plant")
                .ok_or("нет kelp_plant")?,
        })
    }

    fn with_age(&self, level: &FeatureLevel, random: &mut FRandom) -> StateId {
        let age = random.next_int_bounded(4) + 20;
        level
            .data
            .reg
            .with_property(self.top, "age", &age.to_string())
            .unwrap()
    }

    pub fn place(&self, level: &mut FeatureLevel, random: &mut FRandom, (ox, _, oz): Pos) -> bool {
        let mut placed = 0;
        let start = level.height(Heightmap::OceanFloor, ox, oz);
        if !is_water_block(level, ox, start, oz) {
            return false;
        }
        let height = 1 + random.next_int_bounded(10);
        for (h, y) in (0..=height).zip(start..) {
            if is_water_block(level, ox, y, oz)
                && is_water_block(level, ox, y + 1, oz)
                && survival::can_survive(level, self.plant, ox, y, oz)
            {
                if h == height {
                    let s = self.with_age(level, random);
                    level.set(ox, y, oz, s);
                    placed += 1;
                } else {
                    level.set(ox, y, oz, self.plant);
                }
            } else if h > 0 {
                let below = y - 1;
                let kelp = level.data.reg.block_index_of(self.top);
                let under = level.get(ox, below - 1, oz);
                if survival::can_survive(level, self.top, ox, below, oz)
                    && level.data.reg.block_index_of(under) != kelp
                {
                    let s = self.with_age(level, random);
                    level.set(ox, below, oz, s);
                    placed += 1;
                }
                break;
            }
        }
        placed > 0
    }
}

#[derive(Debug)]
pub struct SeaPickle {
    count: IntProvider,
    pickle: StateId,
}

impl SeaPickle {
    pub fn parse(data: &BlockData, config: &Value) -> Result<Self> {
        Ok(Self {
            count: IntProvider::parse(field(config, "count")?)?,
            pickle: data
                .reg
                .default_state("minecraft:sea_pickle")
                .ok_or("нет sea_pickle")?,
        })
    }

    pub fn place(&self, level: &mut FeatureLevel, random: &mut FRandom, (ox, _, oz): Pos) -> bool {
        let count = self.count.sample(random);
        let mut placed = 0;
        for _ in 0..count {
            let x = random.next_int_bounded(8) - random.next_int_bounded(8);
            let z = random.next_int_bounded(8) - random.next_int_bounded(8);
            let (px, pz) = (ox + x, oz + z);
            let py = level.height(Heightmap::OceanFloor, px, pz);
            let pickles = random.next_int_bounded(4) + 1;
            let state = level
                .data
                .reg
                .with_property(self.pickle, "pickles", &pickles.to_string())
                .unwrap();
            if is_water_block(level, px, py, pz) && survival::can_survive(level, state, px, py, pz)
            {
                level.set(px, py, pz, state);
                placed += 1;
            }
        }
        placed > 0
    }
}
