//! Замеры для поиска подвисаний (`--profile`): долгие тики по частям, ожидание чанков, время задач
//! генерации и замерший тик.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use column_worldgen::service::{ChunkPos, Load};

/// Тик измерения или событие дольше этого печатается.
pub(crate) const SLOW: Duration = Duration::from_millis(25);
/// Тик стоит дольше этого: что-то зависло.
const STUCK: Duration = Duration::from_secs(1);
/// Как часто печатается сводка.
pub(crate) const SUMMARY: Duration = Duration::from_secs(10);

fn ms(time: Duration) -> f64 {
    time.as_secs_f64() * 1000.0
}

/// Когда и где тик был замечен в последний раз.
pub(crate) struct Pulse(Mutex<(Instant, &'static str)>);

impl Pulse {
    /// Заводит пульс и сторожа, который жалуется на его остановку, пока пульс кому-то нужен.
    pub fn watched() -> Arc<Self> {
        let pulse = Arc::new(Self(Mutex::new((Instant::now(), "запуск"))));
        let seen = Arc::downgrade(&pulse);
        std::thread::spawn(move || {
            while let Some(pulse) = seen.upgrade() {
                let (at, part) = *pulse.0.lock().unwrap_or_else(PoisonError::into_inner);
                if at.elapsed() >= STUCK {
                    let seconds = at.elapsed().as_secs_f64();
                    eprintln!("[профиль] тик стоит {seconds:.1} с после части \"{part}\"");
                }
                drop(pulse);
                std::thread::sleep(STUCK);
            }
        });
        pulse
    }

    pub fn beat(&self, part: &'static str) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = (Instant::now(), part);
    }
}

/// Долгая порция отложенных тиков: сколько их, за сколько правок и каких блоков больше всего.
pub(crate) fn ticked<'a>(
    kind: &str,
    took: Duration,
    ticks: usize,
    edits: usize,
    names: impl Iterator<Item = &'a str>,
) {
    let mut counts: HashMap<&str, usize> = HashMap::new();
    for name in names {
        *counts.entry(name).or_default() += 1;
    }
    let mut counts: Vec<_> = counts.into_iter().collect();
    counts.sort_unstable_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
    let top: Vec<String> = counts
        .iter()
        .take(4)
        .map(|(name, count)| format!("{} {count}", name.trim_start_matches("minecraft:")))
        .collect();
    eprintln!(
        "[профиль] тики {kind}: {ticks} за {edits} правок, {:.1} мс: {}",
        ms(took),
        top.join(", ")
    );
}

/// Сколько поток считал и сколько стоял в очереди к процессору с начала своей жизни. Где ядро
/// этого не сообщает, `None`.
fn scheduled() -> Option<[Duration; 2]> {
    let text = std::fs::read_to_string("/proc/thread-self/schedstat").ok()?;
    let mut fields = text.split_ascii_whitespace().map(|f| f.parse().ok());
    Some([fields.next()??, fields.next()??].map(Duration::from_nanos))
}

/// Часть тика: сколько она шла, а если долго, то сколько из этого поток считал и ждал ядро. То,
/// что не вошло ни туда, ни туда, он спал: на замке или на диске.
struct Part {
    name: &'static str,
    time: Duration,
    spent: Option<[Duration; 2]>,
}

/// Отметки частей одного тика. Без пульса ничего не меряет.
pub(crate) struct Lap<'a> {
    pulse: Option<&'a Pulse>,
    started: Instant,
    last: Instant,
    scheduled: Option<[Duration; 2]>,
    parts: Vec<Part>,
}

impl<'a> Lap<'a> {
    pub fn start(pulse: Option<&'a Pulse>) -> Self {
        let now = Instant::now();
        Self {
            pulse,
            started: now,
            last: now,
            scheduled: pulse.and_then(|_| scheduled()),
            parts: Vec::new(),
        }
    }

    /// Закончилась часть `part`.
    pub fn mark(&mut self, part: &'static str) {
        let Some(pulse) = self.pulse else {
            return;
        };
        let now = Instant::now();
        let time = now - self.last;
        let seen = scheduled();
        let spent = match (self.scheduled, seen) {
            (Some(before), Some(after)) if time >= SLOW / 2 => {
                Some([0, 1].map(|i| after[i].saturating_sub(before[i])))
            }
            _ => None,
        };
        self.parts.push(Part {
            name: part,
            time,
            spent,
        });
        self.scheduled = seen;
        self.last = now;
        pulse.beat(part);
    }

