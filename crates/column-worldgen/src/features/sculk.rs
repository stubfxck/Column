//! `sculk_patch`: заряды скалка (`SculkSpreader`), жилы, датчики и крикуны.

use std::sync::Arc;

use serde_json::Value;

use super::FRandom;
use super::level::{BlockData, FeatureLevel, flag};
use super::multiface::MultifaceGrowth;
use super::providers::IntProvider;
use super::survival::{DIRECTIONS, face_name, vine_acceptable};
use crate::blocks::StateId;
use crate::data::Result;
use crate::random::Random;

type Pos = (i32, i32, i32);

fn field<'a>(v: &'a Value, name: &str) -> Result<&'a Value> {
    v.get(name).ok_or_else(|| format!("нет поля {name}"))
}

fn int(v: &Value, name: &str) -> Result<i32> {
    Ok(field(v, name)?.as_i64().ok_or_else(|| name.to_string())? as i32)
}

/// 18 соседей без углов в порядке `BlockPos.betweenClosed`: x быстрее всего, затем y, затем z.
fn non_corner_neighbours() -> Vec<Pos> {
    let mut out = Vec::with_capacity(18);
    for z in -1..=1 {
        for y in -1..=1 {
            for x in -1..=1 {
                if (x == 0 || y == 0 || z == 0) && (x, y, z) != (0, 0, 0) {
                    out.push((x, y, z));
                }
            }
        }
    }
    out
}

/// `Util.shuffle`.
fn shuffle<T>(list: &mut [T], random: &mut FRandom) {
    for i in (2..=list.len()).rev() {
        let swap_to = random.next_int_bounded(i as i32) as usize;
        list.swap(i - 1, swap_to);
    }
}

fn add(a: Pos, b: Pos) -> Pos {
    (a.0 + b.0, a.1 + b.1, a.2 + b.2)
}

fn dist_sq(a: Pos, b: Pos) -> f64 {
    let (dx, dy, dz) = ((a.0 - b.0) as f64, (a.1 - b.1) as f64, (a.2 - b.2) as f64);
    dx * dx + dy * dy + dz * dz
}

/// Поведение блока при распространении (`SculkBehaviour`).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Behaviour {
    /// `SculkBehaviour.DEFAULT`: блок без собственного поведения.
    Default,
    Sculk,
    Vein,
}

/// Курсор заряда (`SculkSpreader.ChargeCursor`).
#[derive(Debug, Clone)]
struct Cursor {
    pos: Pos,
    charge: i32,
    update_delay: i32,
    decay_delay: i32,
    /// Грани как набор по порядку `Direction.values()` (`None` — ещё не задан).
    facings: Option<u8>,
}

/// Параметры и блоки распространителя мира (`createWorldGenSpreader`).
#[derive(Debug)]
struct Spreader {
    vein: MultifaceGrowth,
    vein_block: u32,
    sculk_block: u32,
    sensor: StateId,
    shrieker: StateId,
    water_block: u32,
    sensor_block: u32,
    shrieker_block: u32,
    replaceable_world_gen: Arc<Vec<bool>>,
    replaceable: Arc<Vec<bool>>,
}

const GROWTH_SPAWN_COST: i32 = 50;
const NO_GROWTH_RADIUS: i32 = 1;
const CHARGE_DECAY_RATE: i32 = 5;
const ADDITIONAL_DECAY_RATE: i32 = 10;

fn mask_faces(mask: u8) -> impl Iterator<Item = Pos> {
    DIRECTIONS
        .into_iter()
        .enumerate()
        .filter(move |(i, _)| mask & (1 << i) != 0)
        .map(|(_, d)| d)
}

impl Spreader {
    fn new(data: &BlockData) -> Result<Self> {
        let block = |n: &str| {
            data.reg
                .block_index(n)
                .ok_or_else(|| format!("нет блока {n}"))
        };
        Ok(Self {
            vein: MultifaceGrowth::sculk_vein(data)?,
            vein_block: block("minecraft:sculk_vein")?,
            sculk_block: block("minecraft:sculk")?,
            sensor: data.state("minecraft:sculk_sensor")?,
            shrieker: data.state("minecraft:sculk_shrieker")?,
            water_block: block("minecraft:water")?,
            sensor_block: block("minecraft:sculk_sensor")?,
            shrieker_block: block("minecraft:sculk_shrieker")?,
            replaceable_world_gen: data.tag("minecraft:sculk_replaceable_world_gen")?,
            replaceable: data.tag("minecraft:sculk_replaceable")?,
        })
    }

