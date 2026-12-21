//! Ледяные фичи: синий лёд, ледяные шипы, айсберги, магма под водой.

use serde_json::Value;

use super::FRandom;
use super::level::{BlockData, FeatureLevel, flag};
use super::predicate::BlockPredicate;
use crate::blocks::StateId;
use crate::data::Result;
use crate::random::Random;

type Pos = (i32, i32, i32);

fn field<'a>(v: &'a Value, name: &str) -> Result<&'a Value> {
    v.get(name).ok_or_else(|| format!("нет поля {name}"))
}

fn block(data: &BlockData, name: &str) -> Result<u32> {
    data.reg
        .block_index(name)
        .ok_or_else(|| format!("нет блока {name}"))
}

fn is(level: &FeatureLevel, p: Pos, block: u32) -> bool {
    level.data.reg.block_index_of(level.get(p.0, p.1, p.2)) == block
}

/// `Mth.ceil(float)`.
fn ceil(v: f32) -> i32 {
    let i = v as i32;
    if v > i as f32 { i + 1 } else { i }
}

use super::survival::DIRECTIONS as ALL;

/// `BlueIceFeature`.
#[derive(Debug)]
pub struct BlueIce {
    water: u32,
    packed: u32,
    ice: u32,
    blue: u32,
    blue_state: StateId,
}

impl BlueIce {
    pub fn new(data: &BlockData) -> Result<Self> {
        Ok(Self {
            water: block(data, "minecraft:water")?,
            packed: block(data, "minecraft:packed_ice")?,
            ice: block(data, "minecraft:ice")?,
            blue: block(data, "minecraft:blue_ice")?,
            blue_state: data.state("minecraft:blue_ice")?,
        })
    }

    pub fn place(&self, level: &mut FeatureLevel, random: &mut FRandom, o: Pos) -> bool {
        if o.1 > level.sea_level - 1 {
            return false;
        }
        if !is(level, o, self.water) && !is(level, (o.0, o.1 - 1, o.2), self.water) {
            return false;
        }
        // Все направления, кроме `DOWN`.
        if !ALL[1..]
            .iter()
            .any(|d| is(level, (o.0 + d.0, o.1 + d.1, o.2 + d.2), self.packed))
        {
            return false;
        }
        level.set(o.0, o.1, o.2, self.blue_state);
        for _ in 0..200 {
            let y_off = random.next_int_bounded(5) - random.next_int_bounded(6);
            let mut xz = 3;
            if y_off < 2 {
                xz += y_off / 2;
            }
            if xz < 1 {
                continue;
            }
            let dx = random.next_int_bounded(xz) - random.next_int_bounded(xz);
            let dz = random.next_int_bounded(xz) - random.next_int_bounded(xz);
            let p = (o.0 + dx, o.1 + y_off, o.2 + dz);
            let state = level.get(p.0, p.1, p.2);
            let b = level.data.reg.block_index_of(state);
            let replaceable = level.data.has(state, flag::AIR)
                || [self.water, self.packed, self.ice].contains(&b);
            if replaceable
                && ALL
                    .iter()
                    .any(|d| is(level, (p.0 + d.0, p.1 + d.1, p.2 + d.2), self.blue))
            {
                level.set(p.0, p.1, p.2, self.blue_state);
            }
        }
        true
    }
}

/// `SpikeFeature` (ледяные шипы).
#[derive(Debug)]
pub struct Spike {
    state: StateId,
    can_place_on: BlockPredicate,
    can_replace: BlockPredicate,
}

impl Spike {
    pub fn parse(data: &BlockData, config: &Value) -> Result<Self> {
        Ok(Self {
            state: data.state_json(field(config, "state")?)?,
            can_place_on: BlockPredicate::parse(data, field(config, "can_place_on")?)?,
            can_replace: BlockPredicate::parse(data, field(config, "can_replace")?)?,
        })
    }

    fn put(&self, level: &mut FeatureLevel, p: Pos) {
        let state = level.get(p.0, p.1, p.2);
        if level.data.has(state, flag::AIR) || self.can_replace.test(level, p.0, p.1, p.2) {
            level.set(p.0, p.1, p.2, self.state);
        }
    }

