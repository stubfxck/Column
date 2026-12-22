//! `multiface_growth`: светящийся лишайник и скалковые жилы.

use std::sync::Arc;

use serde_json::Value;

use super::FRandom;
use super::level::{BlockData, FeatureLevel, flag};
use super::predicate::block_table;
use super::survival::{DIRECTIONS, face_name, vine_acceptable};
use crate::blocks::StateId;
use crate::data::Result;
use crate::random::Random;

type Pos = (i32, i32, i32);

/// Горизонтальные направления в порядке `Direction.Plane.HORIZONTAL`.
const HORIZONTAL: [Pos; 4] = [(0, 0, -1), (1, 0, 0), (0, 0, 1), (-1, 0, 0)];

/// Тасование Фишера-Йетса с конца (`Util.shuffle`).
fn shuffle<T>(list: &mut [T], random: &mut FRandom) {
    for i in (2..=list.len()).rev() {
        let swap_to = random.next_int_bounded(i as i32) as usize;
        list.swap(i - 1, swap_to);
    }
}

#[derive(Debug)]
pub struct MultifaceGrowth {
    block: u32,
    default_state: StateId,
    sculk: bool,
    search_range: i32,
    chance_of_spreading: f32,
    valid_directions: Vec<Pos>,
    can_be_placed_on: Arc<Vec<bool>>,
    // Блоки, нужные жильному распространителю.
    sculk_blocks: [u32; 3],
    water: u32,
    fire: Arc<Vec<bool>>,
}

impl MultifaceGrowth {
    pub fn parse(data: &BlockData, config: &Value) -> Result<Self> {
        let name = config
            .get("block")
            .and_then(Value::as_str)
            .ok_or("нет block")?;
        let flag_of = |n: &str| config.get(n).and_then(Value::as_bool).unwrap_or(false);
        let block = data.reg.block_index(name).ok_or("неизвестный блок")?;
        let sculk = match name {
            "minecraft:glow_lichen" => false,
            "minecraft:sculk_vein" => true,
            other => return Err(format!("multiface_growth: блок {other}")),
        };
        let mut valid_directions = Vec::new();
        if flag_of("can_place_on_ceiling") {
            valid_directions.push((0, 1, 0));
        }
        if flag_of("can_place_on_floor") {
            valid_directions.push((0, -1, 0));
        }
        if flag_of("can_place_on_wall") {
            valid_directions.extend(HORIZONTAL);
        }
        let blk = |n: &str| {
            data.reg
                .block_index(n)
                .ok_or_else(|| format!("нет блока {n}"))
        };
        Ok(Self {
            block,
            default_state: data.state(name)?,
            sculk,
            search_range: config
                .get("search_range")
                .and_then(Value::as_i64)
                .unwrap_or(10) as i32,
            chance_of_spreading: config
                .get("chance_of_spreading")
                .and_then(Value::as_f64)
                .unwrap_or(0.5) as f32,
            valid_directions,
            can_be_placed_on: block_table(
                data,
                config
                    .get("can_be_placed_on")
                    .ok_or("нет can_be_placed_on")?,
            )?,
            sculk_blocks: [
                blk("minecraft:sculk")?,
                blk("minecraft:sculk_catalyst")?,
                blk("minecraft:moving_piston")?,
            ],
            water: blk("minecraft:water")?,
            fire: data.tag("minecraft:fire")?,
        })
    }

    pub(crate) fn default_state(&self) -> StateId {
        self.default_state
    }

    /// Жила скалка для распространителя `SculkSpreader`.
    pub(crate) fn sculk_vein(data: &BlockData) -> Result<Self> {
        let config = serde_json::json!({"block": "minecraft:sculk_vein", "can_be_placed_on": []});
        Self::parse(data, &config)
    }

    /// `isOtherBlockValidAsSource`: у жилы скалка источником годится любой блок, кроме самой жилы.
    fn other_valid_as_source(&self, level: &FeatureLevel, state: StateId) -> bool {
        self.sculk && level.data.reg.block_index_of(state) != self.block
    }

    /// `canSpreadFrom`.
    fn can_spread_from(&self, level: &FeatureLevel, state: StateId, face: Pos) -> bool {
        self.other_valid_as_source(level, state) || Self::has_face(level, state, face)
    }

    /// `MultifaceSpreader.spreadAll`; `same_space`: распространитель только в той же клетке.
    pub(crate) fn spread_all(
        &self,
        level: &mut FeatureLevel,
        state: StateId,
        pos: Pos,
        post_process: bool,
        same_space: bool,
    ) -> u32 {
        let mut count = 0;
        for face in DIRECTIONS {
            if !self.can_spread_from(level, state, face) {
                continue;
            }
            for spread in DIRECTIONS {
                if self.spread_from_face(level, state, pos, face, spread, post_process, same_space)
                {
                    count += 1;
                }
            }
        }
        count
    }

