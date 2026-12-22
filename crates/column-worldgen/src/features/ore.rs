//! Руды: `ore` (жилы-эллипсоиды) и `scattered_ore` (россыпь у точки).

use std::sync::Arc;

use serde_json::Value;

use super::FRandom;
use super::level::{BlockData, FeatureLevel, flag};
use super::predicate::RuleTest;
use crate::blocks::StateId;
use crate::data::Result;
use crate::jmath::{floor, lerp, mth_sin};
use crate::random::Random;

#[derive(Debug, Clone)]
pub struct OreConfig {
    targets: Vec<(RuleTest, StateId)>,
    size: i32,
    discard_chance_on_air_exposure: f32,
}

impl OreConfig {
    pub fn parse(data: &BlockData, config: &Value) -> Result<Self> {
        let targets = config
            .get("targets")
            .and_then(Value::as_array)
            .ok_or("ore: нет targets")?
            .iter()
            .map(|t| {
                let rule = RuleTest::parse(data, t.get("target").ok_or("нет target")?)?;
                let state = data.state_json(t.get("state").ok_or("нет state")?)?;
                Ok((rule, state))
            })
            .collect::<Result<Vec<_>>>()?;
        Ok(Self {
            targets,
            size: config
                .get("size")
                .and_then(Value::as_i64)
                .ok_or("ore: нет size")? as i32,
            discard_chance_on_air_exposure: config
                .get("discard_chance_on_air_exposure")
                .and_then(Value::as_f64)
                .unwrap_or(0.0) as f32,
        })
    }
}

fn should_skip_air_check(random: &mut FRandom, chance: f32) -> bool {
    if chance <= 0.0 {
        true
    } else if chance >= 1.0 {
        false
    } else {
        random.next_float() >= chance
    }
}

fn adjacent_to_air(level: &FeatureLevel, x: i32, y: i32, z: i32) -> bool {
    // Порядок `Direction.values()`: вниз, вверх, север, юг, запад, восток.
    const DIRS: [(i32, i32, i32); 6] = [
        (0, -1, 0),
        (0, 1, 0),
        (0, 0, -1),
        (0, 0, 1),
        (-1, 0, 0),
        (1, 0, 0),
    ];
    DIRS.iter().any(|d| {
        level
            .data
            .has(level.get(x + d.0, y + d.1, z + d.2), flag::AIR)
    })
}

fn can_place_ore(
    level: &FeatureLevel,
    random: &mut FRandom,
    config: &OreConfig,
    rule: &RuleTest,
    state_at: StateId,
    (x, y, z): (i32, i32, i32),
) -> bool {
    if !rule.test(state_at, random) {
        return false;
    }
    should_skip_air_check(random, config.discard_chance_on_air_exposure)
        || !adjacent_to_air(level, x, y, z)
}

pub fn place_ore(
    level: &mut FeatureLevel,
    random: &mut FRandom,
    config: &OreConfig,
    origin: (i32, i32, i32),
) -> bool {
    let dir = random.next_float() * std::f32::consts::PI;
    let spread_xy = config.size as f32 / 8.0;
    let max_radius = ((config.size as f32 / 16.0 * 2.0 + 1.0) / 2.0).ceil() as i32;
    let (ox, oy, oz) = origin;
    let sin = (dir as f64).sin();
    let cos = (dir as f64).cos();
    let x0 = ox as f64 + sin * spread_xy as f64;
    let x1 = ox as f64 - sin * spread_xy as f64;
    let z0 = oz as f64 + cos * spread_xy as f64;
    let z1 = oz as f64 - cos * spread_xy as f64;
    let y0 = (oy + random.next_int_bounded(3) - 2) as f64;
    let y1 = (oy + random.next_int_bounded(3) - 2) as f64;
    let spread_ceil = spread_xy.ceil() as i32;
    let x_start = ox - spread_ceil - max_radius;
    let y_start = oy - 2 - max_radius;
    let z_start = oz - spread_ceil - max_radius;
    let size_xz = 2 * (spread_ceil + max_radius);
    let size_y = 2 * (2 + max_radius);
    for xp in x_start..=x_start + size_xz {
        for zp in z_start..=z_start + size_xz {
            if y_start <= level.height(super::level::Heightmap::OceanFloorWg, xp, zp) {
                return do_place(
                    level,
                    random,
                    config,
                    (x0, x1, z0, z1, y0, y1),
                    (x_start, y_start, z_start),
                    size_xz,
                    size_y,
                );
            }
        }
    }
    false
}

