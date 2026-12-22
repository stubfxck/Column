//! `geode`: аметистовая жеода (слои оболочки по сумме обратных расстояний до точек).

use std::sync::Arc;

use serde_json::Value;

use super::FRandom;
use super::level::{BlockData, BlockView, FeatureLevel, flag};
use super::providers::IntProvider;
use super::state_provider::StateProvider;
use super::survival::{DIRECTIONS, face_name};
use crate::blocks::StateId;
use crate::data::Result;
use crate::fluid::Fluid;
use crate::noise::NormalNoise;
use crate::random::{LegacyRandom, Random, WorldgenRandom};

type Pos = (i32, i32, i32);

fn field<'a>(v: &'a Value, name: &str) -> Result<&'a Value> {
    v.get(name).ok_or_else(|| format!("нет поля {name}"))
}

fn double_or(v: &Value, name: &str, default: f64) -> Result<f64> {
    match v.get(name) {
        Some(x) => x.as_f64().ok_or_else(|| name.to_string()),
        None => Ok(default),
    }
}

fn int_or(v: &Value, name: &str, default: i32) -> Result<i32> {
    match v.get(name) {
        Some(x) => Ok(x.as_i64().ok_or_else(|| name.to_string())? as i32),
        None => Ok(default),
    }
}

fn provider_or(v: &Value, name: &str, default: (i32, i32)) -> Result<IntProvider> {
    match v.get(name) {
        Some(x) => IntProvider::parse(x),
        None => Ok(IntProvider::Uniform(default.0, default.1)),
    }
}

#[derive(Debug)]
pub struct Geode {
    filling: StateProvider,
    inner_layer: StateProvider,
    alternate_inner_layer: StateProvider,
    middle_layer: StateProvider,
    outer_layer: StateProvider,
    inner_placements: Vec<StateId>,
    cannot_replace: Arc<Vec<bool>>,
    invalid_blocks: Arc<Vec<bool>>,
    layers: [f64; 4],
    generate_crack_chance: f64,
    base_crack_size: f64,
    crack_point_offset: i32,
    use_potential_placements_chance: f64,
    use_alternate_layer0_chance: f64,
    placements_require_layer0_alternate: bool,
    outer_wall_distance: IntProvider,
    distribution_points: IntProvider,
    point_offset: IntProvider,
    min_gen_offset: i32,
    max_gen_offset: i32,
    noise_multiplier: f64,
    invalid_blocks_threshold: i32,
    water: u32,
}

impl Geode {
    pub fn parse(data: &BlockData, config: &Value) -> Result<Self> {
        let blocks = field(config, "blocks")?;
        let provider = |name: &str| StateProvider::parse(data, field(blocks, name)?);
        let layers = config.get("layers").cloned().unwrap_or(Value::Null);
        let crack = config.get("crack").cloned().unwrap_or(Value::Null);
        let tag = |name: &str| -> Result<Arc<Vec<bool>>> {
            data.tag(
                field(blocks, name)?
                    .as_str()
                    .ok_or_else(|| name.to_string())?,
            )
        };
        let inner_placements = field(blocks, "inner_placements")?
            .as_array()
            .ok_or("inner_placements")?
            .iter()
            .map(|s| data.state_json(s))
            .collect::<Result<Vec<_>>>()?;
        Ok(Self {
            filling: provider("filling_provider")?,
            inner_layer: provider("inner_layer_provider")?,
            alternate_inner_layer: provider("alternate_inner_layer_provider")?,
            middle_layer: provider("middle_layer_provider")?,
            outer_layer: provider("outer_layer_provider")?,
            inner_placements,
            cannot_replace: tag("cannot_replace")?,
            invalid_blocks: tag("invalid_blocks")?,
            layers: [
                double_or(&layers, "filling", 1.7)?,
                double_or(&layers, "inner_layer", 2.2)?,
                double_or(&layers, "middle_layer", 3.2)?,
                double_or(&layers, "outer_layer", 4.2)?,
            ],
            generate_crack_chance: double_or(&crack, "generate_crack_chance", 1.0)?,
            base_crack_size: double_or(&crack, "base_crack_size", 2.0)?,
            crack_point_offset: int_or(&crack, "crack_point_offset", 2)?,
            use_potential_placements_chance: double_or(
                config,
                "use_potential_placements_chance",
                0.35,
            )?,
            use_alternate_layer0_chance: double_or(config, "use_alternate_layer0_chance", 0.0)?,
            placements_require_layer0_alternate: config
                .get("placements_require_layer0_alternate")
                .and_then(Value::as_bool)
                .unwrap_or(true),
            outer_wall_distance: provider_or(config, "outer_wall_distance", (4, 5))?,
            distribution_points: provider_or(config, "distribution_points", (3, 4))?,
            point_offset: provider_or(config, "point_offset", (1, 2))?,
            min_gen_offset: int_or(config, "min_gen_offset", -16)?,
            max_gen_offset: int_or(config, "max_gen_offset", 16)?,
            noise_multiplier: double_or(config, "noise_multiplier", 0.05)?,
            invalid_blocks_threshold: int_or(config, "invalid_blocks_threshold", 0)?,
            water: data.reg.block_index("minecraft:water").ok_or("water")?,
        })
    }

    fn safe_set(&self, level: &mut FeatureLevel, p: Pos, state: StateId) {
        if !self.cannot_replace[level.get(p.0, p.1, p.2) as usize] {
            level.set(p.0, p.1, p.2, state);
        }
    }

