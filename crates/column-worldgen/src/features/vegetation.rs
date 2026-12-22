//! `vegetation_patch` и `waterlogged_vegetation_patch`: пятно покрытия на полу или потолке пещеры.

use std::sync::Arc;

use serde_json::Value;

use super::FRandom;
use super::jset::PosSet;
use super::level::{BlockData, FeatureLevel, flag};
use super::loader::Loader;
use super::placement::{PlaceShared, PlacedFeature};
use super::predicate::block_table;
use super::providers::IntProvider;
use super::state_provider::StateProvider;
use crate::blocks::StateId;
use crate::data::Result;
use crate::random::Random;

type Pos = (i32, i32, i32);

fn field<'a>(v: &'a Value, name: &str) -> Result<&'a Value> {
    v.get(name).ok_or_else(|| format!("нет поля {name}"))
}

fn float(v: &Value, name: &str) -> Result<f32> {
    Ok(field(v, name)?
        .as_f64()
        .ok_or_else(|| format!("{name}: не число"))? as f32)
}

fn int(v: &Value, name: &str) -> Result<i32> {
    Ok(field(v, name)?
        .as_i64()
        .ok_or_else(|| format!("{name}: не число"))? as i32)
}

#[derive(Debug)]
pub struct VegetationPatch {
    waterlogged: bool,
    replaceable: Arc<Vec<bool>>,
    ground: StateProvider,
    vegetation: Arc<PlacedFeature>,
    /// Направление `CaveSurface`: у пола вниз, у потолка вверх.
    dir: i32,
    depth: IntProvider,
    extra_bottom_block_chance: f32,
    vertical_range: i32,
    vegetation_chance: f32,
    xz_radius: IntProvider,
    extra_edge_column_chance: f32,
    water: StateId,
}

impl VegetationPatch {
    pub fn parse(loader: &Loader, config: &Value, waterlogged: bool) -> Result<Self> {
        let data: &BlockData = loader.blocks;
        Ok(Self {
            waterlogged,
            replaceable: block_table(data, field(config, "replaceable")?)?,
            ground: StateProvider::parse(data, field(config, "ground_state")?)?,
            vegetation: loader.placed(field(config, "vegetation_feature")?)?,
            dir: match field(config, "surface")?.as_str() {
                Some("floor") => -1,
                Some("ceiling") => 1,
                other => return Err(format!("surface {other:?}")),
            },
            depth: IntProvider::parse(field(config, "depth")?)?,
            extra_bottom_block_chance: float(config, "extra_bottom_block_chance")?,
            vertical_range: int(config, "vertical_range")?,
            vegetation_chance: float(config, "vegetation_chance")?,
            xz_radius: IntProvider::parse(field(config, "xz_radius")?)?,
            extra_edge_column_chance: float(config, "extra_edge_column_chance")?,
            water: data.state("minecraft:water")?,
        })
    }

    pub fn place(
        &self,
        shared: &PlaceShared,
        level: &mut FeatureLevel,
        random: &mut FRandom,
        origin: Pos,
    ) -> bool {
        let x_radius = self.xz_radius.sample(random) + 1;
        let z_radius = self.xz_radius.sample(random) + 1;
        let mut surface = self.place_ground_patch(level, random, origin, x_radius, z_radius);
        if self.waterlogged {
            surface = self.waterlog(level, &surface);
        }
        for pos in surface.iter() {
            if self.vegetation_chance > 0.0 && random.next_float() < self.vegetation_chance {
                self.place_vegetation(shared, level, random, pos);
            }
        }
        !surface.is_empty()
    }