    #[allow(clippy::neg_cmp_op_on_partial_ord)]
    pub fn place(&self, level: &mut FeatureLevel, random: &mut FRandom, origin: Pos) -> bool {
        let (ox, mut oy, oz) = origin;
        while level.is_air(ox, oy, oz) && oy > level.min_y() + 2 {
            oy -= 1;
        }
        if !self.can_place_on.test(level, ox, oy, oz) {
            return false;
        }
        oy += random.next_int_bounded(4);
        let height = random.next_int_bounded(4) + 7;
        let width = height / 4 + random.next_int_bounded(2);
        if width > 1 && random.next_int_bounded(60) == 0 {
            oy += 10 + random.next_int_bounded(30);
        }
        for y_off in 0..height {
            let scale = (1.0f32 - y_off as f32 / height as f32) * width as f32;
            let new_width = ceil(scale);
            for xo in -new_width..=new_width {
                let dx = xo.abs() as f32 - 0.25f32;
                for zo in -new_width..=new_width {
                    let dz = zo.abs() as f32 - 0.25f32;
                    let inside = (xo == 0 && zo == 0) || !(dx * dx + dz * dz > scale * scale);
                    let edge =
                        xo == -new_width || xo == new_width || zo == -new_width || zo == new_width;
                    if inside && (!edge || !(random.next_float() > 0.75f32)) {
                        self.put(level, (ox + xo, oy + y_off, oz + zo));
                        if y_off != 0 && new_width > 1 {
                            self.put(level, (ox + xo, oy - y_off, oz + zo));
                        }
                    }
                }
            }
        }
        let pillar_width = (width - 1).clamp(0, 1);
        for xo in -pillar_width..=pillar_width {
            for zo in -pillar_width..=pillar_width {
                let (cx, mut cy, cz) = (ox + xo, oy - 1, oz + zo);
                let mut run_length = 50;
                if xo.abs() == 1 && zo.abs() == 1 {
                    run_length = random.next_int_bounded(5);
                }
                while cy > 50 {
                    let state = level.get(cx, cy, cz);
                    if !level.data.has(state, flag::AIR)
                        && !self.can_replace.test(level, cx, cy, cz)
                        && state != self.state
                    {
                        break;
                    }
                    level.set(cx, cy, cz, self.state);
                    cy -= 1;
                    run_length -= 1;
                    if run_length <= 0 {
                        cy -= random.next_int_bounded(5) + 1;
                        run_length = random.next_int_bounded(5);
                    }
                }
            }
        }
        true
    }
}

/// `IcebergFeature`.
#[derive(Debug)]
pub struct Iceberg {
    main: StateId,
    packed: u32,
    snow_block: u32,
    blue: u32,
    ice: u32,
    water: u32,
    snow: u32,
    snow_block_state: StateId,
    water_state: StateId,
    air: StateId,
}

struct Params {
    height: i32,
    ellipse_c: i32,
    angle: f64,
    is_ellipse: bool,
    snow_on_top: bool,
}

impl Iceberg {
    pub fn parse(data: &BlockData, config: &Value) -> Result<Self> {
        Ok(Self {
            main: data.state_json(field(config, "state")?)?,
            packed: block(data, "minecraft:packed_ice")?,
            snow_block: block(data, "minecraft:snow_block")?,
            blue: block(data, "minecraft:blue_ice")?,
            ice: block(data, "minecraft:ice")?,
            water: block(data, "minecraft:water")?,
            snow: block(data, "minecraft:snow")?,
            snow_block_state: data.state("minecraft:snow_block")?,
            water_state: data.state("minecraft:water")?,
            air: data.air,
        })
    }

    fn is_iceberg_state(&self, level: &FeatureLevel, p: Pos) -> bool {
        let b = level.data.reg.block_index_of(level.get(p.0, p.1, p.2));
        b == self.packed || b == self.snow_block || b == self.blue
    }