    pub fn place(&self, level: &mut FeatureLevel, random: &mut FRandom, origin: Pos) -> bool {
        let num_points = self.distribution_points.sample(random);
        let mut noise_random = WorldgenRandom::new(LegacyRandom::new(level.seed));
        let noise = NormalNoise::create(&mut noise_random, -4, &[1.0]);
        let crack_size_adjustment = num_points as f64 / self.outer_wall_distance.max_value() as f64;
        let [filling, inner, middle, outer] = self.layers;
        let inner_air = 1.0 / filling.sqrt();
        let innermost_block_layer = 1.0 / (inner + crack_size_adjustment).sqrt();
        let inner_crust = 1.0 / (middle + crack_size_adjustment).sqrt();
        let outer_crust = 1.0 / (outer + crack_size_adjustment).sqrt();
        let crack_size = 1.0
            / (self.base_crack_size
                + random.next_double() / 2.0
                + if num_points > 3 {
                    crack_size_adjustment
                } else {
                    0.0
                })
            .sqrt();
        let should_generate_crack = (random.next_float() as f64) < self.generate_crack_chance;
        let mut invalid = 0;
        let mut points: Vec<(Pos, i32)> = Vec::new();
        for _ in 0..num_points {
            let x = self.outer_wall_distance.sample(random);
            let y = self.outer_wall_distance.sample(random);
            let z = self.outer_wall_distance.sample(random);
            let pos = (origin.0 + x, origin.1 + y, origin.2 + z);
            let state = level.get(pos.0, pos.1, pos.2);
            if level.data.has(state, flag::AIR) || self.invalid_blocks[state as usize] {
                invalid += 1;
                if invalid > self.invalid_blocks_threshold {
                    return false;
                }
            }
            points.push((pos, self.point_offset.sample(random)));
        }
        let mut crack_points: Vec<Pos> = Vec::new();
        if should_generate_crack {
            let index = random.next_int_bounded(4);
            let off = num_points * 2 + 1;
            let (ox, oz) = match index {
                0 => (off, 0),
                1 => (0, off),
                2 => (off, off),
                _ => (0, 0),
            };
            for dy in [7, 5, 1] {
                crack_points.push((origin.0 + ox, origin.1 + dy, origin.2 + oz));
            }
        }
        let mut potential: Vec<Pos> = Vec::new();
        let (lo, hi) = (self.min_gen_offset, self.max_gen_offset);
        for z in origin.2 + lo..=origin.2 + hi {
            for y in origin.1 + lo..=origin.1 + hi {
                for x in origin.0 + lo..=origin.0 + hi {
                    let noise_offset =
                        noise.get_value(x as f64, y as f64, z as f64) * self.noise_multiplier;
                    let mut dist_shell = 0.0;
                    let mut dist_crack = 0.0;
                    let dsq = |p: Pos| -> f64 {
                        let (dx, dy, dz) = ((x - p.0) as f64, (y - p.1) as f64, (z - p.2) as f64);
                        dx * dx + dy * dy + dz * dz
                    };
                    for (p, off) in &points {
                        dist_shell += 1.0 / (dsq(*p) + *off as f64).sqrt() + noise_offset;
                    }
                    for p in &crack_points {
                        dist_crack +=
                            1.0 / (dsq(*p) + self.crack_point_offset as f64).sqrt() + noise_offset;
                    }
                    if dist_shell < outer_crust {
                        continue;
                    }
                    let pos = (x, y, z);
                    if should_generate_crack && dist_crack >= crack_size && dist_shell < inner_air {
                        let air = level.data.state("minecraft:air").unwrap();
                        self.safe_set(level, pos, air);
                        // жидкости рядом с трещиной получают тик и вытекают в нее
                        for d in DIRECTIONS {
                            let n = (x + d.0, y + d.1, z + d.2);
                            if let Some(f) = Fluid::of(level.data, level.get(n.0, n.1, n.2)) {
                                BlockView::schedule_fluid_tick(level, n.0, n.1, n.2, f.kind(), 0);
                            }
                        }
                    } else if dist_shell >= inner_air {
                        let s = self.filling.get(level, random, pos);
                        self.safe_set(level, pos, s);
                    } else if dist_shell >= innermost_block_layer {
                        let alternate =
                            (random.next_float() as f64) < self.use_alternate_layer0_chance;
                        let s = if alternate {
                            self.alternate_inner_layer.get(level, random, pos)
                        } else {
                            self.inner_layer.get(level, random, pos)
                        };
                        self.safe_set(level, pos, s);
                        if (!self.placements_require_layer0_alternate || alternate)
                            && (random.next_float() as f64) < self.use_potential_placements_chance
                        {
                            potential.push(pos);
                        }
                    } else if dist_shell >= inner_crust {
                        let s = self.middle_layer.get(level, random, pos);
                        self.safe_set(level, pos, s);
                    } else if dist_shell >= outer_crust {
                        let s = self.outer_layer.get(level, random, pos);
                        self.safe_set(level, pos, s);
                    }
                }
            }
        }
        for crystal in potential {
            let n = self.inner_placements.len() as i32;
            let mut state = self.inner_placements[random.next_int_bounded(n) as usize];
            for d in DIRECTIONS {
                let reg = &level.data.reg;
                if let Some(s) = reg.with_property(state, "facing", face_name(d)) {
                    state = s;
                }
                let place = (crystal.0 + d.0, crystal.1 + d.1, crystal.2 + d.2);
                let there = level.get(place.0, place.1, place.2);
                let source = level.data.has(there, flag::SOURCE);
                if let Some(s) = level.data.reg.with_property(
                    state,
                    "waterlogged",
                    if source { "true" } else { "false" },
                ) {
                    state = s;
                }
                let grows = level.data.has(there, flag::AIR)
                    || (level.data.reg.block_index_of(there) == self.water
                        && level.data.has(there, flag::FLUID_FULL));
                if grows {
                    self.safe_set(level, place, state);
                    break;
                }
            }
        }
        true
    }
}