    fn behaviour(&self, level: &FeatureLevel, state: StateId) -> Behaviour {
        let b = level.data.reg.block_index_of(state);
        if b == self.sculk_block {
            Behaviour::Sculk
        } else if b == self.vein_block {
            Behaviour::Vein
        } else {
            Behaviour::Default
        }
    }

    fn has_face(level: &FeatureLevel, state: StateId, d: Pos) -> bool {
        MultifaceGrowth::has_face(level, state, d)
    }

    /// `MultifaceBlock.availableFaces`: у не-жилы пусто.
    fn available_faces(&self, level: &FeatureLevel, state: StateId) -> u8 {
        if level.data.reg.block_index_of(state) != self.vein_block {
            return 0;
        }
        let mut mask = 0;
        for (i, d) in DIRECTIONS.into_iter().enumerate() {
            if Self::has_face(level, state, d) {
                mask |= 1 << i;
            }
        }
        mask
    }

    fn is_water_source(level: &FeatureLevel, state: StateId) -> bool {
        level.data.has(state, flag::WATER) && level.data.has(state, flag::SOURCE)
    }

    /// `SculkVeinBlock.regrow`.
    fn regrow(&self, level: &mut FeatureLevel, pos: Pos, existing: StateId, faces: u8) -> bool {
        let reg = level.data.reg.clone();
        let mut state = self.vein.default_state();
        let mut any = false;
        for face in mask_faces(faces) {
            if vine_acceptable(level, add(pos, face), face) {
                state = reg.with_property(state, face_name(face), "true").unwrap();
                any = true;
            }
        }
        if !any {
            return false;
        }
        if level.data.has(existing, flag::FLUID) {
            state = reg.with_property(state, "waterlogged", "true").unwrap();
        }
        level.set(pos.0, pos.1, pos.2, state);
        true
    }

    /// `SculkBehaviour.attemptSpreadVein`.
    fn attempt_spread_vein(
        &self,
        level: &mut FeatureLevel,
        behaviour: Behaviour,
        pos: Pos,
        state: StateId,
        facings: Option<u8>,
    ) -> bool {
        let default_spread =
            |level: &mut FeatureLevel| self.vein.spread_all(level, state, pos, true, false) > 0;
        if behaviour != Behaviour::Default {
            return default_spread(level);
        }
        match facings {
            None => {
                let current = level.get(pos.0, pos.1, pos.2);
                self.vein.spread_all(level, current, pos, true, true) > 0
            }
            Some(mask) if mask != 0 => {
                if !level.data.has(state, flag::AIR) && !Self::is_water_source(level, state) {
                    false
                } else {
                    self.regrow(level, pos, state, mask)
                }
            }
            Some(_) => default_spread(level),
        }
    }

    /// `SculkVeinBlock.onDischarged`.
    fn on_discharged(
        &self,
        level: &mut FeatureLevel,
        behaviour: Behaviour,
        mut state: StateId,
        pos: Pos,
    ) {
        if behaviour != Behaviour::Vein || level.data.reg.block_index_of(state) != self.vein_block {
            return;
        }
        let reg = level.data.reg.clone();
        for d in DIRECTIONS {
            let n = level.get(pos.0 + d.0, pos.1 + d.1, pos.2 + d.2);
            if Self::has_face(level, state, d) && reg.block_index_of(n) == self.sculk_block {
                state = reg.with_property(state, face_name(d), "false").unwrap();
            }
        }
        if !DIRECTIONS.iter().any(|d| Self::has_face(level, state, *d)) {
            let fluid = level.data.has(level.get(pos.0, pos.1, pos.2), flag::FLUID);
            state = if fluid {
                level.data.state("minecraft:water").unwrap()
            } else {
                level.data.air
            };
        }
        level.set(pos.0, pos.1, pos.2, state);
    }

    /// `SculkVeinBlock.hasSubstrateAccess`.
    fn has_substrate_access(&self, level: &FeatureLevel, state: StateId, pos: Pos) -> bool {
        if level.data.reg.block_index_of(state) != self.vein_block {
            return false;
        }
        DIRECTIONS.into_iter().any(|d| {
            Self::has_face(level, state, d) && {
                let n = level.get(pos.0 + d.0, pos.1 + d.1, pos.2 + d.2);
                self.replaceable[n as usize]
            }
        })
    }

