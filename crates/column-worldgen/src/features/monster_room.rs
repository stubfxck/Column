//! `MonsterRoomFeature`: подземная комната с сундуками и спавнером.

use std::sync::Arc;

use super::FRandom;
use super::level::{BlockData, FeatureLevel, flag};
use crate::blocks::StateId;
use crate::data::Result;
use crate::random::Random;

type Pos = (i32, i32, i32);

#[derive(Debug)]
pub struct MonsterRoom {
    cave_air: StateId,
    cobblestone: StateId,
    mossy: StateId,
    chest: StateId,
    spawner: StateId,
    cannot_replace: Arc<Vec<bool>>,
    chest_block: u32,
    spawner_block: u32,
}

impl MonsterRoom {
    pub fn new(data: &BlockData) -> Result<Self> {
        Ok(Self {
            cave_air: data.state("minecraft:cave_air")?,
            cobblestone: data.state("minecraft:cobblestone")?,
            mossy: data.state("minecraft:mossy_cobblestone")?,
            chest: data.state("minecraft:chest")?,
            spawner: data.state("minecraft:spawner")?,
            cannot_replace: data.tag("minecraft:features_cannot_replace")?,
            chest_block: data.reg.block_index("minecraft:chest").ok_or("chest")?,
            spawner_block: data.reg.block_index("minecraft:spawner").ok_or("spawner")?,
        })
    }

    /// `Feature.safeSetBlock`: запись, только если текущий блок не из тега.
    fn safe_set(&self, level: &mut FeatureLevel, p: Pos, state: StateId) {
        let cur = level.get(p.0, p.1, p.2);
        if !self.cannot_replace[cur as usize] {
            level.set(p.0, p.1, p.2, state);
        }
    }

    fn solid(level: &FeatureLevel, p: Pos) -> bool {
        level.data.has(level.get(p.0, p.1, p.2), flag::SOLID)
    }

    /// `StructurePiece.reorient` для сундука (по умолчанию он смотрит на север).
    fn reorient(&self, level: &FeatureLevel, p: Pos) -> StateId {
        let reg = &level.data.reg;
        let horizontal = [
            ("north", (0, 0, -1)),
            ("east", (1, 0, 0)),
            ("south", (0, 0, 1)),
            ("west", (-1, 0, 0)),
        ];
        let opposite = |name: &str| match name {
            "north" => "south",
            "east" => "west",
            "south" => "north",
            _ => "east",
        };
        let clockwise = |name: &str| match name {
            "north" => "east",
            "east" => "south",
            "south" => "west",
            _ => "north",
        };
        let at = |name: &str| {
            let d = horizontal.iter().find(|(n, _)| *n == name).unwrap().1;
            level.get(p.0 + d.0, p.1 + d.1, p.2 + d.2)
        };
        let render = |s: StateId| level.data.has(s, flag::SOLID_RENDER);
        let mut solid_neighbor: Option<&str> = None;
        for (name, d) in horizontal {
            let s = level.get(p.0 + d.0, p.1 + d.1, p.2 + d.2);
            if reg.block_index_of(s) == self.chest_block {
                return self.chest;
            }
            if render(s) {
                if solid_neighbor.is_some() {
                    solid_neighbor = None;
                    break;
                }
                solid_neighbor = Some(name);
            }
        }
        let facing = |dir: &str| reg.with_property(self.chest, "facing", dir).unwrap();
        if let Some(n) = solid_neighbor {
            return facing(opposite(n));
        }
        let mut lock = "north";
        if render(at(lock)) {
            lock = opposite(lock);
        }
        if render(at(lock)) {
            lock = clockwise(lock);
        }
        if render(at(lock)) {
            lock = opposite(lock);
        }
        facing(lock)
    }

    pub fn place(&self, level: &mut FeatureLevel, random: &mut FRandom, origin: Pos) -> bool {
        let xr = random.next_int_bounded(2) + 2;
        let (min_x, max_x) = (-xr - 1, xr + 1);
        let zr = random.next_int_bounded(2) + 2;
        let (min_z, max_z) = (-zr - 1, zr + 1);
        let mut holes = 0;
        for dx in min_x..=max_x {
            for dy in -1..=4 {
                for dz in min_z..=max_z {
                    let p = (origin.0 + dx, origin.1 + dy, origin.2 + dz);
                    let solid = Self::solid(level, p);
                    if (dy == -1 || dy == 4) && !solid {
                        return false;
                    }
                    if (dx == min_x || dx == max_x || dz == min_z || dz == max_z)
                        && dy == 0
                        && level.is_air(p.0, p.1, p.2)
                        && level.is_air(p.0, p.1 + 1, p.2)
                    {
                        holes += 1;
                    }
                }
            }
        }
        if !(1..=5).contains(&holes) {
            return false;
        }
        for dx in min_x..=max_x {
            for dy in (-1..=3).rev() {
                for dz in min_z..=max_z {
                    let p = (origin.0 + dx, origin.1 + dy, origin.2 + dz);
                    let state = level.get(p.0, p.1, p.2);
                    let is_chest = level.data.reg.block_index_of(state) == self.chest_block;
                    let is_spawner = level.data.reg.block_index_of(state) == self.spawner_block;
                    if dx == min_x
                        || dy == -1
                        || dz == min_z
                        || dx == max_x
                        || dy == 4
                        || dz == max_z
                    {
                        if p.1 >= level.min_y() && !Self::solid(level, (p.0, p.1 - 1, p.2)) {
                            level.set(p.0, p.1, p.2, self.cave_air);
                        } else if level.data.has(state, flag::SOLID) && !is_chest {
                            if dy == -1 && random.next_int_bounded(4) != 0 {
                                self.safe_set(level, p, self.mossy);
                            } else {
                                self.safe_set(level, p, self.cobblestone);
                            }
                        }
                    } else if !is_chest && !is_spawner {
                        self.safe_set(level, p, self.cave_air);
                    }
                }
            }
        }
        for _ in 0..2 {
            for _ in 0..3 {
                let xc = origin.0 + random.next_int_bounded(xr * 2 + 1) - xr;
                let zc = origin.2 + random.next_int_bounded(zr * 2 + 1) - zr;
                let chest = (xc, origin.1, zc);
                if level.is_air(chest.0, chest.1, chest.2) {
                    let walls = [(0, -1), (1, 0), (0, 1), (-1, 0)]
                        .iter()
                        .filter(|(dx, dz)| Self::solid(level, (xc + dx, chest.1, zc + dz)))
                        .count();
                    if walls == 1 {
                        let state = self.reorient(level, chest);
                        self.safe_set(level, chest, state);
                        // Таблица добычи сундука берет `nextLong`, если блок-сущность создана.
                        if level.data.reg.block_index_of(level.get(xc, chest.1, zc))
                            == self.chest_block
                        {
                            random.next_long();
                        }
                        break;
                    }
                }
            }
        }
        self.safe_set(level, origin, self.spawner);
        if level
            .data
            .reg
            .block_index_of(level.get(origin.0, origin.1, origin.2))
            == self.spawner_block
        {
            const MOBS: [&str; 4] = [
                "minecraft:skeleton",
                "minecraft:zombie",
                "minecraft:zombie",
                "minecraft:spider",
            ];
            let mob = MOBS[random.next_int_bounded(4) as usize];
            level.set_spawner_mob(origin, mob);
        }
        true
    }
}
