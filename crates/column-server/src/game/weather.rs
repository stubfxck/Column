//! Смена погоды (`ServerLevel.advanceWeatherCycle`) и уровни дождя и грозы.

use column_protocol::clientbound::play;
use column_storage::WeatherData;
use column_worldgen::random::Random;

/// События `game_event`.
const START_RAINING: u8 = 1;
const STOP_RAINING: u8 = 2;
const RAIN_LEVEL_CHANGE: u8 = 7;
const THUNDER_LEVEL_CHANGE: u8 = 8;

/// Сколько тиков ждут и идут дождь и гроза, границы включительно.
const RAIN_DELAY: (i32, i32) = (12_000, 180_000);
const RAIN_DURATION: (i32, i32) = (12_000, 24_000);
const THUNDER_DELAY: (i32, i32) = (12_000, 180_000);
const THUNDER_DURATION: (i32, i32) = (3_600, 15_600);

/// На сколько за тик меняются уровни.
const FADE: f32 = 0.01;

pub(super) struct Weather {
    pub data: WeatherData,
    rain: f32,
    thunder: f32,
}

impl Weather {
    /// Мир, сохраненный под дождем, открывается уже с полным дождем.
    pub fn new(data: WeatherData) -> Self {
        let level = |on: bool| if on { 1.0 } else { 0.0 };
        Self {
            data,
            rain: level(data.raining),
            thunder: level(data.raining && data.thundering),
        }
    }

    /// `getRainLevel` и `getThunderLevel`: гроза без дождя не видна.
    pub fn levels(&self) -> (f32, f32) {
        (self.rain, self.thunder * self.rain)
    }

    pub fn raining(&self) -> bool {
        f64::from(self.rain) > 0.2
    }

    /// `resetWeatherCycle`: ночь проспали, дождь и гроза кончаются, уровни спадают постепенно.
    pub fn reset(&mut self) {
        (self.data.rain_time, self.data.raining) = (0, false);
        (self.data.thunder_time, self.data.thundering) = (0, false);
    }

    /// Один тик погоды; возвращает пакеты для всех игроков.
    /// `running` это правило `advance_weather`: без него счетчики стоят, а уровни доезжают.
    pub fn advance(&mut self, random: &mut impl Random, running: bool) -> Vec<Vec<u8>> {
        let was_raining = self.raining();
        let data = &mut self.data;
        if !running {
        } else if data.clear_weather_time > 0 {
            // ясная погода по команде: дождь и гроза кончаются на следующем тике после нее
            data.clear_weather_time -= 1;
            data.thunder_time = i32::from(!data.thundering);
            data.rain_time = i32::from(!data.raining);
            data.thundering = false;
            data.raining = false;
        } else {
            let mut turn = |time: &mut i32, on: &mut bool, lasts, waits| {
                if *time > 0 {
                    *time -= 1;
                    if *time == 0 {
                        *on = !*on;
                    }
                } else {
                    let (from, to): (i32, i32) = if *on { lasts } else { waits };
                    *time = from + random.next_int_bounded(to - from + 1);
                }
            };
            turn(
                &mut data.thunder_time,
                &mut data.thundering,
                THUNDER_DURATION,
                THUNDER_DELAY,
            );
            turn(
                &mut data.rain_time,
                &mut data.raining,
                RAIN_DURATION,
                RAIN_DELAY,
            );
        }

        let before = (self.rain, self.thunder);
        let fade = |level: f32, on: bool| {
            let next = if on { level + FADE } else { level - FADE };
            next.clamp(0.0, 1.0)
        };
        self.thunder = fade(self.thunder, self.data.thundering);
        self.rain = fade(self.rain, self.data.raining);

        let mut packets = Vec::new();
        if before.0 != self.rain {
            packets.push(play::game_event(RAIN_LEVEL_CHANGE, self.rain));
        }
        if before.1 != self.thunder {
            packets.push(play::game_event(THUNDER_LEVEL_CHANGE, self.thunder));
        }
        if was_raining != self.raining() {
            let event = if was_raining {
                STOP_RAINING
            } else {
                START_RAINING
            };
            packets.push(play::game_event(event, 0.0));
            packets.push(play::game_event(RAIN_LEVEL_CHANGE, self.rain));
            packets.push(play::game_event(THUNDER_LEVEL_CHANGE, self.thunder));
        }
        packets
    }

    /// Что сказать вошедшему игроку.
    pub fn greeting(&self) -> Vec<Vec<u8>> {
        if !self.raining() {
            return Vec::new();
        }
        let (rain, thunder) = self.levels();
        vec![
            play::game_event(START_RAINING, 0.0),
            play::game_event(RAIN_LEVEL_CHANGE, rain),
            play::game_event(THUNDER_LEVEL_CHANGE, thunder),
        ]
    }
}

#[cfg(test)]
mod tests {
    use column_worldgen::random::LegacyRandom;

    use super::*;

    #[test]
    fn rain_fades_in_and_out() {
        let mut weather = Weather::new(WeatherData {
            rain_time: 1,
            thunder_time: 100_000,
            ..WeatherData::default()
        });
        let mut random = LegacyRandom::new(1);
        let start = play::game_event(START_RAINING, 0.0);
        let started = (1..=100)
            .find(|_| weather.advance(&mut random, true).contains(&start))
            .unwrap();
        // уровень растет на 0,01 за тик; двадцать таких шагов во float дают чуть больше 0,2
        assert_eq!(started, 20);
        assert!(weather.data.raining && weather.data.rain_time >= 12_000 - 100);
        for _ in 0..200 {
            weather.advance(&mut random, true);
        }
        assert_eq!(weather.levels(), (1.0, 0.0));
        // вошедшему под дождь говорят о нем и об уровнях
        assert_eq!(weather.greeting().len(), 3);

        weather.data.clear_weather_time = 100;
        let stop = play::game_event(STOP_RAINING, 0.0);
        let stopped = (1..=100)
            .find(|_| weather.advance(&mut random, true).contains(&stop))
            .unwrap();
        // вниз от единицы те же шаги проходят порог на тик позже
        assert_eq!(stopped, 81);
        assert!(!weather.data.raining);
        assert!(weather.greeting().is_empty());
    }
}
