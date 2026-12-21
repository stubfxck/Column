//! `root_system`: дерево на корнях (азалия, сера) со столбом земли под ним.

use std::sync::Arc;

use serde_json::Value;

use super::FRandom;
use super::level::{BlockData, FeatureLevel, Heightmap, flag};
use super::loader::Loader;
use super::placement::{PlaceShared, PlacedFeature};
use super::predicate::{BlockPredicate, block_table};
use super::simple::check_supported;
use super::state_provider::StateProvider;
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

#[derive(Debug)]
pub struct RootSystem {
    feature: Arc<PlacedFeature>,
    required_vertical_space: i32,
    level_test_distance: i32,
    max_level_deviation: i32,
    root_radius: i32,
    root_replaceable: Arc<Vec<bool>>,
    root_state: StateProvider,
    root_attempts: i32,
    root_column_max_height: i32,
    hanging_radius: i32,
    hanging_vertical_span: i32,
    hanging_state: StateProvider,
    hanging_attempts: i32,
    allowed_water: i32,
    allowed_position: BlockPredicate,
}

impl RootSystem {
    pub fn parse(loader: &Loader, config: &Value) -> Result<Self> {
        let data = loader.blocks;
        let hanging_state =
            StateProvider::parse(data, field(config, "hanging_root_state_provider")?)?;
        check_supported(data, &hanging_state)?;
        Ok(Self {
            feature: loader.placed(field(config, "feature")?)?,
            required_vertical_space: int(config, "required_vertical_space_for_tree")?,
            level_test_distance: int(config, "level_test_distance")?,
            max_level_deviation: int(config, "max_level_deviation")?,
            root_radius: int(config, "root_radius")?,
            root_replaceable: block_table(data, field(config, "root_replaceable")?)?,
            root_state: StateProvider::parse(data, field(config, "root_state_provider")?)?,
            root_attempts: int(config, "root_placement_attempts")?,
            root_column_max_height: int(config, "root_column_max_height")?,
            hanging_radius: int(config, "hanging_root_radius")?,
            hanging_vertical_span: int(config, "hanging_roots_vertical_span")?,
            hanging_state,
            hanging_attempts: int(config, "hanging_root_placement_attempts")?,
            allowed_water: int(config, "allowed_vertical_water_for_tree")?,
            allowed_position: BlockPredicate::parse(data, field(config, "allowed_tree_position")?)?,
        })
    }

    /// `RootSystemFeature.place`.
    pub fn place(
        &self,
        shared: &PlaceShared,
        level: &mut FeatureLevel,
        random: &mut FRandom,
        origin: Pos,
    ) -> bool {
        if !level.is_air(origin.0, origin.1, origin.2) {
            return false;
        }
        if let Some(working) = self.place_dirt_and_tree(shared, level, random, origin) {
            self.place_roots(level, random, working);
        }
        true
    }

    /// `isAllowedTreeSpace`: воздух или (в пределах допуска) вода.
    fn allowed_space(&self, data: &BlockData, state: StateId, above_origin: i32) -> bool {
        let f = data.flags(state);
        if f & flag::AIR != 0 {
            return true;
        }
        above_origin + 1 <= self.allowed_water && f & flag::WATER != 0
    }

    /// `spaceForTree`.
    fn space_for_tree(&self, level: &FeatureLevel, pos: Pos) -> bool {
        let data = level.data;
        for i in 1..=self.required_vertical_space {
            let state = level.get(pos.0, pos.1 + i, pos.2);
            if !self.allowed_space(data, state, i) {
                return false;
            }
        }
        if self.level_test_distance > 0 {
            // `Direction.from2DDataValue(0..4)`: юг, запад, север, восток.
            for (dx, dz) in [(0, 1), (-1, 0), (0, -1), (1, 0)] {
                let corner = (
                    pos.0 + dx * self.level_test_distance,
                    pos.2 + dz * self.level_test_distance,
                );
                let below = level.get(corner.0, pos.1 - self.max_level_deviation, corner.1);
                let above = level.get(corner.0, pos.1 + self.max_level_deviation, corner.1);
                if data.has(below, flag::AIR) || !data.has(above, flag::AIR) {
                    return false;
                }
            }
        }
        true
    }

    /// `placeDirtAndTree`: возвращает исходную позицию, если дерево размещено.
    fn place_dirt_and_tree(
        &self,
        shared: &PlaceShared,
        level: &mut FeatureLevel,
        random: &mut FRandom,
        pos: Pos,
    ) -> Option<Pos> {
        let mut working = pos;
        for y in 0..self.root_column_max_height {
            working.1 += 1;
            if level.height(Heightmap::WorldSurface, working.0, working.2) < working.1 {
                return None;
            }
            if self
                .allowed_position
                .test(level, working.0, working.1, working.2)
                && self.space_for_tree(level, working)
            {
                let below = level.get(working.0, working.1 - 1, working.2);
                let f = level.data.flags(below);
                if f & flag::LAVA != 0 || f & flag::SOLID == 0 {
                    return None;
                }
                if self.feature.place(shared, level, random, working) {
                    self.place_dirt(level, random, pos, pos.1 + y);
                    return Some(pos);
                }
            }
        }
        None
    }

    /// `placeDirt`: столбец корневой земли от основания до высоты дерева.
    fn place_dirt(&self, level: &mut FeatureLevel, random: &mut FRandom, origin: Pos, target: i32) {
        for y in origin.1..target {
            let mut working = (origin.0, y, origin.2);
            for _ in 0..self.root_attempts {
                working.0 += random.next_int_bounded(self.root_radius)
                    - random.next_int_bounded(self.root_radius);
                working.2 += random.next_int_bounded(self.root_radius)
                    - random.next_int_bounded(self.root_radius);
                let state = level.get(working.0, working.1, working.2);
                if self.root_replaceable[state as usize] {
                    let root = self.root_state.get(level, random, working);
                    level.set(working.0, working.1, working.2, root);
                }
                working.0 = origin.0;
                working.2 = origin.2;
            }
        }
    }

    /// `placeRoots`: висячие корни под потолком вокруг дерева.
    fn place_roots(&self, level: &mut FeatureLevel, random: &mut FRandom, pos: Pos) {
        for _ in 0..self.hanging_attempts {
            let dx = random.next_int_bounded(self.hanging_radius)
                - random.next_int_bounded(self.hanging_radius);
            let dy = random.next_int_bounded(self.hanging_vertical_span)
                - random.next_int_bounded(self.hanging_vertical_span);
            let dz = random.next_int_bounded(self.hanging_radius)
                - random.next_int_bounded(self.hanging_radius);
            let working = (pos.0 + dx, pos.1 + dy, pos.2 + dz);
            if level.is_air(working.0, working.1, working.2) {
                let state = self.hanging_state.get(level, random, working);
                let above = level.get(working.0, working.1 + 1, working.2);
                if super::survival::can_survive(level, state, working.0, working.1, working.2)
                    && level.data.has(above, flag::STURDY_DOWN)
                {
                    level.set(working.0, working.1, working.2, state);
                }
            }
        }
    }
}
