//! Кораллы тёплого океана: `coral_tree`, `coral_claw`, `coral_mushroom`.

use std::sync::Arc;

use super::FRandom;
use super::level::FeatureLevel;
use super::loader::Loader;
use crate::blocks::StateId;
use crate::data::Result;
use crate::random::Random;

type Pos = (i32, i32, i32);

/// Горизонтальные направления в порядке `Direction.Plane.HORIZONTAL`.
const HORIZONTAL: [Pos; 4] = [(0, 0, -1), (1, 0, 0), (0, 0, 1), (-1, 0, 0)];
const UP: Pos = (0, 1, 0);

#[derive(Debug, Clone, Copy)]
pub enum CoralKind {
    Tree,
    Claw,
    Mushroom,
}

#[derive(Debug)]
pub struct Coral {
    kind: CoralKind,
    /// Состояния по умолчанию блоков тегов в порядке тега.
    coral_blocks: Vec<StateId>,
    corals: Vec<StateId>,
    wall_corals: Vec<StateId>,
    corals_table: Arc<Vec<bool>>,
    water: u32,
    sea_pickle: StateId,
}

/// Тасование Фишера — Йетса с конца (`Util.shuffle`).
fn shuffle<T>(list: &mut [T], random: &mut FRandom) {
    for i in (2..=list.len()).rev() {
        let swap_to = random.next_int_bounded(i as i32) as usize;
        list.swap(i - 1, swap_to);
    }
}

fn add(a: Pos, b: Pos) -> Pos {
    (a.0 + b.0, a.1 + b.1, a.2 + b.2)
}

fn neg(a: Pos) -> Pos {
    (-a.0, -a.1, -a.2)
}

fn clockwise(d: Pos) -> Pos {
    let i = HORIZONTAL.iter().position(|h| *h == d).unwrap();
    HORIZONTAL[(i + 1) % 4]
}

fn counter_clockwise(d: Pos) -> Pos {
    let i = HORIZONTAL.iter().position(|h| *h == d).unwrap();
    HORIZONTAL[(i + 3) % 4]
}

fn facing_name(d: Pos) -> &'static str {
    match d {
        (0, 0, -1) => "north",
        (1, 0, 0) => "east",
        (0, 0, 1) => "south",
        _ => "west",
    }
}

impl Coral {
    pub fn parse(loader: &Loader, kind: CoralKind) -> Result<Self> {
        let data = loader.blocks;
        let states = |tag: &str| -> Result<Vec<StateId>> {
            loader
                .data
                .block_tag_ordered(tag)?
                .iter()
                .map(|b| {
                    data.reg
                        .default_state(b)
                        .ok_or_else(|| format!("неизвестный блок {b}"))
                })
                .collect()
        };
        Ok(Self {
            kind,
            coral_blocks: states("minecraft:coral_blocks")?,
            corals: states("minecraft:corals")?,
            wall_corals: states("minecraft:wall_corals")?,
            corals_table: data.tag("minecraft:corals")?,
            water: data
                .reg
                .block_index("minecraft:water")
                .ok_or("нет блока water")?,
            sea_pickle: data.state("minecraft:sea_pickle")?,
        })
    }

    /// `CoralFeature.place`: случайный коралловый блок из тега и вид постройки.
    pub fn place(&self, level: &mut FeatureLevel, random: &mut FRandom, origin: Pos) -> bool {
        if self.coral_blocks.is_empty() {
            return false;
        }
        let state =
            self.coral_blocks[random.next_int_bounded(self.coral_blocks.len() as i32) as usize];
        match self.kind {
            CoralKind::Tree => self.tree(level, random, origin, state),
            CoralKind::Claw => self.claw(level, random, origin, state),
            CoralKind::Mushroom => self.mushroom(level, random, origin, state),
        }
    }

    fn is_water(&self, level: &FeatureLevel, p: Pos) -> bool {
        level.data.reg.block_index_of(level.get(p.0, p.1, p.2)) == self.water
    }

