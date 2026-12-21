//! Климат биома: `Biome.getTemperature`, `shouldFreeze`, `shouldSnow`.

use serde_json::Value;

use super::level::{FeatureLevel, flag};
use super::placement::PlaceShared;
use super::survival;
use crate::data::Result;
use crate::random::LegacyRandom;
use crate::simplex::PerlinSimplexNoise;

/// Параметры биома, нужные для температуры и осадков.
#[derive(Debug, Clone, Copy)]
pub struct Climate {
    temperature: f32,
    precipitation: bool,
    frozen: bool,
}

impl Climate {
    pub fn parse(biome: &Value) -> Result<Self> {
        Ok(Self {
            temperature: biome
                .get("temperature")
                .and_then(Value::as_f64)
                .ok_or("биом без temperature")? as f32,
            precipitation: biome
                .get("has_precipitation")
                .and_then(Value::as_bool)
                .ok_or("биом без has_precipitation")?,
            frozen: match biome.get("temperature_modifier").and_then(Value::as_str) {
                None | Some("none") => false,
                Some("frozen") => true,
                Some(other) => return Err(format!("temperature_modifier {other}")),
            },
        })
    }
}

impl Climate {
    /// `Biome.coldEnoughToSnow`.
    pub fn cold_enough_to_snow(
        &self,
        noise: &ClimateNoise,
        biome_info: &PerlinSimplexNoise,
        pos: (i32, i32, i32),
        sea: i32,
    ) -> bool {
        temperature(noise, biome_info, self, pos, sea) < 0.15f32
    }
}

/// Шумы температуры (`TEMPERATURE_NOISE`, `FROZEN_TEMPERATURE_NOISE`).
pub struct ClimateNoise {
    temperature: PerlinSimplexNoise,
    frozen: PerlinSimplexNoise,
}

impl ClimateNoise {
    pub fn new() -> Self {
        Self {
            temperature: PerlinSimplexNoise::new(&mut LegacyRandom::new(1234), &[0]),
            frozen: PerlinSimplexNoise::new(&mut LegacyRandom::new(3456), &[-2, -1, 0]),
        }
    }
}

impl Default for ClimateNoise {
    fn default() -> Self {
        Self::new()
    }
}

/// `Biome.getHeightAdjustedTemperature` (кэш ванили лишь запоминает результат).
fn temperature(
    noise: &ClimateNoise,
    biome_info: &PerlinSimplexNoise,
    c: &Climate,
    (x, y, z): (i32, i32, i32),
    sea: i32,
) -> f32 {
    let mut t = c.temperature;
    if c.frozen {
        let large = noise.frozen.value(x as f64 * 0.05, z as f64 * 0.05, false) * 7.0;
        let edge = biome_info.value(x as f64 * 0.2, z as f64 * 0.2, false);
        if large + edge < 0.3 {
            let small = biome_info.value(x as f64 * 0.09, z as f64 * 0.09, false);
            if small < 0.8 {
                t = 0.2f32;
            }
        }
    }
    let snow_level = sea + 17;
    if y > snow_level {
        let v = (noise.temperature.value(
            (x as f32 / 8.0f32) as f64,
            (z as f32 / 8.0f32) as f64,
            false,
        ) * 8.0) as f32;
        t - (v + y as f32 - snow_level as f32) * 0.05f32 / 40.0f32
    } else {
        t
    }
}

fn warm_enough_to_rain(shared: &PlaceShared, c: &Climate, pos: (i32, i32, i32), sea: i32) -> bool {
    temperature(&shared.climate_noise, &shared.biome_info, c, pos, sea) >= 0.15f32
}

/// `Biome.shouldFreeze(level, pos, checkNeighbors)`; свет блоков на стадии FEATURES равен нулю.
pub fn should_freeze(
    shared: &PlaceShared,
    c: &Climate,
    level: &FeatureLevel,
    pos: (i32, i32, i32),
    check_neighbors: bool,
) -> bool {
    if warm_enough_to_rain(shared, c, pos, level.sea_level) {
        return false;
    }
    if level.is_outside_build_height(pos.1) {
        return false;
    }
    let state = level.get(pos.0, pos.1, pos.2);
    let is_water_source = level.data.has(state, flag::WATER) && level.data.has(state, flag::SOURCE);
    if is_water_source && level.data.reg.block_index_of(state) == level.data.water_block() {
        if !check_neighbors {
            return true;
        }
        let water_at = |x: i32, z: i32| level.data.has(level.get(x, pos.1, z), flag::WATER);
        let surrounded = water_at(pos.0 - 1, pos.2)
            && water_at(pos.0 + 1, pos.2)
            && water_at(pos.0, pos.2 - 1)
            && water_at(pos.0, pos.2 + 1);
        if !surrounded {
            return true;
        }
    }
    false
}

/// `Biome.shouldSnow`.
pub fn should_snow(
    shared: &PlaceShared,
    c: &Climate,
    level: &mut FeatureLevel,
    pos: (i32, i32, i32),
) -> bool {
    if !c.precipitation || warm_enough_to_rain(shared, c, pos, level.sea_level) {
        return false;
    }
    if level.is_outside_build_height(pos.1) {
        return false;
    }
    let state = level.get(pos.0, pos.1, pos.2);
    let reg = &level.data.reg;
    let snow = reg.default_state("minecraft:snow").unwrap();
    let is_snow = reg.block_index_of(state) == reg.block_index_of(snow);
    (level.data.has(state, flag::AIR) || is_snow)
        && survival::can_survive(level, snow, pos.0, pos.1, pos.2)
}
