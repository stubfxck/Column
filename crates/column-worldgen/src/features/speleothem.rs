//! Сталактиты и сталагмиты: одиночные (`speleothem`), группы (`speleothem_cluster`) и
//! большие (`large_dripstone`). Блок-основа и остриё задаются конфигурацией (капельник, сера).

use std::sync::Arc;

use serde_json::Value;

use super::FRandom;
use super::level::{BlockData, FeatureLevel, Heightmap, flag};
use super::predicate::block_table;
use super::providers::{FloatProvider, IntProvider};
use crate::blocks::StateId;
use crate::data::Result;
use crate::jmath::{mth_cos, mth_sin};
use crate::random::Random;

type Pos = (i32, i32, i32);

fn field<'a>(v: &'a Value, name: &str) -> Result<&'a Value> {
    v.get(name).ok_or_else(|| format!("нет поля {name}"))
}

fn int(v: &Value, name: &str) -> Result<i32> {
    Ok(field(v, name)?.as_i64().ok_or_else(|| name.to_string())? as i32)
}

fn float(v: &Value, name: &str) -> Result<f32> {
    Ok(field(v, name)?.as_f64().ok_or_else(|| name.to_string())? as f32)
}

/// Общие блоки: основа, остриё и допустимые к замене.
#[derive(Debug)]
struct Blocks {
    base_block: u32,
    base_state: StateId,
    pointed_block: u32,
    pointed: StateId,
    replaceable: Arc<Vec<bool>>,
    water: u32,
    lava: u32,
}

const THICKNESS_TIP_MERGE: &str = "tip_merge";
const THICKNESS_TIP: &str = "tip";
const THICKNESS_FRUSTUM: &str = "frustum";
const THICKNESS_MIDDLE: &str = "middle";
const THICKNESS_BASE: &str = "base";

impl Blocks {
    fn parse(data: &BlockData, config: &Value) -> Result<Self> {
        let base_state = data.state_json(field(config, "base_block")?)?;
        let pointed = data.state_json(field(config, "pointed_block")?)?;
        let reg = &data.reg;
        Ok(Self {
            base_block: reg.block_index_of(base_state),
            base_state,
            pointed_block: reg.block_index_of(pointed),
            pointed,
            replaceable: block_table(data, field(config, "replaceable_blocks")?)?,
            water: reg.block_index("minecraft:water").ok_or("water")?,
            lava: reg.block_index("minecraft:lava").ok_or("lava")?,
        })
    }

    fn block_at(&self, level: &FeatureLevel, p: Pos) -> u32 {
        level.data.reg.block_index_of(level.get(p.0, p.1, p.2))
    }

    fn is_empty_or_water(&self, level: &FeatureLevel, p: Pos) -> bool {
        let s = level.get(p.0, p.1, p.2);
        level.data.has(s, flag::AIR) || level.data.reg.block_index_of(s) == self.water
    }

    /// `SpeleothemUtils.isBase`.
    fn is_base(&self, level: &FeatureLevel, p: Pos) -> bool {
        let s = level.get(p.0, p.1, p.2);
        level.data.reg.block_index_of(s) == self.base_block || self.replaceable[s as usize]
    }

    fn place_base_if_possible(&self, level: &mut FeatureLevel, p: Pos) -> bool {
        let s = level.get(p.0, p.1, p.2);
        if self.replaceable[s as usize] {
            level.set(p.0, p.1, p.2, self.base_state);
            true
        } else {
            false
        }
    }