    pub fn place(&self, level: &mut FeatureLevel, random: &mut FRandom, origin: Pos) -> bool {
        let origin = (origin.0, level.sea_level, origin.2);
        let snow_on_top = random.next_double() > 0.7;
        let shape_angle = random.next_double() * 2.0 * std::f64::consts::PI;
        let ellipse_a = 11 - random.next_int_bounded(5);
        let ellipse_c = 3 + random.next_int_bounded(3);
        let is_ellipse = random.next_double() > 0.7;
        let mut over_water = if is_ellipse {
            random.next_int_bounded(6) + 6
        } else {
            random.next_int_bounded(15) + 3
        };
        if !is_ellipse && random.next_double() > 0.9 {
            over_water += random.next_int_bounded(19) + 7;
        }
        let under_water = (over_water + random.next_int_bounded(11)).min(18);
        let width = (over_water + random.next_int_bounded(7) - random.next_int_bounded(5)).min(11);
        let a = if is_ellipse { ellipse_a } else { 11 };
        let mut p = Params {
            height: over_water,
            ellipse_c,
            angle: shape_angle,
            is_ellipse,
            snow_on_top,
        };
        for xo in -a..a {
            for zo in -a..a {
                for y_off in 0..over_water {
                    let radius = if is_ellipse {
                        Self::radius_ellipse(y_off, over_water, width)
                    } else {
                        Self::radius_round(random, y_off, over_water, width)
                    };
                    if is_ellipse || xo < radius {
                        self.iceberg_block(level, random, origin, &p, (xo, y_off, zo), radius, a);
                    }
                }
            }
        }
        self.smooth(level, origin, width, over_water, is_ellipse, ellipse_a);
        p.height = under_water;
        for xo in -a..a {
            for zo in -a..a {
                for y_off in (-under_water + 1..=-1).rev() {
                    let new_a = if is_ellipse {
                        ceil(
                            a as f32
                                * (1.0f32
                                    - (y_off as f64).powf(2.0) as f32
                                        / (under_water as f32 * 8.0f32)),
                        )
                    } else {
                        a
                    };
                    let radius = Self::radius_steep(random, -y_off, under_water, width);
                    if xo < radius {
                        self.iceberg_block(
                            level,
                            random,
                            origin,
                            &p,
                            (xo, y_off, zo),
                            radius,
                            new_a,
                        );
                    }
                }
            }
        }
        let cut_out = if is_ellipse {
            random.next_double() > 0.1
        } else {
            random.next_double() > 0.7
        };
        if cut_out {
            self.cut_out(
                level,
                random,
                width,
                over_water,
                origin,
                is_ellipse,
                ellipse_a,
                shape_angle,
                ellipse_c,
            );
        }
        true
    }

