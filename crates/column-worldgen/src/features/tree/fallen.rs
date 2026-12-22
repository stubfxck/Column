//! Фича `fallen_tree`: пень и упавшее бревно.

use serde_json::Value;

use super::decorator::{Lists, TreeDecorator};
use super::{Deco, Tables, random_horizontal};
use crate::data::Result;
use crate::features::FRandom;
use crate::features::jset::{Pos, PosSet};
use crate::features::level::{FeatureLevel, flag};
use crate::features::loader::Loader;
use crate::features::placement::PlaceShared;
use crate::features::providers::IntProvider;
use crate::features::state_provider::StateProvider;
use crate::random::Random;

#[derive(Debug)]
pub struct FallenTree {
    trunk_provider: StateProvider,
    log_length: IntProvider,
    stump_decorators: Vec<TreeDecorator>,
    log_decorators: Vec<TreeDecorator>,
    tables: Tables,
}

fn field<'a>(v: &'a Value, name: &str) -> Result<&'a Value> {
    v.get(name).ok_or_else(|| format!("нет поля {name}"))
}

fn decorators(loader: &Loader, v: &Value, name: &str) -> Result<Vec<TreeDecorator>> {
    field(v, name)?
        .as_array()
        .ok_or_else(|| format!("{name}: ожидался список"))?
        .iter()
        .map(|d| TreeDecorator::parse(loader, d))
        .collect()
}

impl FallenTree {
    pub fn parse(loader: &Loader, config: &Value) -> Result<Self> {
        Ok(Self {
            trunk_provider: StateProvider::parse(loader.blocks, field(config, "trunk_provider")?)?,
            log_length: IntProvider::parse(field(config, "log_length")?)?,
            stump_decorators: decorators(loader, config, "stump_decorators")?,
            log_decorators: decorators(loader, config, "log_decorators")?,
            tables: Tables::load(loader.blocks)?,
        })
    }

    fn valid_tree_pos(&self, level: &FeatureLevel, p: Pos) -> bool {
        let s = level.get(p.0, p.1, p.2);
        level.data.has(s, flag::AIR) || self.tables.replaceable_by_trees[s as usize]
    }

    fn over_solid_ground(&self, level: &FeatureLevel, p: Pos) -> bool {
        let below = level.get(p.0, p.1 - 1, p.2);
        level.data.has(below, flag::STURDY_UP)
    }

    fn may_place_on(&self, level: &FeatureLevel, p: Pos) -> bool {
        self.valid_tree_pos(level, p) && self.over_solid_ground(level, p)
    }

    pub fn place(
        &self,
        shared: &PlaceShared,
        level: &mut FeatureLevel,
        random: &mut FRandom,
        origin: Pos,
    ) -> bool {
        let stump = self.place_log_block(level, random, origin, None);
        self.decorate(shared, level, random, vec![stump], &self.stump_decorators);
        let dir = random_horizontal(random);
        let log_length = self.log_length.sample(random) - 2;
        let distance = 2 + random.next_int_bounded(2);
        let mut start = (
            origin.0 + dir.0 * distance,
            origin.1,
            origin.2 + dir.1 * distance,
        );
        // `setGroundHeightForFallenLogStartPos`.
        start.1 += 1;
        for _ in 0..6 {
            if self.may_place_on(level, start) {
                break;
            }
            start.1 -= 1;
        }
        if self.can_place_entire_log(level, log_length, start, dir) {
            let mut log = PosSet::new();
            let mut pos = start;
            for _ in 0..log_length {
                let p = self.place_log_block(level, random, pos, Some(dir));
                log.insert(p);
                pos = (pos.0 + dir.0, pos.1, pos.2 + dir.1);
            }
            self.decorate(shared, level, random, log.to_vec(), &self.log_decorators);
        }
        true
    }

    fn can_place_entire_log(
        &self,
        level: &FeatureLevel,
        length: i32,
        start: Pos,
        dir: (i32, i32),
    ) -> bool {
        let mut gap = 0;
        let mut pos = start;
        for _ in 0..length {
            if !self.valid_tree_pos(level, pos) {
                return false;
            }
            if !self.over_solid_ground(level, pos) {
                gap += 1;
                if gap > 2 {
                    return false;
                }
            } else {
                gap = 0;
            }
            pos = (pos.0 + dir.0, pos.1, pos.2 + dir.1);
        }
        true
    }

    fn place_log_block(
        &self,
        level: &mut FeatureLevel,
        random: &mut FRandom,
        pos: Pos,
        sideways: Option<(i32, i32)>,
    ) -> Pos {
        let mut state = self.trunk_provider.get(level, random, pos);
        if let Some(dir) = sideways {
            let axis = if dir.0 == 0 { "z" } else { "x" };
            state = level
                .data
                .reg
                .with_property(state, "axis", axis)
                .unwrap_or(state);
        }
        level.set_unmarked(pos.0, pos.1, pos.2, state);
        level.mark_above_for_post_processing(pos.0, pos.1, pos.2);
        pos
    }

    fn decorate(
        &self,
        shared: &PlaceShared,
        level: &mut FeatureLevel,
        random: &mut FRandom,
        logs: Vec<Pos>,
        decorators: &[TreeDecorator],
    ) {
        if decorators.is_empty() {
            return;
        }
        let mut set = PosSet::new();
        for p in logs {
            set.insert(p);
        }
        let mut sorted = set.to_vec();
        sorted.sort_by_key(|p| p.1);
        let lists = Lists {
            logs: sorted,
            leaves: Vec::new(),
            roots: Vec::new(),
        };
        let mut deco = Deco {
            level,
            random,
            tables: &self.tables,
            shared,
            decorations: PosSet::new(),
        };
        for d in decorators {
            d.place(&mut deco, &lists);
        }
    }
}