#[allow(clippy::too_many_arguments)]
fn do_place(
    level: &mut FeatureLevel,
    random: &mut FRandom,
    config: &OreConfig,
    (x0, x1, z0, z1, y0, y1): (f64, f64, f64, f64, f64, f64),
    (x_start, y_start, z_start): (i32, i32, i32),
    size_xz: i32,
    size_y: i32,
) -> bool {
    let mut placed = 0;
    let mut tested = vec![false; (size_xz * size_y * size_xz) as usize];
    let size = config.size as usize;
    let mut data = vec![0f64; size * 4];
    for i in 0..size {
        let step = i as f32 / config.size as f32;
        let xx = lerp(step as f64, x0, x1);
        let yy = lerp(step as f64, y0, y1);
        let zz = lerp(step as f64, z0, z1);
        let ss = random.next_double() * config.size as f64 / 16.0;
        let r = ((mth_sin((std::f32::consts::PI * step) as f64) + 1.0) as f64 * ss + 1.0) / 2.0;
        data[i * 4] = xx;
        data[i * 4 + 1] = yy;
        data[i * 4 + 2] = zz;
        data[i * 4 + 3] = r;
    }
    for i1 in 0..size.saturating_sub(1) {
        if data[i1 * 4 + 3] > 0.0 {
            for i2 in i1 + 1..size {
                if data[i2 * 4 + 3] > 0.0 {
                    let dx = data[i1 * 4] - data[i2 * 4];
                    let dy = data[i1 * 4 + 1] - data[i2 * 4 + 1];
                    let dz = data[i1 * 4 + 2] - data[i2 * 4 + 2];
                    let dr = data[i1 * 4 + 3] - data[i2 * 4 + 3];
                    if dr * dr > dx * dx + dy * dy + dz * dz {
                        if dr > 0.0 {
                            data[i2 * 4 + 3] = -1.0;
                        } else {
                            data[i1 * 4 + 3] = -1.0;
                        }
                    }
                }
            }
        }
    }
    for i in 0..size {
        let r = data[i * 4 + 3];
        if r < 0.0 {
            continue;
        }
        let (xx, yy, zz) = (data[i * 4], data[i * 4 + 1], data[i * 4 + 2]);
        let x_min = floor(xx - r).max(x_start);
        let y_min = floor(yy - r).max(y_start);
        let z_min = floor(zz - r).max(z_start);
        let x_max = floor(xx + r).max(x_min);
        let y_max = floor(yy + r).max(y_min);
        let z_max = floor(zz + r).max(z_min);
        for x in x_min..=x_max {
            let xd = (x as f64 + 0.5 - xx) / r;
            if xd * xd >= 1.0 {
                continue;
            }
            for y in y_min..=y_max {
                let yd = (y as f64 + 0.5 - yy) / r;
                if xd * xd + yd * yd >= 1.0 {
                    continue;
                }
                for z in z_min..=z_max {
                    let zd = (z as f64 + 0.5 - zz) / r;
                    if xd * xd + yd * yd + zd * zd < 1.0 && !level.is_outside_build_height(y) {
                        let idx = (x - x_start)
                            + (y - y_start) * size_xz
                            + (z - z_start) * size_xz * size_y;
                        if !tested[idx as usize] {
                            tested[idx as usize] = true;
                            if level.can_write(x, z) {
                                let state = level.get(x, y, z);
                                for (rule, target) in &config.targets {
                                    if can_place_ore(level, random, config, rule, state, (x, y, z))
                                    {
                                        level.set_raw(x, y, z, *target);
                                        placed += 1;
                                        break;
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    placed > 0
}

pub fn place_scattered_ore(
    level: &mut FeatureLevel,
    random: &mut FRandom,
    config: &OreConfig,
    (ox, oy, oz): (i32, i32, i32),
) -> bool {
    let tries = random.next_int_bounded(config.size + 1);
    for i in 0..tries {
        let max = i.min(7);
        let axis = |random: &mut FRandom| -> i32 {
            let d = (random.next_float() - random.next_float()) * max as f32;
            java_round(d)
        };
        let xd = axis(random);
        let yd = axis(random);
        let zd = axis(random);
        let (x, y, z) = (ox + xd, oy + yd, oz + zd);
        let state = level.get(x, y, z);
        for (rule, target) in &config.targets {
            if can_place_ore(level, random, config, rule, state, (x, y, z)) {
                level.set_unmarked(x, y, z, *target);
                break;
            }
        }
    }
    true
}

/// `Math.round(float)`: `floor(x + 0.5)`.
fn java_round(x: f32) -> i32 {
    (x as f64 + 0.5).floor() as i32
}

pub type SharedOre = Arc<OreConfig>;