    #[allow(clippy::too_many_arguments)]
    fn cut_out(
        &self,
        level: &mut FeatureLevel,
        random: &mut FRandom,
        width: i32,
        height: i32,
        global: Pos,
        is_ellipse: bool,
        ellipse_a: i32,
        shape_angle: f64,
        ellipse_c: i32,
    ) {
        let sign_x = if random.next_bool() { -1 } else { 1 };
        let sign_z = if random.next_bool() { -1 } else { 1 };
        let mut x_off = random.next_int_bounded((width / 2 - 2).max(1));
        if random.next_bool() {
            x_off = width / 2 + 1 - random.next_int_bounded((width - width / 2 - 1).max(1));
        }
        let mut z_off = random.next_int_bounded((width / 2 - 2).max(1));
        if random.next_bool() {
            z_off = width / 2 + 1 - random.next_int_bounded((width - width / 2 - 1).max(1));
        }
        if is_ellipse {
            x_off = random.next_int_bounded((ellipse_a - 5).max(1));
            z_off = x_off;
        }
        let local = (sign_x * x_off, 0, sign_z * z_off);
        let angle = if is_ellipse {
            shape_angle + std::f64::consts::FRAC_PI_2
        } else {
            random.next_double() * 2.0 * std::f64::consts::PI
        };
        for y_off in 0..height - 3 {
            let radius = Self::radius_round(random, y_off, height, width);
            self.carve(
                level, radius, y_off, global, false, angle, local, ellipse_a, ellipse_c,
            );
        }
        let mut y_off = -1;
        while y_off > -height + random.next_int_bounded(5) {
            let radius = Self::radius_steep(random, -y_off, height, width);
            self.carve(
                level, radius, y_off, global, true, angle, local, ellipse_a, ellipse_c,
            );
            y_off -= 1;
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn carve(
        &self,
        level: &mut FeatureLevel,
        radius: i32,
        y_off: i32,
        global: Pos,
        under_water: bool,
        angle: f64,
        local: Pos,
        ellipse_a: i32,
        ellipse_c: i32,
    ) {
        let a = radius + 1 + ellipse_a / 3;
        let c = (radius - 3).min(3) + ellipse_c / 2 - 1;
        for xo in -a..a {
            for zo in -a..a {
                let dist = Self::signed_distance_ellipse(xo, zo, local, a, c, angle);
                if dist < 0.0 {
                    let p = (global.0 + xo, global.1 + y_off, global.2 + zo);
                    let is_snow_block = is(level, p, self.snow_block);
                    if self.is_iceberg_state(level, p) || is_snow_block {
                        if under_water {
                            level.set(p.0, p.1, p.2, self.water_state);
                        } else {
                            level.set(p.0, p.1, p.2, self.air);
                            if is(level, (p.0, p.1 + 1, p.2), self.snow) {
                                level.set(p.0, p.1 + 1, p.2, self.air);
                            }
                        }
                    }
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn iceberg_block(
        &self,
        level: &mut FeatureLevel,
        random: &mut FRandom,
        origin: Pos,
        p: &Params,
        (xo, y_off, zo): Pos,
        radius: i32,
        a: i32,
    ) {
        let dist = if p.is_ellipse {
            Self::signed_distance_ellipse(
                xo,
                zo,
                (0, 0, 0),
                a,
                Self::ellipse_c(y_off, p.height, p.ellipse_c),
                p.angle,
            )
        } else {
            Self::signed_distance_circle(xo, zo, radius, random)
        };
        if dist < 0.0 {
            let pos = (origin.0 + xo, origin.1 + y_off, origin.2 + zo);
            let compare = if p.is_ellipse {
                -0.5
            } else {
                (-6 - random.next_int_bounded(3)) as f64
            };
            if dist > compare && random.next_double() > 0.9 {
                return;
            }
            self.set_iceberg_block(level, random, pos, p.height - y_off, p);
        }
    }

    fn set_iceberg_block(
        &self,
        level: &mut FeatureLevel,
        random: &mut FRandom,
        pos: Pos,
        h_diff: i32,
        p: &Params,
    ) {
        let state = level.get(pos.0, pos.1, pos.2);
        let b = level.data.reg.block_index_of(state);
        if level.data.has(state, flag::AIR)
            || b == self.snow_block
            || b == self.ice
            || b == self.water
        {
            let randomness = !p.is_ellipse || random.next_double() > 0.05;
            let divisor = if p.is_ellipse { 3 } else { 2 };
            if p.snow_on_top
                && b != self.water
                && h_diff as f64
                    <= random.next_int_bounded((p.height / divisor).max(1)) as f64
                        + p.height as f64 * 0.6f64
                && randomness
            {
                level.set(pos.0, pos.1, pos.2, self.snow_block_state);
            } else {
                level.set(pos.0, pos.1, pos.2, self.main);
            }
        }
    }

    fn ellipse_c(y_off: i32, height: i32, c: i32) -> i32 {
        if y_off > 0 && height - y_off <= 3 {
            c - (4 - (height - y_off))
        } else {
            c
        }
    }

    fn signed_distance_circle(xo: i32, zo: i32, radius: i32, random: &mut FRandom) -> f64 {
        let off = 10.0f32 * random.next_float().clamp(0.2f32, 0.8f32) / radius as f32;
        off as f64 + (xo as f64).powf(2.0) + (zo as f64).powf(2.0) - (radius as f64).powf(2.0)
    }

    fn signed_distance_ellipse(xo: i32, zo: i32, origin: Pos, a: i32, c: i32, angle: f64) -> f64 {
        let (dx, dz) = ((xo - origin.0) as f64, (zo - origin.2) as f64);
        ((dx * angle.cos() - dz * angle.sin()) / a as f64).powf(2.0)
            + ((dx * angle.sin() + dz * angle.cos()) / c as f64).powf(2.0)
            - 1.0
    }

    fn radius_round(random: &mut FRandom, y_off: i32, height: i32, width: i32) -> i32 {
        let k = 3.5f32 - random.next_float();
        let mut scale =
            (1.0f32 - (y_off as f64).powf(2.0) as f32 / (height as f32 * k)) * width as f32;
        if height > 15 + random.next_int_bounded(5) {
            let temp = if y_off < 3 + random.next_int_bounded(6) {
                y_off / 2
            } else {
                y_off
            };
            scale = (1.0f32 - temp as f32 / (height as f32 * k * 0.4f32)) * width as f32;
        }
        ceil(scale / 2.0f32)
    }

    fn radius_ellipse(y_off: i32, height: i32, width: i32) -> i32 {
        let scale =
            (1.0f32 - (y_off as f64).powf(2.0) as f32 / (height as f32 * 1.0f32)) * width as f32;
        ceil(scale / 2.0f32)
    }

    fn radius_steep(random: &mut FRandom, y_off: i32, height: i32, width: i32) -> i32 {
        let k = 1.0f32 + random.next_float() / 2.0f32;
        let scale = (1.0f32 - y_off as f32 / (height as f32 * k)) * width as f32;
        ceil(scale / 2.0f32)
    }

    fn smooth(
        &self,
        level: &mut FeatureLevel,
        origin: Pos,
        width: i32,
        height: i32,
        is_ellipse: bool,
        ellipse_a: i32,
    ) {
        let a = if is_ellipse { ellipse_a } else { width / 2 };
        for x in -a..=a {
            for z in -a..=a {
                for y_off in 0..=height {
                    let p = (origin.0 + x, origin.1 + y_off, origin.2 + z);
                    let iceberg = self.is_iceberg_state(level, p);
                    if iceberg || is(level, p, self.snow) {
                        if level.is_air(p.0, p.1 - 1, p.2) {
                            level.set(p.0, p.1, p.2, self.air);
                            level.set(p.0, p.1 + 1, p.2, self.air);
                        } else if iceberg {
                            let counter = [(-1, 0), (1, 0), (0, -1), (0, 1)]
                                .iter()
                                .filter(|(dx, dz)| {
                                    !self.is_iceberg_state(level, (p.0 + dx, p.1, p.2 + dz))
                                })
                                .count();
                            if counter >= 3 {
                                level.set(p.0, p.1, p.2, self.air);
                            }
                        }
                    }
                }
            }
        }
    }
}

/// `UnderwaterMagmaFeature`: магма на дне, не видимая снаружи.
#[derive(Debug)]
pub struct UnderwaterMagma {
    floor_search_range: i32,
    radius: i32,
    probability: f32,
    water: u32,
    magma: StateId,
}

impl UnderwaterMagma {
    pub fn parse(data: &BlockData, config: &Value) -> Result<Self> {
        let int = |n: &str| -> Result<i32> {
            Ok(field(config, n)?.as_i64().ok_or_else(|| n.to_string())? as i32)
        };
        Ok(Self {
            floor_search_range: int("floor_search_range")?,
            radius: int("placement_radius_around_floor")?,
            probability: field(config, "placement_probability_per_valid_position")?
                .as_f64()
                .ok_or("probability")? as f32,
            water: block(data, "minecraft:water")?,
            magma: data.state("minecraft:magma_block")?,
        })
    }

    /// Закрыта ли грань `face` блока по окклюзии (`!isVisibleFromOutside`).
    fn covered(level: &FeatureLevel, p: Pos, face: Pos) -> bool {
        let s = level.get(p.0, p.1, p.2);
        level
            .data
            .has(s, flag::OCCLUDES[super::survival::face_index(face)])
    }

    fn valid(&self, level: &FeatureLevel, p: Pos) -> bool {
        let s = level.get(p.0, p.1, p.2);
        let water_or_air =
            level.data.reg.block_index_of(s) == self.water || level.data.has(s, flag::AIR);
        if water_or_air || !Self::covered(level, (p.0, p.1 - 1, p.2), (0, 1, 0)) {
            return false;
        }
        for d in [(0, 0, -1), (1, 0, 0), (0, 0, 1), (-1, 0, 0)] {
            let n = (p.0 + d.0, p.1, p.2 + d.2);
            if !Self::covered(level, n, (-d.0, 0, -d.2)) {
                return false;
            }
        }
        true
    }

    pub fn place(&self, level: &mut FeatureLevel, random: &mut FRandom, origin: Pos) -> bool {
        let (x, y, z) = origin;
        if !is(level, origin, self.water) {
            return false;
        }
        let mut fy = y;
        let mut i = 1;
        while i < self.floor_search_range && is(level, (x, fy, z), self.water) {
            fy -= 1;
            i += 1;
        }
        if is(level, (x, fy, z), self.water) {
            return false;
        }
        let r = self.radius;
        let mut placed = false;
        for pz in z - r..=z + r {
            for py in fy - r..=fy + r {
                for px in x - r..=x + r {
                    if random.next_float() < self.probability && self.valid(level, (px, py, pz)) {
                        level.set(px, py, pz, self.magma);
                        placed = true;
                    }
                }
            }
        }
        placed
    }
}