    fn place_ground_patch(
        &self,
        level: &mut FeatureLevel,
        random: &mut FRandom,
        origin: Pos,
        x_radius: i32,
        z_radius: i32,
    ) -> PosSet {
        let mut surface = PosSet::new();
        for dx in -x_radius..=x_radius {
            let is_x_edge = dx == -x_radius || dx == x_radius;
            for dz in -z_radius..=z_radius {
                let is_z_edge = dz == -z_radius || dz == z_radius;
                let is_edge = is_x_edge || is_z_edge;
                let is_corner = is_x_edge && is_z_edge;
                let edge_but_not_corner = is_edge && !is_corner;
                if is_corner {
                    continue;
                }
                if edge_but_not_corner
                    && !(self.extra_edge_column_chance != 0.0
                        && random.next_float() <= self.extra_edge_column_chance)
                {
                    continue;
                }
                let (x, mut y, z) = (origin.0 + dx, origin.1, origin.2 + dz);
                let mut offset = 0;
                while level.is_air(x, y, z) && offset < self.vertical_range {
                    y += self.dir;
                    offset += 1;
                }
                let mut offset = 0;
                while !level.is_air(x, y, z) && offset < self.vertical_range {
                    y -= self.dir;
                    offset += 1;
                }
                let below = (x, y + self.dir, z);
                let below_state = level.get(below.0, below.1, below.2);
                let sturdy = if self.dir < 0 {
                    flag::STURDY_UP
                } else {
                    flag::STURDY_DOWN
                };
                if level.is_air(x, y, z) && level.data.has(below_state, sturdy) {
                    let mut depth = self.depth.sample(random);
                    if self.extra_bottom_block_chance > 0.0
                        && random.next_float() < self.extra_bottom_block_chance
                    {
                        depth += 1;
                    }
                    if self.place_ground(level, random, below, depth) {
                        surface.insert(below);
                    }
                }
            }
        }
        surface
    }

    fn place_ground(
        &self,
        level: &mut FeatureLevel,
        random: &mut FRandom,
        mut below: Pos,
        depth: i32,
    ) -> bool {
        for i in 0..depth {
            let to_place = self.ground.get(level, random, below);
            let current = level.get(below.0, below.1, below.2);
            let reg = &level.data.reg;
            if reg.block_index_of(to_place) != reg.block_index_of(current) {
                if !self.replaceable[current as usize] {
                    return i != 0;
                }
                level.set(below.0, below.1, below.2, to_place);
                below.1 += self.dir;
            }
        }
        true
    }

    /// `WaterloggedVegetationPatchFeature.placeGroundPatch`: лужи только там, где со всех
    /// сторон (кроме верха) держится твердая грань.
    fn waterlog(&self, level: &mut FeatureLevel, surface: &PosSet) -> PosSet {
        let mut water_surface = PosSet::new();
        for p in surface.iter() {
            if !Self::exposed(level, p) {
                water_surface.insert(p);
            }
        }
        for p in water_surface.iter() {
            level.set(p.0, p.1, p.2, self.water);
        }
        water_surface
    }

    fn exposed(level: &FeatureLevel, p: Pos) -> bool {
        let checks = [
            ((0, 0, -1), flag::STURDY_SOUTH),
            ((1, 0, 0), flag::STURDY_WEST),
            ((0, 0, 1), flag::STURDY_NORTH),
            ((-1, 0, 0), flag::STURDY_EAST),
            ((0, -1, 0), flag::STURDY_UP),
        ];
        checks.iter().any(|&(d, face)| {
            let s = level.get(p.0 + d.0, p.1 + d.1, p.2 + d.2);
            !level.data.has(s, face)
        })
    }

    fn place_vegetation(
        &self,
        shared: &PlaceShared,
        level: &mut FeatureLevel,
        random: &mut FRandom,
        ground: Pos,
    ) {
        if !self.waterlogged {
            self.vegetation.place(
                shared,
                level,
                random,
                (ground.0, ground.1 - self.dir, ground.2),
            );
            return;
        }
        // Водяной вариант просит позицию на блок ниже (`placementPos.below()`) и потом
        // добавляет `relative(противоположное направление)`: результат это сама клетка воды.
        let target = (ground.0, ground.1 - 1 - self.dir, ground.2);
        if self.vegetation.place(shared, level, random, target) {
            let placed = level.get(ground.0, ground.1, ground.2);
            let reg = &level.data.reg;
            if reg.has_property(placed, "waterlogged")
                && reg.property(placed, "waterlogged") == Some("false")
            {
                let s = reg.with_property(placed, "waterlogged", "true").unwrap();
                level.set(ground.0, ground.1, ground.2, s);
            }
        }
    }
}