    /// `spreadFromFaceTowardDirection`: найти позицию по типам распространения и поставить грань.
    #[allow(clippy::too_many_arguments)]
    fn spread_from_face(
        &self,
        level: &mut FeatureLevel,
        state: StateId,
        pos: Pos,
        from: Pos,
        spread: Pos,
        post_process: bool,
        same_space: bool,
    ) -> bool {
        let axis = |d: Pos| (d.0 != 0, d.1 != 0);
        if axis(spread) == axis(from) {
            return false;
        }
        if !(self.other_valid_as_source(level, state)
            || Self::has_face(level, state, from) && !Self::has_face(level, state, spread))
        {
            return false;
        }
        let add = |a: Pos, b: Pos| (a.0 + b.0, a.1 + b.1, a.2 + b.2);
        let neg = |a: Pos| (-a.0, -a.1, -a.2);
        let all = [
            (pos, spread),
            (add(pos, spread), from),
            (add(add(pos, spread), from), neg(spread)),
        ];
        let count = if same_space { 1 } else { 3 };
        for &(p, face) in &all[..count] {
            let existing = level.get(p.0, p.1, p.2);
            if self.can_be_replaced(level, pos, p, face, existing)
                && self.valid_for_placement(level, existing, p, face)
            {
                let Some(new) = self.state_for_placement(level, existing, p, face) else {
                    return false;
                };
                if post_process {
                    level.mark_for_post_processing(p.0, p.1, p.2);
                }
                return level.set(p.0, p.1, p.2, new);
            }
        }
        false
    }

    fn is_air_or_water(&self, level: &FeatureLevel, p: Pos) -> bool {
        let s = level.get(p.0, p.1, p.2);
        level.data.has(s, flag::AIR) || level.data.reg.block_index_of(s) == self.water
    }

    pub(crate) fn has_face(level: &FeatureLevel, state: StateId, dir: Pos) -> bool {
        level.data.reg.property(state, face_name(dir)) == Some("true")
    }

    /// `MultifaceBlock.isValidStateForPlacement`.
    pub(crate) fn valid_for_placement(
        &self,
        level: &FeatureLevel,
        old: StateId,
        p: Pos,
        dir: Pos,
    ) -> bool {
        let same = level.data.reg.block_index_of(old) == self.block;
        if !same || !Self::has_face(level, old, dir) {
            let n = (p.0 + dir.0, p.1 + dir.1, p.2 + dir.2);
            vine_acceptable(level, n, dir)
        } else {
            false
        }
    }

    /// `MultifaceBlock.getStateForPlacement(oldState, level, pos, direction)`.
    pub(crate) fn state_for_placement(
        &self,
        level: &FeatureLevel,
        old: StateId,
        p: Pos,
        dir: Pos,
    ) -> Option<StateId> {
        if !self.valid_for_placement(level, old, p, dir) {
            return None;
        }
        let reg = &level.data.reg;
        let new = if reg.block_index_of(old) == self.block {
            old
        } else if level.data.has(old, flag::WATER) && level.data.has(old, flag::SOURCE) {
            reg.with_property(self.default_state, "waterlogged", "true")
                .unwrap()
        } else {
            self.default_state
        };
        Some(reg.with_property(new, face_name(dir), "true").unwrap())
    }

    /// `DefaultSpreaderConfig.stateCanBeReplaced` и вариант жил скалка.
    pub(crate) fn can_be_replaced(
        &self,
        level: &FeatureLevel,
        source: Pos,
        p: Pos,
        dir: Pos,
        existing: StateId,
    ) -> bool {
        let reg = &level.data.reg;
        let default = |existing: StateId| {
            level.data.has(existing, flag::AIR)
                || reg.block_index_of(existing) == self.block
                || reg.block_index_of(existing) == self.water
                    && level.data.has(existing, flag::SOURCE)
        };
        if !self.sculk {
            return default(existing);
        }
        let against = level.get(p.0 + dir.0, p.1 + dir.1, p.2 + dir.2);
        if self.sculk_blocks.contains(&reg.block_index_of(against)) {
            return false;
        }
        let dist = (source.0 - p.0).abs() + (source.1 - p.1).abs() + (source.2 - p.2).abs();
        if dist == 2 {
            let n = (source.0 - dir.0, source.1 - dir.1, source.2 - dir.2);
            let s = level.get(n.0, n.1, n.2);
            if level.data.has(s, super::level::flag::sturdy_face(dir)) {
                return false;
            }
        }
        // `fluidState.is(Fluids.WATER)`: подходит только источник воды, текущая вода не подходит.
        if level.data.has(existing, flag::FLUID)
            && !(level.data.has(existing, flag::WATER) && level.data.has(existing, flag::SOURCE))
        {
            return false;
        }
        if self.fire[existing as usize] {
            return false;
        }
        level.data.has(existing, flag::REPLACEABLE) || default(existing)
    }