    /// `CoralFeature.placeCoralBlock`.
    fn place_coral_block(
        &self,
        level: &mut FeatureLevel,
        random: &mut FRandom,
        pos: Pos,
        state: StateId,
    ) -> bool {
        let above = add(pos, UP);
        let target = level.get(pos.0, pos.1, pos.2);
        if !((self.is_water(level, pos) || self.corals_table[target as usize])
            && self.is_water(level, above))
        {
            return false;
        }
        level.set(pos.0, pos.1, pos.2, state);
        if random.next_float() < 0.25 {
            if !self.corals.is_empty() {
                let coral = self.corals[random.next_int_bounded(self.corals.len() as i32) as usize];
                level.set(above.0, above.1, above.2, coral);
            }
        } else if random.next_float() < 0.05 {
            let pickles = (random.next_int_bounded(4) + 1).to_string();
            let reg = &level.data.reg;
            let pickle = reg
                .with_property(self.sea_pickle, "pickles", &pickles)
                .unwrap();
            level.set(above.0, above.1, above.2, pickle);
        }
        for direction in HORIZONTAL {
            if random.next_float() < 0.2 {
                let relative = add(pos, direction);
                if self.is_water(level, relative) && !self.wall_corals.is_empty() {
                    let coral = self.wall_corals
                        [random.next_int_bounded(self.wall_corals.len() as i32) as usize];
                    let reg = &level.data.reg;
                    let fan = reg
                        .with_property(coral, "facing", facing_name(direction))
                        .unwrap_or(coral);
                    level.set(relative.0, relative.1, relative.2, fan);
                }
            }
        }
        true
    }

    /// `CoralTreeFeature.placeFeature`.
    fn tree(
        &self,
        level: &mut FeatureLevel,
        random: &mut FRandom,
        origin: Pos,
        state: StateId,
    ) -> bool {
        let mut pos = origin;
        let trunk_height = random.next_int_bounded(3) + 1;
        for _ in 0..trunk_height {
            if !self.place_coral_block(level, random, pos, state) {
                return true;
            }
            pos = add(pos, UP);
        }
        let top = pos;
        let branches = random.next_int_bounded(3) + 2;
        let mut directions = HORIZONTAL;
        shuffle(&mut directions, random);
        for &branch_direction in &directions[..branches as usize] {
            pos = add(top, branch_direction);
            let branch_height = random.next_int_bounded(5) + 2;
            let mut segment_length = 0;
            let mut j = 0;
            while j < branch_height && self.place_coral_block(level, random, pos, state) {
                segment_length += 1;
                pos = add(pos, UP);
                if j == 0 || segment_length >= 2 && random.next_float() < 0.25 {
                    pos = add(pos, branch_direction);
                    segment_length = 0;
                }
                j += 1;
            }
        }
        true
    }

    /// `CoralClawFeature.placeFeature`.
    fn claw(
        &self,
        level: &mut FeatureLevel,
        random: &mut FRandom,
        origin: Pos,
        state: StateId,
    ) -> bool {
        if !self.place_coral_block(level, random, origin, state) {
            return false;
        }
        let claw = HORIZONTAL[random.next_int_bounded(4) as usize];
        let branches = random.next_int_bounded(2) + 2;
        let mut possible = [claw, clockwise(claw), counter_clockwise(claw)];
        shuffle(&mut possible, random);
        for &branch in &possible[..branches as usize] {
            let mut pos = origin;
            let sideway_length = random.next_int_bounded(2) + 1;
            pos = add(pos, branch);
            let (segment, inway_length) = if branch == claw {
                (claw, random.next_int_bounded(3) + 2)
            } else {
                pos = add(pos, UP);
                let options = [branch, UP];
                let segment = options[random.next_int_bounded(2) as usize];
                (segment, random.next_int_bounded(3) + 3)
            };
            let mut i = 0;
            while i < sideway_length && self.place_coral_block(level, random, pos, state) {
                pos = add(pos, segment);
                i += 1;
            }
            pos = add(pos, neg(segment));
            pos = add(pos, UP);
            for _ in 0..inway_length {
                pos = add(pos, claw);
                if !self.place_coral_block(level, random, pos, state) {
                    break;
                }
                if random.next_float() < 0.25 {
                    pos = add(pos, UP);
                }
            }
        }
        true
    }

    /// `CoralMushroomFeature.placeFeature`.
    fn mushroom(
        &self,
        level: &mut FeatureLevel,
        random: &mut FRandom,
        origin: Pos,
        state: StateId,
    ) -> bool {
        let height = random.next_int_bounded(3) + 3;
        let width = random.next_int_bounded(3) + 3;
        let length = random.next_int_bounded(3) + 3;
        let sink = random.next_int_bounded(3) + 1;
        for x in 0..=width {
            for y in 0..=height {
                for z in 0..=length {
                    let pos = (x + origin.0, y + origin.1 - sink, z + origin.2);
                    if (x != 0 && x != width || y != 0 && y != height)
                        && (z != 0 && z != length || y != 0 && y != height)
                        && (x != 0 && x != width || z != 0 && z != length)
                        && (x == 0 || x == width || y == 0 || y == height || z == 0 || z == length)
                        && random.next_float() >= 0.1
                    {
                        self.place_coral_block(level, random, pos, state);
                    }
                }
            }
        }
        true
    }
}
