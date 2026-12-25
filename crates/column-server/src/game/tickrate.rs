//! Темп тиков (`ServerTickRateManager`): частота, остановка, пошаговый ход и рывок вперед.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

/// Сколько последних тиков помнится для `tick query`.
const SAMPLES: usize = 100;

#[derive(Debug, Default)]
struct Sprint {
    scheduled: i64,
    left: i64,
    spent: Duration,
    /// Стоял ли мир до рывка.
    was_frozen: bool,
}

/// Итог рывка: тиков в секунду и миллисекунд на тик.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Report {
    pub rate: i32,
    pub per_tick: f64,
}

#[derive(Debug)]
pub struct TickRate {
    rate: f32,
    frozen: bool,
    steps: i32,
    sprint: Sprint,
    samples: VecDeque<Duration>,
}

impl Default for TickRate {
    fn default() -> Self {
        Self {
            rate: 20.0,
            frozen: false,
            steps: 0,
            sprint: Sprint::default(),
            samples: VecDeque::with_capacity(SAMPLES),
        }
    }
}

impl TickRate {
    pub fn rate(&self) -> f32 {
        self.rate
    }

    pub fn set_rate(&mut self, rate: f32) {
        self.rate = rate.max(1.0);
    }

    /// Срок одного тика.
    pub fn period(&self) -> Duration {
        Duration::from_nanos((1.0e9 / f64::from(self.rate)) as u64)
    }

    pub fn frozen(&self) -> bool {
        self.frozen
    }

    pub fn set_frozen(&mut self, frozen: bool) {
        self.frozen = frozen;
    }

    pub fn steps(&self) -> i32 {
        self.steps
    }

    /// Пройти столько тиков в остановленном мире; `false`, если он не стоит.
    pub fn step(&mut self, ticks: i32) -> bool {
        if self.frozen {
            self.steps = ticks;
        }
        self.frozen
    }

    /// `false`, если шагов и не было.
    pub fn stop_stepping(&mut self) -> bool {
        std::mem::take(&mut self.steps) > 0
    }

    pub fn sprinting(&self) -> bool {
        self.sprint.scheduled > 0
    }

    /// Начинает рывок; `true`, если им прерван прежний.
    pub fn sprint(&mut self, ticks: i32) -> bool {
        let interrupted = self.sprint.left > 0;
        let was_frozen = self.frozen;
        self.sprint = Sprint {
            scheduled: i64::from(ticks),
            left: i64::from(ticks),
            spent: Duration::ZERO,
            was_frozen,
        };
        self.frozen = false;
        interrupted
    }

    pub fn stop_sprinting(&mut self) -> Option<Report> {
        (self.sprint.left > 0).then(|| self.finish())
    }

    fn finish(&mut self) -> Report {
        let done = self.sprint.scheduled - self.sprint.left;
        let millis = (self.sprint.spent.as_nanos().max(1) as f64) / 1.0e6;
        let per_tick = if done == 0 {
            self.period().as_secs_f64() * 1000.0
        } else {
            millis / done as f64
        };
        self.frozen = self.sprint.was_frozen;
        self.sprint = Sprint::default();
        Report {
            rate: (1000.0 * done as f64 / millis) as i32,
            per_tick,
        }
    }

    /// Начало тика: идет ли в нем мир.
    pub fn begin(&mut self) -> bool {
        let running = !self.frozen || self.steps > 0;
        self.steps = (self.steps - 1).max(0);
        running
    }

    /// Ждать ли срока следующего тика: в рывке тики идут подряд. Отчет, когда рывок кончился.
    pub fn hurry(&mut self) -> (bool, Option<Report>) {
        if !self.sprinting() || self.frozen {
            return (false, None);
        }
        if self.sprint.left > 0 {
            self.sprint.left -= 1;
            (true, None)
        } else {
            (false, Some(self.finish()))
        }
    }

    /// Конец тика: сколько он занял.
    pub fn end(&mut self, started: Instant) {
        let spent = started.elapsed();
        if self.sprinting() {
            self.sprint.spent += spent;
        }
        if self.samples.len() == SAMPLES {
            self.samples.pop_front();
        }
        self.samples.push_back(spent);
    }

    /// Средний тик и его отсечки 50, 95 и 99 процентов среди запомненных.
    pub fn timings(&self) -> (Duration, [Duration; 3], usize) {
        let mut sorted: Vec<Duration> = self.samples.iter().copied().collect();
        sorted.sort_unstable();
        let total: Duration = sorted.iter().sum();
        let count = sorted.len();
        let average = total / count.max(1) as u32;
        let at = |share: f64| {
            let index = (count as f64 * share) as usize;
            sorted.get(index).copied().unwrap_or_default()
        };
        (average, [at(0.5), at(0.95), at(0.99)], count)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steps_and_sprints_leave_the_world_frozen() {
        let mut ticks = TickRate::default();
        assert!(!ticks.step(3), "идущий мир по шагам не ходит");
        ticks.set_frozen(true);
        assert!(!ticks.begin());
        assert!(ticks.step(2));
        assert_eq!(
            [ticks.begin(), ticks.begin(), ticks.begin()],
            [true, true, false]
        );
        assert!(!ticks.sprint(2));
        assert!(!ticks.frozen());
        assert_eq!(ticks.hurry(), (true, None));
        assert_eq!(ticks.hurry(), (true, None));
        let (waits, report) = ticks.hurry();
        assert!(!waits && report.is_some());
        assert!(ticks.frozen() && !ticks.sprinting());
    }
}