    /// `SpeleothemUtils.growSpeleothem` (с `buildBaseToTipColumn`).
    fn grow(&self, level: &mut FeatureLevel, start: Pos, tip: Pos, height: i32, merged_tip: bool) {
        let behind = (start.0 - tip.0, start.1 - tip.1, start.2 - tip.2);
        if !self.is_base(level, behind) {
            return;
        }
        let mut column: Vec<&str> = Vec::new();
        if height >= 3 {
            column.push(THICKNESS_BASE);
            for _ in 0..height - 3 {
                column.push(THICKNESS_MIDDLE);
            }
        }
        if height >= 2 {
            column.push(THICKNESS_FRUSTUM);
        }
        if height >= 1 {
            column.push(if merged_tip {
                THICKNESS_TIP_MERGE
            } else {
                THICKNESS_TIP
            });
        }
        let direction = if tip.1 > 0 { "up" } else { "down" };
        let mut pos = start;
        for thickness in column {
            let reg = &level.data.reg;
            let mut s = reg
                .with_property(self.pointed, "vertical_direction", direction)
                .unwrap();
            s = reg.with_property(s, "thickness", thickness).unwrap();
            let in_water = level.data.has(level.get(pos.0, pos.1, pos.2), flag::WATER);
            s = reg
                .with_property(s, "waterlogged", if in_water { "true" } else { "false" })
                .unwrap();
            level.set(pos.0, pos.1, pos.2, s);
            pos = (pos.0 + tip.0, pos.1 + tip.1, pos.2 + tip.2);
        }
    }
}

/// `Column.scan`: границы столба клеток, подходящих под `inside`, с краями `edge`.
fn scan_column(
    level: &FeatureLevel,
    pos: Pos,
    range: i32,
    inside: &dyn Fn(&FeatureLevel, Pos) -> bool,
    edge: &dyn Fn(&FeatureLevel, Pos) -> bool,
) -> Option<(Option<i32>, Option<i32>)> {
    if !inside(level, pos) {
        return None;
    }
    let scan = |step: i32| -> Option<i32> {
        let mut y = pos.1;
        let mut i = 1;
        while i < range && inside(level, (pos.0, y, pos.2)) {
            y += step;
            i += 1;
        }
        edge(level, (pos.0, y, pos.2)).then_some(y)
    };
    let ceiling = scan(1);
    let floor = scan(-1);
    Some((floor, ceiling))
}

/// `SpeleothemUtils.getSpeleothemHeight`.
fn speleothem_height(xz_distance: f64, radius: f64, scale: f64, bluntness: f64) -> f64 {
    let d = if xz_distance < bluntness {
        bluntness
    } else {
        xz_distance
    };
    let r = d / radius * 0.384;
    let part1 = 0.75 * r.powf(1.3333333333333333);
    let part2 = r.powf(0.6666666666666666);
    let part3 = 0.3333333333333333 * r.ln();
    let h = (scale * (part1 - part2 - part3)).max(0.0);
    h / 0.384 * radius
}

/// `speleothem`: одна капля.
#[derive(Debug)]
pub struct Speleothem {
    blocks: Blocks,
    chance_of_taller: f32,
    chance_of_directional_spread: f32,
    chance_of_radius2: f32,
    chance_of_radius3: f32,
}

impl Speleothem {
    pub fn parse(data: &BlockData, config: &Value) -> Result<Self> {
        let opt = |name: &str, default: f32| -> Result<f32> {
            match config.get(name) {
                Some(_) => float(config, name),
                None => Ok(default),
            }
        };
        Ok(Self {
            blocks: Blocks::parse(data, config)?,
            chance_of_taller: opt("chance_of_taller_generation", 0.2)?,
            chance_of_directional_spread: opt("chance_of_directional_spread", 0.7)?,
            chance_of_radius2: opt("chance_of_spread_radius2", 0.5)?,
            chance_of_radius3: opt("chance_of_spread_radius3", 0.5)?,
        })
    }

    pub fn place(&self, level: &mut FeatureLevel, random: &mut FRandom, pos: Pos) -> bool {
        let b = &self.blocks;
        let above = b.is_base(level, (pos.0, pos.1 + 1, pos.2));
        let below = b.is_base(level, (pos.0, pos.1 - 1, pos.2));
        let tip: Pos = if above && below {
            if random.next_bool() {
                (0, -1, 0)
            } else {
                (0, 1, 0)
            }
        } else if above {
            (0, -1, 0)
        } else if below {
            (0, 1, 0)
        } else {
            return false;
        };
        let root = (pos.0 - tip.0, pos.1 - tip.1, pos.2 - tip.2);
        self.patch_of_base_blocks(level, random, root);
        let ahead = (pos.0 + tip.0, pos.1 + tip.1, pos.2 + tip.2);
        let height =
            if random.next_float() < self.chance_of_taller && b.is_empty_or_water(level, ahead) {
                2
            } else {
                1
            };
        b.grow(level, pos, tip, height, false);
        true
    }