    /// Печатает долгий тик по частям, крупные вперед; возвращает, сколько он занял.
    pub fn finish(mut self, what: impl FnOnce() -> String) -> Duration {
        let total = self.started.elapsed();
        if self.pulse.is_some() && total >= SLOW {
            self.parts.sort_by_key(|p| std::cmp::Reverse(p.time));
            let parts: Vec<String> = self
                .parts
                .iter()
                .filter(|p| p.time >= Duration::from_millis(1))
                .map(|p| match p.spent {
                    Some([cpu, queued]) => format!(
                        "{} {:.1} [процессор {:.0}, очередь {:.0}]",
                        p.name,
                        ms(p.time),
                        ms(cpu),
                        ms(queued)
                    ),
                    None => format!("{} {:.1}", p.name, ms(p.time)),
                })
                .collect();
            eprintln!(
                "[профиль] {}: {:.1} мс ({})",
                what(),
                ms(total),
                parts.join(", ")
            );
        }
        total
    }
}

/// Что накопилось в измерении с прошлой сводки.
#[derive(Default)]
pub(crate) struct Meter {
    ticks: u32,
    total: Duration,
    worst: Duration,
    /// Запрошенные чанки, которых еще нет, и когда их попросили.
    waiting: HashMap<ChunkPos, Instant>,
    arrived: u32,
    waited: Duration,
    longest: Duration,
}

impl Meter {
    pub fn tick(&mut self, time: Duration) {
        self.ticks += 1;
        self.total += time;
        self.worst = self.worst.max(time);
    }

    pub fn requested(&mut self, pos: ChunkPos) {
        self.waiting.insert(pos, Instant::now());
    }

    pub fn released(&mut self, pos: ChunkPos) {
        self.waiting.remove(&pos);
    }

    pub fn arrived(&mut self, pos: ChunkPos) {
        if let Some(asked) = self.waiting.remove(&pos) {
            let time = asked.elapsed();
            self.arrived += 1;
            self.waited += time;
            self.longest = self.longest.max(time);
        }
    }

    /// Строки сводки по измерению и его службе чанков; `None`, если в нем ничего не происходило.
    pub fn summary(&mut self, name: &str, load: &Load) -> Option<String> {
        let busy = self.arrived > 0 || !self.waiting.is_empty() || load.outstanding > 0;
        let ticks = std::mem::take(&mut self.ticks);
        let total = std::mem::take(&mut self.total);
        let worst = std::mem::take(&mut self.worst);
        let arrived = std::mem::take(&mut self.arrived);
        let waited = std::mem::take(&mut self.waited);
        let longest = std::mem::take(&mut self.longest);
        if !busy && worst < Duration::from_millis(1) {
            return None;
        }
        let oldest = self.waiting.values().map(Instant::elapsed).max();
        let jobs: Vec<String> = ["чтение", "рельеф", "декорации", "свет", "под замком"]
            .iter()
            .zip(&load.jobs)
            .filter(|(_, job)| job.count > 0)
            .map(|(kind, job)| {
                let mean = ms(job.total) / f64::from(job.count);
                format!(
                    "{kind} {} по {mean:.1} (до {:.0})",
                    job.count,
                    ms(job.worst)
                )
            })
            .collect();
        Some(format!(
            "[профиль] {name}: тик {:.1} мс, худший {:.1}; чанков пришло {arrived}, ждали {:.0} мс, \
             дольше всех {:.0}; не пришло {}, старший ждет {:.1} с; очередь {}, в работе {}; \
             задачи, мс: {}",
            ms(total) / f64::from(ticks.max(1)),
            ms(worst),
            ms(waited) / f64::from(arrived.max(1)),
            ms(longest),
            self.waiting.len(),
            oldest.unwrap_or_default().as_secs_f64(),
            load.queued,
            load.running,
            jobs.join(", "),
        ))
    }
}

/// Занятая процессом память в мегабайтах (только Linux).
pub(crate) fn resident_mb() -> Option<u64> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    let line = status.lines().find_map(|l| l.strip_prefix("VmRSS:"))?;
    let kilobytes: u64 = line.split_whitespace().next()?.parse().ok()?;
    Some(kilobytes / 1024)
}
