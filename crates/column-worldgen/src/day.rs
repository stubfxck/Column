//! Значения, зависящие от времени суток: таймлайна дня ванили, выгруженная оракулом в
//! `derived/day_cycle.txt`.

use crate::data::Result;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Daytime {
    /// Атрибут `sky_light_level` без погоды.
    pub sky_light: f32,
    /// Атрибут `creaking_active`.
    pub creaking_active: bool,
    /// Атрибут `eyeblossom_open`.
    pub eyeblossom_open: bool,
    /// Атрибут `turtle_egg_hatch_chance`.
    pub turtle_egg_hatch_chance: f32,
}

/// Во что погода тянет небесный свет.
const WEATHER_SKY_LIGHT: f32 = 4.0;

impl Daytime {
    /// `getSkyDarken` при уровнях дождя и грозы (`WeatherAttributes`); уровень грозы уже
    /// умножен на уровень дождя, как у `getThunderLevel`.
    pub fn sky_darken(&self, rain: f32, thunder: f32) -> u8 {
        let lerp = |t: f32, from: f32, to: f32| from + t * (to - from);
        let mut light = self.sky_light;
        for (level, pull) in [(rain - thunder, 0.3125), (thunder, 0.527_343_75)] {
            if level > 0.0 {
                light = lerp(level, light, lerp(pull, light, WEATHER_SKY_LIGHT));
            }
        }
        (15.0 - light) as u8
    }
}

pub struct DayCycle {
    /// Тик суток, с которого действуют значения; первая запись с нуля.
    changes: Vec<(i64, Daytime)>,
}

impl DayCycle {
    /// Строки `тик небесный_свет сердца глазоцвет шанс`.
    pub fn parse(text: &str) -> Result<Self> {
        let bad = |line: &str| format!("day_cycle: {line}");
        let mut changes = Vec::new();
        for line in text.lines() {
            let f: Vec<&str> = line.split_whitespace().collect();
            let [tick, sky, creaking, blossom, chance] = f[..] else {
                return Err(bad(line));
            };
            let value = Daytime {
                sky_light: sky.parse().map_err(|_| bad(line))?,
                creaking_active: creaking == "1",
                eyeblossom_open: blossom == "1",
                turtle_egg_hatch_chance: chance.parse().map_err(|_| bad(line))?,
            };
            changes.push((tick.parse().map_err(|_| bad(line))?, value));
        }
        if changes.first().is_none_or(|&(tick, _)| tick != 0) {
            return Err("day_cycle: нет записи с тика 0".to_string());
        }
        Ok(Self { changes })
    }

    /// Значения в момент `day_time` по часам мира.
    pub fn at(&self, day_time: i64) -> Daytime {
        let t = day_time.rem_euclid(24_000);
        let next = self.changes.partition_point(|&(from, _)| from <= t);
        self.changes[next - 1].1
    }
}
