//! Климат биома: `Biome.getTemperature`, `shouldFreeze`, `shouldSnow`.

use std::collections::HashMap;

use serde_json::Value;

use super::level::{BlockView, FeatureLevel, flag};
use super::placement::PlaceShared;
use super::survival;
use crate::data::{DataDir, Result};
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
    !warm_enough_to_rain(shared, c, pos, level.sea_level)
        && !level.is_outside_build_height(pos.1)
        && freezable(level, pos, check_neighbors)
}

/// Замерзнет ли вода в клетке, если там достаточно холодно и темно: источник, а с
/// `check_neighbors` еще и не окруженный водой со всех четырех сторон.
pub fn freezable(view: &impl BlockView, pos: (i32, i32, i32), check_neighbors: bool) -> bool {
    let data = view.data();
    let state = view.get(pos.0, pos.1, pos.2);
    let source = data.has(state, flag::WATER) && data.has(state, flag::SOURCE);
    if !source || data.reg.block_index_of(state) != data.water_block() {
        return false;
    }
    let water_at = |x: i32, z: i32| data.has(view.get(x, pos.1, z), flag::WATER);
    !check_neighbors
        || !(water_at(pos.0 - 1, pos.2)
            && water_at(pos.0 + 1, pos.2)
            && water_at(pos.0, pos.2 - 1)
            && water_at(pos.0, pos.2 + 1))
}

/// `Biome.shouldSnow`.
pub fn should_snow(
    shared: &PlaceShared,
    c: &Climate,
    level: &mut FeatureLevel,
    pos: (i32, i32, i32),
) -> bool {
    c.precipitation
        && !warm_enough_to_rain(shared, c, pos, level.sea_level)
        && !level.is_outside_build_height(pos.1)
        && snowable(level, pos)
}

/// Ляжет ли снег в клетку: воздух или снег, которому есть на чем держаться.
pub fn snowable(view: &impl BlockView, pos: (i32, i32, i32)) -> bool {
    let data = view.data();
    let state = view.get(pos.0, pos.1, pos.2);
    let Some(snow) = data.reg.default_state("minecraft:snow") else {
        return false;
    };
    let is_snow = data.reg.block_index_of(state) == data.reg.block_index_of(snow);
    (data.has(state, flag::AIR) || is_snow)
        && survival::can_survive(view, snow, pos.0, pos.1, pos.2)
}

/// Что падает с неба (`Biome.Precipitation`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Precipitation {
    None,
    Rain,
    Snow,
}

/// Климат всех биомов по именам без пространства: для осадков в готовом мире.
pub struct BiomeClimates {
    noise: ClimateNoise,
    info: PerlinSimplexNoise,
    biomes: HashMap<String, Climate>,
}

impl BiomeClimates {
    pub fn load(data: &DataDir) -> Result<Self> {
        let dir = data.root().join("data/minecraft/worldgen/biome");
        let fail = |e: std::io::Error| format!("{}: {e}", dir.display());
        let mut biomes = HashMap::new();
        for entry in std::fs::read_dir(&dir).map_err(fail)? {
            let path = entry.map_err(fail)?.path();
            let Some(name) = path.file_stem().and_then(|n| n.to_str()) else {
                continue;
            };
            let json = data.worldgen("biome", name)?;
            biomes.insert(name.to_string(), Climate::parse(&json)?);
        }
        Ok(Self {
            noise: ClimateNoise::new(),
            info: PerlinSimplexNoise::new(&mut LegacyRandom::new(2345), &[0]),
            biomes,
        })
    }

    /// `Biome.warmEnoughToRain`; неизвестный биом считается теплым.
    pub fn warm_enough_to_rain(&self, biome: &str, pos: (i32, i32, i32), sea: i32) -> bool {
        self.biomes
            .get(biome)
            .is_none_or(|c| temperature(&self.noise, &self.info, c, pos, sea) >= 0.15f32)
    }

    /// `Biome.getPrecipitationAt`.
    pub fn precipitation(&self, biome: &str, pos: (i32, i32, i32), sea: i32) -> Precipitation {
        if !self.biomes.get(biome).is_some_and(|c| c.precipitation) {
            Precipitation::None
        } else if self.warm_enough_to_rain(biome, pos, sea) {
            Precipitation::Rain
        } else {
            Precipitation::Snow
        }
    }
}
