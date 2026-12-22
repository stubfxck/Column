//! Где начинать искать точку появления: `Climate.findSpawnPosition` по целям `spawn_target`
//! из настроек шума.

use std::f64::consts::TAU;

use serde_json::Value;

use crate::biome_source::ClimateSampler;
use crate::climate::{Parameter, ParameterPoint, TargetPoint};
use crate::data::Result;

/// Квадрат 2048: климат в столько раз весомее удаленности от начала координат.
const CLIMATE_WEIGHT: i64 = 2048 * 2048;

/// Разбирает `spawn_target`: каждый параметр это число или отрезок из двух чисел.
pub fn targets(settings: &Value) -> Result<Vec<ParameterPoint>> {
    let list = settings["spawn_target"]
        .as_array()
        .ok_or("нет spawn_target")?;
    list.iter()
        .map(|point| {
            let range = |name: &str| -> Result<Parameter> {
                let value = &point[name];
                let ends = match value.as_array() {
                    Some(pair) => pair.iter().map(Value::as_f64).collect(),
                    None => vec![value.as_f64(), value.as_f64()],
                };
                match ends[..] {
                    [Some(min), Some(max)] => Ok(Parameter::span(min as f32, max as f32)),
                    _ => Err(format!("spawn_target: {name}")),
                }
            };
            Ok(ParameterPoint::new(
                range("temperature")?,
                range("humidity")?,
                range("continentalness")?,
                range("erosion")?,
                range("depth")?,
                range("weirdness")?,
                point["offset"].as_f64().ok_or("spawn_target: offset")? as f32,
            ))
        })
        .collect()
}

/// Блоковые `x` и `z` лучшего по климату места не слишком далеко от начала координат: грубый
/// обход по спирали, затем тонкий вокруг найденного.
pub fn find(targets: &[ParameterPoint], sampler: &ClimateSampler) -> (i32, i32) {
    if targets.is_empty() {
        return (0, 0);
    }
    let fitness = |x: i32, z: i32| {
        let at = TargetPoint {
            depth: 0,
            ..sampler.sample(x >> 2, 0, z >> 2)
        };
        let climate = targets.iter().map(|t| t.fitness(&at)).min().unwrap_or(0);
        let away = i64::from(x).pow(2) + i64::from(z).pow(2);
        climate.wrapping_mul(CLIMATE_WEIGHT).wrapping_add(away)
    };
    let mut best = (fitness(0, 0), (0, 0));
    for (limit, step) in [(2048.0_f32, 512.0_f32), (512.0, 32.0)] {
        let (from_x, from_z) = best.1;
        let (mut angle, mut radius) = (0.0_f32, step);
        while radius <= limit {
            let x = from_x + (f64::from(angle).sin() * f64::from(radius)) as i32;
            let z = from_z + (f64::from(angle).cos() * f64::from(radius)) as i32;
            let found = fitness(x, z);
            if found < best.0 {
                best = (found, (x, z));
            }
            angle += step / radius;
            if f64::from(angle) > TAU {
                angle = 0.0;
                radius += step;
            }
        }
    }
    best.1
}
