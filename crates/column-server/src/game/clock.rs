//! Часы мира (`ServerClockManager`) и расписания из `timeline`: они общие на все измерения.

use column_storage::{CLOCK_NAMES, ClockData};
use column_worldgen::data::DataDir;
use column_worldgen::fxhash::FxHashMap;
use serde_json::Value;

use crate::Result;

/// Расписание: чьи часы, длина суток и отметки времени по именам.
#[derive(Debug)]
pub struct Timeline {
    pub clock: usize,
    pub period: Option<i64>,
}

#[derive(Debug, Default)]
pub struct Timelines {
    timelines: FxHashMap<String, Timeline>,
    /// Отметки каждых часов: тик внутри суток и их длина.
    markers: [FxHashMap<String, (i64, Option<i64>)>; 2],
    /// Отметки, которые предлагаются в командах (`show_in_commands`).
    shown: [Vec<String>; 2],
}

impl Timelines {
    pub fn load(data: &DataDir) -> Result<Self> {
        let dir = data.root().join("data/minecraft/timeline");
        let fail = |e: std::io::Error| format!("{}: {e}", dir.display());
        let mut out = Self::default();
        for entry in std::fs::read_dir(&dir).map_err(fail)? {
            let path = entry.map_err(fail)?.path();
            let name = path.file_stem().and_then(|n| n.to_str()).unwrap_or("");
            let text = std::fs::read_to_string(&path).map_err(fail)?;
            let json: Value =
                serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
            let clock = json["clock"].as_str().unwrap_or("");
            let Some(clock) = CLOCK_NAMES.iter().position(|&c| c == clock) else {
                continue;
            };
            let period = json["period_ticks"].as_i64();
            if let Some(markers) = json["time_markers"].as_object() {
                for (marker, value) in markers {
                    let ticks = value.as_i64().or_else(|| value["ticks"].as_i64());
                    if value["show_in_commands"].as_bool() == Some(true) {
                        out.shown[clock].push(marker.clone());
                    }
                    if let Some(ticks) = ticks {
                        out.markers[clock].insert(marker.clone(), (ticks, period));
                    }
                }
            }
            out.timelines
                .insert(format!("minecraft:{name}"), Timeline { clock, period });
        }
        Ok(out)
    }

    pub fn shown_markers(&self, clock: usize) -> &[String] {
        &self.shown[clock]
    }

    /// Имена дорожек этих часов.
    pub fn of_clock(&self, clock: usize) -> impl Iterator<Item = &str> {
        let own = self.timelines.iter().filter(move |(_, t)| t.clock == clock);
        own.map(|(name, _)| name.as_str())
    }

    pub fn get(&self, name: &str) -> Option<&Timeline> {
        self.timelines.get(name)
    }

    /// Время, на которое переводит отметка (`ClockTimeMarker.resolveTimeToMoveTo`).
    pub fn resolve(&self, clock: usize, marker: &str, total: i64) -> Option<i64> {
        let &(ticks, period) = self.markers[clock].get(marker)?;
        Some(match period {
            None => ticks,
            Some(period) => {
                let ahead = ticks - total % period;
                total + if ahead > 0 { ahead } else { period + ahead }
            }
        })
    }
}

/// Тик часов (`ClockInstance.tick`).
pub fn advance(clock: &mut ClockData) {
    if clock.paused {
        return;
    }
    clock.partial_tick += clock.rate;
    let full = clock.partial_tick.floor();
    clock.partial_tick -= full;
    clock.total_ticks += full as i64;
}

/// Часы, как их получает клиент: стоящие идут с нулевой скоростью. `advancing` это правило
/// `advance_time`.
pub fn network(id: i32, clock: &ClockData, advancing: bool) -> (i32, i64, f32, f32) {
    let rate = if clock.paused || !advancing {
        0.0
    } else {
        clock.rate
    };
    (id, clock.total_ticks, clock.partial_tick, rate)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clock_runs_at_its_rate() {
        let mut clock = ClockData::at(10);
        clock.rate = 0.4;
        for _ in 0..10 {
            advance(&mut clock);
        }
        assert_eq!(clock.total_ticks, 14);
        clock.paused = true;
        advance(&mut clock);
        assert_eq!(clock.total_ticks, 14);
    }

    #[test]
    fn marker_moves_forward_only() {
        let mut timelines = Timelines::default();
        timelines.markers[0].insert("noon".into(), (6000, Some(24_000)));
        assert_eq!(timelines.resolve(0, "noon", 0), Some(6000));
        assert_eq!(timelines.resolve(0, "noon", 6000), Some(30_000));
        assert_eq!(timelines.resolve(0, "noon", 7000), Some(30_000));
        assert_eq!(timelines.resolve(1, "noon", 0), None);
    }
}
