//! Значения, зависящие от времени суток: таймлайна дня ванили, выгруженная оракулом в
//! `derived/day_cycle.txt`.

use crate::data::Result;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Daytime {
    /// `getSkyDarken` без погоды.
    pub sky_darken: u8,
    /// Атрибут `creaking_active`.
    pub creaking_active: bool,
    /// Атрибут `eyeblossom_open`.
    pub eyeblossom_open: bool,
    /// Атрибут `turtle_egg_hatch_chance`.
    pub turtle_egg_hatch_chance: f32,
}

pub struct DayCycle {
    /// Тик суток, с которого действуют значения; первая запись с нуля.
    changes: Vec<(i64, Daytime)>,
}

impl DayCycle {
    /// Строки `тик затемнение сердца глазоцвет шанс`.
    pub fn parse(text: &str) -> Result<Self> {
        let bad = |line: &str| format!("day_cycle: {line}");
        let mut changes = Vec::new();
        for line in text.lines() {
            let f: Vec<&str> = line.split_whitespace().collect();
            let [tick, darken, creaking, blossom, chance] = f[..] else {
                return Err(bad(line));
            };
            let value = Daytime {
                sky_darken: darken.parse().map_err(|_| bad(line))?,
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