    fn patch_of_base_blocks(&self, level: &mut FeatureLevel, random: &mut FRandom, pos: Pos) {
        let b = &self.blocks;
        b.place_base_if_possible(level, pos);
        for d in [(0, 0, -1), (1, 0, 0), (0, 0, 1), (-1, 0, 0)] {
            if random.next_float() > self.chance_of_directional_spread {
                continue;
            }
            let p1 = (pos.0 + d.0, pos.1 + d.1, pos.2 + d.2);
            b.place_base_if_possible(level, p1);
            if random.next_float() > self.chance_of_radius2 {
                continue;
            }
            let p2 = random_neighbor(random, p1);
            b.place_base_if_possible(level, p2);
            if random.next_float() > self.chance_of_radius3 {
                continue;
            }
            let p3 = random_neighbor(random, p2);
            b.place_base_if_possible(level, p3);
        }
    }
}

/// `pos.relative(Direction.getRandom(random))`: `Direction.values()[nextInt(6)]`.
fn random_neighbor(random: &mut FRandom, p: Pos) -> Pos {
    let d = super::survival::DIRECTIONS[random.next_int_bounded(6) as usize];
    (p.0 + d.0, p.1 + d.1, p.2 + d.2)
}

/// `speleothem_cluster`: группа сталактитов и сталагмитов.
#[derive(Debug)]
pub struct SpeleothemCluster {
    blocks: Blocks,
    range: i32,
    height: IntProvider,
    radius: IntProvider,
    max_height_diff: i32,
    height_deviation: i32,
    layer_thickness: IntProvider,
    density: FloatProvider,
    wetness: FloatProvider,
    chance_at_max_distance: f32,
    max_distance_from_edge: i32,
    max_distance_for_height_bias: i32,
    base_stone: Arc<Vec<bool>>,
}

impl SpeleothemCluster {
    pub fn parse(data: &BlockData, config: &Value) -> Result<Self> {
        Ok(Self {
            blocks: Blocks::parse(data, config)?,
            range: int(config, "floor_to_ceiling_search_range")?,
            height: IntProvider::parse(field(config, "height")?)?,
            radius: IntProvider::parse(field(config, "radius")?)?,
            max_height_diff: int(config, "max_stalagmite_stalactite_height_diff")?,
            height_deviation: int(config, "height_deviation")?,
            layer_thickness: IntProvider::parse(field(
                config,
                "speleothem_block_layer_thickness",
            )?)?,
            density: FloatProvider::parse(field(config, "density")?)?,
            wetness: FloatProvider::parse(field(config, "wetness")?)?,
            chance_at_max_distance: float(
                config,
                "chance_of_speleothem_at_max_distance_from_center",
            )?,
            max_distance_from_edge: int(
                config,
                "max_distance_from_edge_affecting_chance_of_speleothem",
            )?,
            max_distance_for_height_bias: int(
                config,
                "max_distance_from_center_affecting_height_bias",
            )?,
            base_stone: data.tag("minecraft:base_stone_overworld")?,
        })
    }

    pub fn place(&self, level: &mut FeatureLevel, random: &mut FRandom, origin: Pos) -> bool {
        let b = &self.blocks;
        if !b.is_empty_or_water(level, origin) {
            return false;
        }
        let height = self.height.sample(random);
        let wetness = self.wetness.sample(random);
        let density = self.density.sample(random);
        let x_radius = self.radius.sample(random);
        let z_radius = self.radius.sample(random);
        for dx in -x_radius..=x_radius {
            for dz in -z_radius..=z_radius {
                let chance = self.chance_of_speleothem(x_radius, z_radius, dx, dz);
                let pos = (origin.0 + dx, origin.1, origin.2 + dz);
                self.place_column(
                    level,
                    random,
                    pos,
                    (dx, dz),
                    wetness,
                    chance,
                    height,
                    density,
                );
            }
        }
        true
    }

