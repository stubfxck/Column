//! `LakeFeature`: озеро воды или лавы с барьером из камня.

use serde_json::Value;

use super::FRandom;
use super::climate;
use super::level::{BlockData, BlockView, FeatureLevel, flag};
use super::placement::PlaceShared;
use super::predicate::BlockPredicate;
use super::state_provider::StateProvider;
use crate::blocks::StateId;
use crate::data::{Result, full_id};
use crate::random::Random;

type Pos = (i32, i32, i32);

fn field<'a>(v: &'a Value, name: &str) -> Result<&'a Value> {
    v.get(name).ok_or_else(|| format!("нет поля {name}"))
}

#[derive(Debug)]
pub struct Lake {
    fluid: StateProvider,
    barrier: StateProvider,
    can_place_feature: BlockPredicate,
    can_replace_with_air_or_fluid: BlockPredicate,
    can_replace_with_barrier: BlockPredicate,
    cave_air: StateId,
    ice: StateId,
}

/// `BlockState.liquid()`: жидкие блоки (вода, лава, столб пузырей). Блоки с водой внутри сюда не входят.
fn is_liquid_block(data: &BlockData, s: StateId) -> bool {
    matches!(
        data.reg.block_of(s).kind.as_str(),
        "minecraft:liquid" | "minecraft:bubble_column"
    )
}

fn idx(x: usize, z: usize, y: usize) -> usize {
    (x * 16 + z) * 8 + y
}

impl Lake {
    pub fn parse(data: &BlockData, config: &Value) -> Result<Self> {
        let pred = |n: &str| BlockPredicate::parse(data, field(config, n)?);
        Ok(Self {
            fluid: StateProvider::parse(data, field(config, "fluid")?)?,
            barrier: StateProvider::parse(data, field(config, "barrier")?)?,
            can_place_feature: pred("can_place_feature")?,
            can_replace_with_air_or_fluid: pred("can_replace_with_air_or_fluid")?,
            can_replace_with_barrier: pred("can_replace_with_barrier")?,
            cave_air: data.state("minecraft:cave_air")?,
            ice: data.state("minecraft:ice")?,
        })
    }

    /// Клетка рядом с озером, но не внутри него.
    fn edge(grid: &[bool], xx: usize, zz: usize, yy: usize) -> bool {
        !grid[idx(xx, zz, yy)]
            && (xx < 15 && grid[idx(xx + 1, zz, yy)]
                || xx > 0 && grid[idx(xx - 1, zz, yy)]
                || zz < 15 && grid[idx(xx, zz + 1, yy)]
                || zz > 0 && grid[idx(xx, zz - 1, yy)]
                || yy < 7 && grid[idx(xx, zz, yy + 1)]
                || yy > 0 && grid[idx(xx, zz, yy - 1)])
    }

    pub fn place(
        &self,
        shared: &PlaceShared,
        level: &mut FeatureLevel,
        random: &mut FRandom,
        origin: Pos,
    ) -> bool {
        if origin.1 <= level.min_y() + 4 {
            return false;
        }
        let o = (origin.0 - 8, origin.1 - 4, origin.2 - 8);
        let mut grid = vec![false; 2048];
        let spots = random.next_int_bounded(4) + 4;
        for _ in 0..spots {
            let xr = random.next_double() * 6.0 + 3.0;
            let yr = random.next_double() * 4.0 + 2.0;
            let zr = random.next_double() * 6.0 + 3.0;
            let xp = random.next_double() * (16.0 - xr - 2.0) + 1.0 + xr / 2.0;
            let yp = random.next_double() * (8.0 - yr - 4.0) + 2.0 + yr / 2.0;
            let zp = random.next_double() * (16.0 - zr - 2.0) + 1.0 + zr / 2.0;
            for xx in 1..15usize {
                for zz in 1..15usize {
                    for yy in 1..7usize {
                        let xd = (xx as f64 - xp) / (xr / 2.0);
                        let yd = (yy as f64 - yp) / (yr / 2.0);
                        let zd = (zz as f64 - zp) / (zr / 2.0);
                        if xd * xd + yd * yd + zd * zd < 1.0 {
                            grid[idx(xx, zz, yy)] = true;
                        }
                    }
                }
            }
        }
        let fluid = self.fluid.get(level, random, o);
        for xx in 0..16usize {
            for zz in 0..16usize {
                for yy in 0..8usize {
                    if !Self::edge(&grid, xx, zz, yy) {
                        continue;
                    }
                    let p = (o.0 + xx as i32, o.1 + yy as i32, o.2 + zz as i32);
                    let s = level.get(p.0, p.1, p.2);
                    if yy >= 4 && is_liquid_block(level.data, s) {
                        return false;
                    }
                    if yy < 4 && !level.data.has(s, flag::SOLID) && s != fluid {
                        return false;
                    }
                    if !self.can_place_feature.test(level, p.0, p.1, p.2) {
                        return false;
                    }
                }
            }
        }
        for xx in 0..16usize {
            for zz in 0..16usize {
                for yy in 0..8usize {
                    if grid[idx(xx, zz, yy)] {
                        let p = (o.0 + xx as i32, o.1 + yy as i32, o.2 + zz as i32);
                        if self
                            .can_replace_with_air_or_fluid
                            .test(level, p.0, p.1, p.2)
                        {
                            let air = yy >= 4;
                            level.set(p.0, p.1, p.2, if air { self.cave_air } else { fluid });
                            if air {
                                let block = level.data.reg.block_index_of(self.cave_air);
                                BlockView::schedule_block_tick(level, p.0, p.1, p.2, block, 0);
                                level.mark_above_for_post_processing(p.0, p.1, p.2);
                            }
                        }
                    }
                }
            }
        }
        let barrier = self.barrier.get(level, random, o);
        if !level.data.has(barrier, flag::AIR) {
            for xx in 0..16usize {
                for zz in 0..16usize {
                    for yy in 0..8usize {
                        if Self::edge(&grid, xx, zz, yy)
                            && (yy < 4 || random.next_int_bounded(2) != 0)
                        {
                            let p = (o.0 + xx as i32, o.1 + yy as i32, o.2 + zz as i32);
                            let s = level.get(p.0, p.1, p.2);
                            if level.data.has(s, flag::SOLID)
                                && self.can_replace_with_barrier.test(level, p.0, p.1, p.2)
                            {
                                level.set(p.0, p.1, p.2, barrier);
                                level.mark_above_for_post_processing(p.0, p.1, p.2);
                            }
                        }
                    }
                }
            }
        }
        if level.data.has(fluid, flag::WATER) {
            for xx in 0..16 {
                for zz in 0..16 {
                    let p = (o.0 + xx, o.1 + 4, o.2 + zz);
                    let biome = level.biome(p.0, p.1, p.2).to_string();
                    let c = *shared
                        .climates
                        .get(full_id(&biome).as_str())
                        .unwrap_or_else(|| panic!("нет климата биома {biome}"));
                    if climate::should_freeze(shared, &c, level, p, false)
                        && self
                            .can_replace_with_air_or_fluid
                            .test(level, p.0, p.1, p.2)
                    {
                        level.set(p.0, p.1, p.2, self.ice);
                    }
                }
            }
        }
        true
    }
}