    /// `SculkVeinBlock.attemptPlaceSculk`.
    fn attempt_place_sculk(
        &self,
        level: &mut FeatureLevel,
        random: &mut FRandom,
        pos: Pos,
    ) -> bool {
        let state = level.get(pos.0, pos.1, pos.2);
        let mut dirs = DIRECTIONS;
        shuffle(&mut dirs, random);
        for support in dirs {
            if !Self::has_face(level, state, support) {
                continue;
            }
            let support_pos = add(pos, support);
            let support_state = level.get(support_pos.0, support_pos.1, support_pos.2);
            if !self.replaceable_world_gen[support_state as usize] {
                continue;
            }
            let sculk = level.data.state("minecraft:sculk").unwrap();
            level.set(support_pos.0, support_pos.1, support_pos.2, sculk);
            self.vein.spread_all(level, sculk, support_pos, true, false);
            let skip = (-support.0, -support.1, -support.2);
            for d in DIRECTIONS {
                if d != skip {
                    let vein_pos = add(support_pos, d);
                    let s = level.get(vein_pos.0, vein_pos.1, vein_pos.2);
                    if level.data.reg.block_index_of(s) == self.vein_block {
                        self.on_discharged(level, Behaviour::Vein, s, vein_pos);
                    }
                }
            }
            return true;
        }
        false
    }

    /// `SculkBlock.canPlaceGrowth`.
    fn can_place_growth(&self, level: &FeatureLevel, pos: Pos) -> bool {
        let above = level.get(pos.0, pos.1 + 1, pos.2);
        let water_block = level.data.reg.block_index_of(above) == self.water_block;
        if !(level.data.has(above, flag::AIR) || water_block && Self::is_water_source(level, above))
        {
            return false;
        }
        let mut count = 0;
        for y in pos.1..=pos.1 + 2 {
            for z in pos.2 - 4..=pos.2 + 4 {
                for x in pos.0 - 4..=pos.0 + 4 {
                    let b = level.data.reg.block_index_of(level.get(x, y, z));
                    if b == self.sensor_block || b == self.shrieker_block {
                        count += 1;
                    }
                }
            }
        }
        count <= 2
    }

    /// `SculkBlock.getRandomGrowthState` (генерация мира: `can_summon` включён).
    fn random_growth_state(&self, level: &FeatureLevel, random: &mut FRandom, pos: Pos) -> StateId {
        let reg = &level.data.reg;
        let state = if random.next_int_bounded(11) == 0 {
            reg.with_property(self.shrieker, "can_summon", "true")
                .unwrap()
        } else {
            self.sensor
        };
        if level.data.has(level.get(pos.0, pos.1, pos.2), flag::FLUID) {
            reg.with_property(state, "waterlogged", "true").unwrap()
        } else {
            state
        }
    }

    /// `attemptUseCharge` для заданного поведения.
    fn attempt_use_charge(
        &self,
        level: &mut FeatureLevel,
        random: &mut FRandom,
        behaviour: Behaviour,
        cursor: &Cursor,
        origin: Pos,
        spread_veins: bool,
    ) -> i32 {
        match behaviour {
            Behaviour::Default => {
                if cursor.decay_delay > 0 {
                    cursor.charge
                } else {
                    0
                }
            }
            Behaviour::Vein => {
                if spread_veins && self.attempt_place_sculk(level, random, cursor.pos) {
                    cursor.charge - 1
                } else if random.next_int_bounded(CHARGE_DECAY_RATE) == 0 {
                    (cursor.charge as f32 * 0.5f32).floor() as i32
                } else {
                    cursor.charge
                }
            }
            Behaviour::Sculk => {
                let charge = cursor.charge;
                if charge != 0 && random.next_int_bounded(CHARGE_DECAY_RATE) == 0 {
                    let pos = cursor.pos;
                    let close_to_catalyst =
                        dist_sq(pos, origin) < f64::from(NO_GROWTH_RADIUS * NO_GROWTH_RADIUS);
                    if !close_to_catalyst && self.can_place_growth(level, pos) {
                        if random.next_int_bounded(GROWTH_SPAWN_COST) < charge {
                            let growth = (pos.0, pos.1 + 1, pos.2);
                            let state = self.random_growth_state(level, random, growth);
                            level.set(growth.0, growth.1, growth.2, state);
                        }
                        (charge - GROWTH_SPAWN_COST).max(0)
                    } else if random.next_int_bounded(ADDITIONAL_DECAY_RATE) != 0 {
                        charge
                    } else if close_to_catalyst {
                        charge - 1
                    } else {
                        charge - decay_penalty(pos, origin, charge)
                    }
                } else {
                    charge
                }
            }
        }
    }