    /// `Mth.clampedMap` в `float`.
    fn clamped_map_f(value: f32, from_min: f32, from_max: f32, to_min: f32, to_max: f32) -> f32 {
        let f = (value - from_min) / (from_max - from_min);
        if f < 0.0 {
            to_min
        } else if f > 1.0 {
            to_max
        } else {
            to_min + f * (to_max - to_min)
        }
    }

    fn chance_of_speleothem(&self, xr: i32, zr: i32, dx: i32, dz: i32) -> f64 {
        let edge = (xr - dx.abs()).min(zr - dz.abs());
        Self::clamped_map_f(
            edge as f32,
            0.0,
            self.max_distance_from_edge as f32,
            self.chance_at_max_distance,
            1.0,
        ) as f64
    }

    fn speleothem_height(
        &self,
        random: &mut FRandom,
        dx: i32,
        dz: i32,
        density: f32,
        max_height: i32,
    ) -> i32 {
        if random.next_float() > density {
            return 0;
        }
        let dist = (dx.abs() + dz.abs()) as f64;
        let mean = crate::jmath::clamped_map(
            dist,
            0.0,
            self.max_distance_for_height_bias as f64,
            max_height as f64 / 2.0,
            0.0,
        ) as f32;
        // `ClampedNormalFloat.sample(random, mean, deviation, 0, maxHeight)`.
        let n = mean + random.next_gaussian() as f32 * self.height_deviation as f32;
        let min = 0.0f32;
        let max = max_height as f32;
        (if n < min { min } else { n.min(max) }) as i32
    }

    fn is_lava(&self, level: &FeatureLevel, p: Pos) -> bool {
        self.blocks.block_at(level, p) == self.blocks.lava
    }

    fn can_be_adjacent_to_water(&self, level: &FeatureLevel, p: Pos) -> bool {
        let s = level.get(p.0, p.1, p.2);
        self.base_stone[s as usize] || level.data.has(s, flag::WATER)
    }

    fn can_place_pool(&self, level: &FeatureLevel, p: Pos) -> bool {
        let b = &self.blocks;
        let s = level.get(p.0, p.1, p.2);
        let block = level.data.reg.block_index_of(s);
        if block == b.water || block == b.base_block || block == b.pointed_block {
            return false;
        }
        let above = level.get(p.0, p.1 + 1, p.2);
        if level.data.has(above, flag::WATER) {
            return false;
        }
        for d in [(0, 0, -1), (1, 0, 0), (0, 0, 1), (-1, 0, 0)] {
            if !self.can_be_adjacent_to_water(level, (p.0 + d.0, p.1, p.2 + d.2)) {
                return false;
            }
        }
        self.can_be_adjacent_to_water(level, (p.0, p.1 - 1, p.2))
    }