    /// Распространение из грани `from` в направлении `spread` (`spreadFromFaceTowardDirection`).
    fn spread_toward(
        &self,
        level: &mut FeatureLevel,
        state: StateId,
        pos: Pos,
        from: Pos,
        spread: Pos,
    ) -> bool {
        let axis = |d: Pos| {
            if d.0 != 0 {
                0
            } else if d.1 != 0 {
                1
            } else {
                2
            }
        };
        if axis(spread) == axis(from) {
            return false;
        }
        // Источник жилы: чужой блок. Здесь источник всегда наш блок, значит нужны грань и пустота.
        if !(Self::has_face(level, state, from) && !Self::has_face(level, state, spread)) {
            return false;
        }
        let add = |a: Pos, b: Pos| (a.0 + b.0, a.1 + b.1, a.2 + b.2);
        let neg = |a: Pos| (-a.0, -a.1, -a.2);
        // SAME_POSITION, SAME_PLANE, WRAP_AROUND.
        let candidates = [
            (pos, spread),
            (add(pos, spread), from),
            (add(add(pos, spread), from), neg(spread)),
        ];
        for (p, face) in candidates {
            let existing = level.get(p.0, p.1, p.2);
            if self.can_be_replaced(level, pos, p, face, existing)
                && self.valid_for_placement(level, existing, p, face)
            {
                // `spreadToFace`: `placeBlock` с флагами 2 и пометкой для постобработки.
                return match self.state_for_placement(level, existing, p, face) {
                    Some(new) => {
                        level.mark_for_post_processing(p.0, p.1, p.2);
                        level.set(p.0, p.1, p.2, new);
                        true
                    }
                    None => false,
                };
            }
        }
        false
    }

    fn spread_random(
        &self,
        level: &mut FeatureLevel,
        random: &mut FRandom,
        state: StateId,
        pos: Pos,
        from: Pos,
    ) {
        let mut dirs = DIRECTIONS;
        shuffle(&mut dirs, random);
        for d in dirs {
            if self.spread_toward(level, state, pos, from, d) {
                return;
            }
        }
    }

    fn place_growth(
        &self,
        level: &mut FeatureLevel,
        random: &mut FRandom,
        pos: Pos,
        old: StateId,
        dirs: &[Pos],
    ) -> bool {
        for &dir in dirs {
            let n = level.get(pos.0 + dir.0, pos.1 + dir.1, pos.2 + dir.2);
            if self.can_be_placed_on[n as usize] {
                let Some(new) = self.state_for_placement(level, old, pos, dir) else {
                    return false;
                };
                level.set(pos.0, pos.1, pos.2, new);
                level.mark_for_post_processing(pos.0, pos.1, pos.2);
                if random.next_float() < self.chance_of_spreading {
                    self.spread_random(level, random, new, pos, dir);
                }
                return true;
            }
        }
        false
    }

    pub fn place(&self, level: &mut FeatureLevel, random: &mut FRandom, origin: Pos) -> bool {
        if !self.is_air_or_water(level, origin) {
            return false;
        }
        let mut dirs = self.valid_directions.clone();
        shuffle(&mut dirs, random);
        let old = level.get(origin.0, origin.1, origin.2);
        if self.place_growth(level, random, origin, old, &dirs) {
            return true;
        }
        for &search in &dirs {
            let opposite = (-search.0, -search.1, -search.2);
            let mut placement: Vec<Pos> = self
                .valid_directions
                .iter()
                .copied()
                .filter(|d| *d != opposite)
                .collect();
            shuffle(&mut placement, random);
            for _ in 0..self.search_range {
                // Ванильная особенность: позиция каждый раз сбрасывается к `origin + search`.
                let pos = (
                    origin.0 + search.0,
                    origin.1 + search.1,
                    origin.2 + search.2,
                );
                let state = level.get(pos.0, pos.1, pos.2);
                if !self.is_air_or_water(level, pos)
                    && level.data.reg.block_index_of(state) != self.block
                {
                    break;
                }
                if self.place_growth(level, random, pos, state, &placement) {
                    return true;
                }
            }
        }
        false
    }
}