    /// `ChargeCursor.isMovementUnobstructed`.
    fn movement_unobstructed(&self, level: &FeatureLevel, from: Pos, to: Pos) -> bool {
        let manhattan = (from.0 - to.0).abs() + (from.1 - to.1).abs() + (from.2 - to.2).abs();
        if manhattan == 1 {
            return true;
        }
        let delta = (to.0 - from.0, to.1 - from.1, to.2 - from.2);
        let dir_x = (if delta.0 < 0 { -1 } else { 1 }, 0, 0);
        let dir_y = (0, if delta.1 < 0 { -1 } else { 1 }, 0);
        let dir_z = (0, 0, if delta.2 < 0 { -1 } else { 1 });
        let unobstructed = |d: Pos| {
            let test = add(from, d);
            let opposite = (-d.0, -d.1, -d.2);
            !level.data.has(
                level.get(test.0, test.1, test.2),
                flag::sturdy_face(opposite),
            )
        };
        if delta.0 == 0 {
            unobstructed(dir_y) || unobstructed(dir_z)
        } else if delta.1 == 0 {
            unobstructed(dir_x) || unobstructed(dir_z)
        } else {
            unobstructed(dir_x) || unobstructed(dir_y)
        }
    }

    /// `ChargeCursor.getValidMovementPos`.
    fn valid_movement_pos(
        &self,
        level: &FeatureLevel,
        random: &mut FRandom,
        pos: Pos,
    ) -> Option<Pos> {
        let mut offsets = non_corner_neighbours();
        shuffle(&mut offsets, random);
        let mut sculk_pos = pos;
        for offset in offsets {
            let neighbour = add(pos, offset);
            let transferee = level.get(neighbour.0, neighbour.1, neighbour.2);
            if self.behaviour(level, transferee) != Behaviour::Default
                && self.movement_unobstructed(level, pos, neighbour)
            {
                sculk_pos = neighbour;
                if self.has_substrate_access(level, transferee, neighbour) {
                    break;
                }
            }
        }
        (sculk_pos != pos).then_some(sculk_pos)
    }

    /// `ChargeCursor.update`.
    fn update_cursor(
        &self,
        level: &mut FeatureLevel,
        random: &mut FRandom,
        cursor: &mut Cursor,
        origin: Pos,
        spread_veins: bool,
    ) {
        if cursor.charge <= 0 {
            return;
        }
        if cursor.update_delay > 0 {
            cursor.update_delay -= 1;
            return;
        }
        let mut state = level.get(cursor.pos.0, cursor.pos.1, cursor.pos.2);
        let mut behaviour = self.behaviour(level, state);
        if spread_veins
            && self.attempt_spread_vein(level, behaviour, cursor.pos, state, cursor.facings)
            && behaviour != Behaviour::Sculk
        {
            state = level.get(cursor.pos.0, cursor.pos.1, cursor.pos.2);
            behaviour = self.behaviour(level, state);
        }
        cursor.charge =
            self.attempt_use_charge(level, random, behaviour, cursor, origin, spread_veins);
        if cursor.charge <= 0 {
            self.on_discharged(level, behaviour, state, cursor.pos);
            return;
        }
        if let Some(transfer) = self.valid_movement_pos(level, random, cursor.pos) {
            self.on_discharged(level, behaviour, state, cursor.pos);
            cursor.pos = transfer;
            let horizontal = dist_sq((transfer.0, 0, transfer.2), (origin.0, 0, origin.2));
            if horizontal >= 15.0 * 15.0 {
                cursor.charge = 0;
                return;
            }
            state = level.get(transfer.0, transfer.1, transfer.2);
        }
        if self.behaviour(level, state) != Behaviour::Default {
            cursor.facings = Some(self.available_faces(level, state));
        }
        cursor.decay_delay = match behaviour {
            Behaviour::Default => (cursor.decay_delay - 1).max(0),
            _ => 1,
        };
        cursor.update_delay = 1;
    }
}

/// `SculkBlock.getDecayPenalty`.
fn decay_penalty(pos: Pos, origin: Pos, charge: i32) -> i32 {
    let distance = dist_sq(pos, origin).sqrt() as f32;
    let outer = distance - NO_GROWTH_RADIUS as f32;
    let outer_squared = outer * outer;
    let reach = 24 - NO_GROWTH_RADIUS;
    let max_reach_squared = (reach * reach) as f32;
    let factor = (outer_squared / max_reach_squared).min(1.0f32);
    ((charge as f32 * factor * 0.5f32) as i32).max(1)
}