    fn replace_with_base(&self, level: &mut FeatureLevel, first: Pos, max_count: i32, step: i32) {
        let mut p = first;
        for _ in 0..max_count {
            if !self.blocks.place_base_if_possible(level, p) {
                return;
            }
            p.1 += step;
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn place_column(
        &self,
        level: &mut FeatureLevel,
        random: &mut FRandom,
        pos: Pos,
        (dx, dz): (i32, i32),
        chance_of_water: f32,
        chance_of_speleothem: f64,
        cluster_height: i32,
        density: f32,
    ) {
        let b = &self.blocks;
        let Some((base_floor, ceiling)) = scan_column(
            level,
            pos,
            self.range,
            &|l, p| b.is_empty_or_water(l, p),
            &|l, p| !b.is_empty_or_water(l, p),
        ) else {
            return;
        };
        if ceiling.is_none() && base_floor.is_none() {
            return;
        }
        let want_pool = random.next_float() < chance_of_water;
        let mut floor = base_floor;
        if want_pool && base_floor.is_some() {
            let y = base_floor.unwrap();
            if self.can_place_pool(level, (pos.0, y, pos.2)) {
                level.set(
                    pos.0,
                    y,
                    pos.2,
                    level.data.state("minecraft:water").unwrap(),
                );
                floor = Some(y - 1);
            }
        }
        // Высота столба после возможной лужи: `Column.getHeight` (только когда есть оба края).
        let column_height = match (floor, ceiling) {
            (Some(f), Some(c)) => Some(c - f - 1),
            _ => None,
        };
        let want_stalactite = random.next_double() < chance_of_speleothem;
        let stalactite_height = match ceiling {
            Some(c) if want_stalactite && !self.is_lava(level, (pos.0, c, pos.2)) => {
                let thickness = self.layer_thickness.sample(random);
                self.replace_with_base(level, (pos.0, c, pos.2), thickness, 1);
                let max_for_column = match floor {
                    Some(f) => cluster_height.min(c - f),
                    None => cluster_height,
                };
                self.speleothem_height(random, dx, dz, density, max_for_column)
            }
            _ => 0,
        };
        let want_stalagmite = random.next_double() < chance_of_speleothem;
        let stalagmite_height = match floor {
            Some(f) if want_stalagmite && !self.is_lava(level, (pos.0, f, pos.2)) => {
                let thickness = self.layer_thickness.sample(random);
                self.replace_with_base(level, (pos.0, f, pos.2), thickness, -1);
                if ceiling.is_some() {
                    let diff = self.max_height_diff;
                    0.max(stalactite_height + (random.next_int_bounded(2 * diff + 1) - diff))
                } else {
                    self.speleothem_height(random, dx, dz, density, cluster_height)
                }
            }
            _ => 0,
        };
        let (actual_stalactite, actual_stalagmite) = match (ceiling, floor) {
            (Some(c), Some(f)) if c - stalactite_height <= f + stalagmite_height => {
                let lowest_bottom = (c - stalactite_height).max(f + 1);
                let highest_top = (f + stalagmite_height).min(c - 1);
                let bottom =
                    random.next_int_bounded(highest_top + 1 - lowest_bottom + 1) + lowest_bottom;
                (c - bottom, bottom - 1 - f)
            }
            _ => (stalactite_height, stalagmite_height),
        };
        let merge_tips = random.next_bool()
            && actual_stalactite > 0
            && actual_stalagmite > 0
            && column_height.is_some_and(|h| actual_stalactite + actual_stalagmite == h);
        if let Some(c) = ceiling {
            b.grow(
                level,
                (pos.0, c - 1, pos.2),
                (0, -1, 0),
                actual_stalactite,
                merge_tips,
            );
        }
        if let Some(f) = floor {
            b.grow(
                level,
                (pos.0, f + 1, pos.2),
                (0, 1, 0),
                actual_stalagmite,
                merge_tips,
            );
        }
    }
}

/// `large_dripstone`.
#[derive(Debug)]
pub struct LargeDripstone {
    replaceable: Arc<Vec<bool>>,
    range: i32,
    column_radius: IntProvider,
    height_scale: FloatProvider,
    max_radius_ratio: f32,
    stalactite_bluntness: FloatProvider,
    stalagmite_bluntness: FloatProvider,
    wind_speed: FloatProvider,
    min_radius_for_wind: i32,
    min_bluntness_for_wind: f32,
    dripstone: StateId,
    dripstone_block: u32,
    water: u32,
    lava: u32,
    base_stone: Arc<Vec<bool>>,
}

struct Dripstone {
    root: Pos,
    pointing_up: bool,
    radius: i32,
    bluntness: f64,
    scale: f64,
}

struct Wind {
    origin_y: i32,
    speed: Option<(f64, f64)>,
    max_offset: i32,
}

impl Wind {
    fn offset(&self, p: Pos) -> Pos {
        let Some((sx, sz)) = self.speed else {
            return p;
        };
        let dy = (self.origin_y - p.1) as f64;
        let dx = crate::jmath::floor(sx * dy).clamp(-self.max_offset, self.max_offset);
        let dz = crate::jmath::floor(sz * dy).clamp(-self.max_offset, self.max_offset);
        (p.0 + dx, p.1, p.2 + dz)
    }
}

impl Dripstone {
    fn height_at_radius(&self, r: f32) -> i32 {
        speleothem_height(r as f64, self.radius as f64, self.scale, self.bluntness) as i32
    }

    fn height(&self) -> i32 {
        self.height_at_radius(0.0)
    }

    fn suitable_for_wind(&self, cfg: &LargeDripstone) -> bool {
        self.radius >= cfg.min_radius_for_wind
            && self.bluntness >= cfg.min_bluntness_for_wind as f64
    }
}

impl LargeDripstone {
    pub fn parse(data: &BlockData, config: &Value) -> Result<Self> {
        let opt_range = match config.get("floor_to_ceiling_search_range") {
            Some(_) => int(config, "floor_to_ceiling_search_range")?,
            None => 30,
        };
        Ok(Self {
            replaceable: block_table(data, field(config, "replaceable_blocks")?)?,
            range: opt_range,
            column_radius: IntProvider::parse(field(config, "column_radius")?)?,
            height_scale: FloatProvider::parse(field(config, "height_scale")?)?,
            max_radius_ratio: float(config, "max_column_radius_to_cave_height_ratio")?,
            stalactite_bluntness: FloatProvider::parse(field(config, "stalactite_bluntness")?)?,
            stalagmite_bluntness: FloatProvider::parse(field(config, "stalagmite_bluntness")?)?,
            wind_speed: FloatProvider::parse(field(config, "wind_speed")?)?,
            min_radius_for_wind: int(config, "min_radius_for_wind")?,
            min_bluntness_for_wind: float(config, "min_bluntness_for_wind")?,
            dripstone: data.state("minecraft:dripstone_block")?,
            dripstone_block: data
                .reg
                .block_index("minecraft:dripstone_block")
                .ok_or("dripstone")?,
            water: data.reg.block_index("minecraft:water").ok_or("water")?,
            lava: data.reg.block_index("minecraft:lava").ok_or("lava")?,
            base_stone: data.tag("minecraft:base_stone_overworld")?,
        })
    }

    fn empty_or_water(&self, level: &FeatureLevel, p: Pos) -> bool {
        let s = level.get(p.0, p.1, p.2);
        level.data.has(s, flag::AIR) || level.data.reg.block_index_of(s) == self.water
    }

    fn empty_water_or_lava(&self, level: &FeatureLevel, p: Pos) -> bool {
        self.empty_or_water(level, p)
            || level.data.reg.block_index_of(level.get(p.0, p.1, p.2)) == self.lava
    }

    /// `SpeleothemUtils.isCircleMostlyEmbeddedInStone`.
    fn circle_embedded(&self, level: &FeatureLevel, center: Pos, radius: i32) -> bool {
        if self.empty_water_or_lava(level, center) {
            return false;
        }
        let increment = 6.0f32 / radius as f32;
        let mut angle = 0.0f32;
        let limit = (std::f64::consts::PI * 2.0) as f32;
        while angle < limit {
            let dx = (mth_cos(angle as f64) * radius as f32) as i32;
            let dz = (mth_sin(angle as f64) * radius as f32) as i32;
            if self.empty_water_or_lava(level, (center.0 + dx, center.1, center.2 + dz)) {
                return false;
            }
            angle += increment;
        }
        true
    }

    fn move_back(&self, level: &FeatureLevel, d: &mut Dripstone, wind: &Wind) -> bool {
        while d.radius > 1 {
            let mut new_root = d.root;
            let tries = 10.min(d.height());
            for _ in 0..tries {
                if level
                    .data
                    .reg
                    .block_index_of(level.get(new_root.0, new_root.1, new_root.2))
                    == self.lava
                {
                    return false;
                }
                if self.circle_embedded(level, wind.offset(new_root), d.radius) {
                    d.root = new_root;
                    return true;
                }
                new_root.1 += if d.pointing_up { -1 } else { 1 };
            }
            d.radius /= 2;
        }
        false
    }

    fn place_blocks(
        &self,
        level: &mut FeatureLevel,
        random: &mut FRandom,
        d: &Dripstone,
        wind: &Wind,
    ) {
        for dx in -d.radius..=d.radius {
            for dz in -d.radius..=d.radius {
                let current = ((dx * dx + dz * dz) as f32 as f64).sqrt() as f32;
                if current > d.radius as f32 {
                    continue;
                }
                let mut height = d.height_at_radius(current);
                if height <= 0 {
                    continue;
                }
                if (random.next_float() as f64) < 0.2 {
                    let f = random.next_float() * (1.0f32 - 0.8f32) + 0.8f32;
                    height = (height as f32 * f) as i32;
                }
                let mut pos = (d.root.0 + dx, d.root.1, d.root.2 + dz);
                let mut out_of_stone = false;
                let max_y = if d.pointing_up {
                    level.height(Heightmap::WorldSurfaceWg, pos.0, pos.2)
                } else {
                    i32::MAX
                };
                let mut i = 0;
                while i < height && pos.1 < max_y {
                    let wp = wind.offset(pos);
                    if self.empty_water_or_lava(level, wp) {
                        out_of_stone = true;
                        level.set(wp.0, wp.1, wp.2, self.dripstone);
                    } else if out_of_stone && self.base_stone[level.get(wp.0, wp.1, wp.2) as usize]
                    {
                        break;
                    }
                    pos.1 += if d.pointing_up { 1 } else { -1 };
                    i += 1;
                }
            }
        }
    }

    pub fn place(&self, level: &mut FeatureLevel, random: &mut FRandom, origin: Pos) -> bool {
        if !self.empty_or_water(level, origin) {
            return false;
        }
        let replaceable = &self.replaceable;
        let dripstone_block = self.dripstone_block;
        let lava = self.lava;
        let Some((Some(floor), Some(ceiling))) = scan_column(
            level,
            origin,
            self.range,
            &|l, p| self.empty_or_water(l, p),
            &|l, p| {
                let s = l.get(p.0, p.1, p.2);
                let b = l.data.reg.block_index_of(s);
                b == dripstone_block || replaceable[s as usize] || b == lava
            },
        ) else {
            return false;
        };
        let height = ceiling - floor - 1;
        if height < 4 {
            return false;
        }
        let max_by_height = (height as f32 * self.max_radius_ratio) as i32;
        let (cmin, cmax) = (
            self.column_radius.min_value(),
            self.column_radius.max_value(),
        );
        let max_radius = max_by_height.clamp(cmin, cmax);
        let radius = random.next_int_bounded(max_radius - cmin + 1) + cmin;
        let make = |root: Pos, up: bool, bluntness: &FloatProvider, r: &mut FRandom| Dripstone {
            root,
            pointing_up: up,
            radius,
            bluntness: bluntness.sample(r) as f64,
            scale: self.height_scale.sample(r) as f64,
        };
        let mut stalactite = make(
            (origin.0, ceiling - 1, origin.2),
            false,
            &self.stalactite_bluntness,
            random,
        );
        let mut stalagmite = make(
            (origin.0, floor + 1, origin.2),
            true,
            &self.stalagmite_bluntness,
            random,
        );
        let wind = if stalactite.suitable_for_wind(self) && stalagmite.suitable_for_wind(self) {
            let speed = self.wind_speed.sample(random);
            let direction = random.next_float() * (std::f32::consts::PI - 0.0f32) + 0.0f32;
            Wind {
                origin_y: origin.1,
                speed: Some((
                    (mth_cos(direction as f64) * speed) as f64,
                    (mth_sin(direction as f64) * speed) as f64,
                )),
                max_offset: 16 - radius,
            }
        } else {
            Wind {
                origin_y: 0,
                speed: None,
                max_offset: 0,
            }
        };
        let stalactite_ok = self.move_back(level, &mut stalactite, &wind);
        let stalagmite_ok = self.move_back(level, &mut stalagmite, &wind);
        if stalactite_ok {
            self.place_blocks(level, random, &stalactite, &wind);
        }
        if stalagmite_ok {
            self.place_blocks(level, random, &stalagmite, &wind);
        }
        true
    }
}