#[derive(Debug)]
pub struct SculkPatch {
    spreader: Spreader,
    amount_per_charge: i32,
    catalyst_chance: f32,
    charge_count: i32,
    extra_rare_growths: IntProvider,
    growth_rounds: i32,
    spread_attempts: i32,
    spread_rounds: i32,
}

impl SculkPatch {
    pub fn parse(data: &BlockData, config: &Value) -> Result<Self> {
        Ok(Self {
            spreader: Spreader::new(data)?,
            amount_per_charge: int(config, "amount_per_charge")?,
            catalyst_chance: field(config, "catalyst_chance")?
                .as_f64()
                .ok_or("catalyst_chance")? as f32,
            charge_count: int(config, "charge_count")?,
            extra_rare_growths: IntProvider::parse(field(config, "extra_rare_growths")?)?,
            growth_rounds: int(config, "growth_rounds")?,
            spread_attempts: int(config, "spread_attempts")?,
            spread_rounds: int(config, "spread_rounds")?,
        })
    }

    /// `SculkPatchFeature.canSpreadFrom`.
    fn can_spread_from(spreader: &Spreader, level: &FeatureLevel, origin: Pos) -> bool {
        let start = level.get(origin.0, origin.1, origin.2);
        if spreader.behaviour(level, start) != Behaviour::Default {
            return true;
        }
        let is_air = level.data.has(start, flag::AIR);
        let water_source = level.data.reg.block_index_of(start) == spreader.water_block
            && Spreader::is_water_source(level, start);
        if !is_air && !water_source {
            return false;
        }
        DIRECTIONS.into_iter().any(|d| {
            let n = level.get(origin.0 + d.0, origin.1 + d.1, origin.2 + d.2);
            level.data.has(n, flag::FULL_COLLISION)
        })
    }

    /// `SculkPatchFeature.place`.
    pub fn place(&self, level: &mut FeatureLevel, random: &mut FRandom, origin: Pos) -> bool {
        let spreader = &self.spreader;
        if !Self::can_spread_from(spreader, level, origin) {
            return false;
        }
        let mut cursors: Vec<Cursor> = Vec::new();
        for round in 0..self.spread_rounds + self.growth_rounds {
            for _ in 0..self.charge_count {
                // `addCursors`: по тысяче зарядов на курсор, всего не более 32.
                let mut charge = self.amount_per_charge;
                while charge > 0 {
                    let current = charge.min(1000);
                    if cursors.len() < 32 {
                        cursors.push(Cursor {
                            pos: origin,
                            charge: current,
                            update_delay: 0,
                            decay_delay: 1,
                            facings: None,
                        });
                    }
                    charge -= current;
                }
            }
            let spread_veins = round < self.spread_rounds;
            for _ in 0..self.spread_attempts {
                let mut processed = Vec::with_capacity(cursors.len());
                for mut cursor in std::mem::take(&mut cursors) {
                    let (px, py, pz) = cursor.pos;
                    let chessboard = (px - origin.0)
                        .abs()
                        .max((py - origin.1).abs())
                        .max((pz - origin.2).abs());
                    if chessboard > 1024 {
                        continue;
                    }
                    spreader.update_cursor(level, random, &mut cursor, origin, spread_veins);
                    if cursor.charge > 0 {
                        processed.push(cursor);
                    }
                }
                cursors = processed;
            }
            cursors.clear();
        }
        let below = level.get(origin.0, origin.1 - 1, origin.2);
        if random.next_float() <= self.catalyst_chance
            && level.data.has(below, flag::FULL_COLLISION)
        {
            let catalyst = level.data.state("minecraft:sculk_catalyst").unwrap();
            level.set(origin.0, origin.1, origin.2, catalyst);
        }
        let extra = self.extra_rare_growths.sample(random);
        for _ in 0..extra {
            let candidate = (
                origin.0 + random.next_int_bounded(5) - 2,
                origin.1,
                origin.2 + random.next_int_bounded(5) - 2,
            );
            let at = level.get(candidate.0, candidate.1, candidate.2);
            let under = level.get(candidate.0, candidate.1 - 1, candidate.2);
            if level.data.has(at, flag::AIR) && level.data.has(under, flag::STURDY_UP) {
                let shrieker = level
                    .data
                    .reg
                    .with_property(spreader.shrieker, "can_summon", "true")
                    .unwrap();
                level.set(candidate.0, candidate.1, candidate.2, shrieker);
            }
        }
        true
    }
}
