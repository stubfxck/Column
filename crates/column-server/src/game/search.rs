//! Долгие поиски по миру (ближайший биом, структура, карты кладов у торговцев) в отдельном
//! потоке: тик их не ждет, ответ приходит в одном из следующих тиков.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::{self, Scope};

use column_worldgen::dimension::Dimension;
use column_worldgen::search::Effort;

use super::maps::explorer;
use crate::loot::Deal;
use crate::{Saved, Shared};

/// Что искать.
pub(super) enum Query {
    /// Имена биомов без пространства и радиус в блоках.
    Biome { wanted: Vec<String>, radius: i32 },
    /// Полные имена структур и число колец решетки.
    Structure { wanted: Vec<String>, rings: i32 },
    /// Новые сделки жителя из набора `set`: среди них карты к постройкам.
    Trades { set: String, kind: String },
}

pub(super) struct Job {
    pub query: Query,
    pub dimension: &'static Dimension,
    pub from: [i32; 3],
    /// Сколько ядер отдать; 0 значит столько, сколько решит поток.
    pub threads: usize,
}

/// Точка находки и имя найденного (у биома без пространства).
pub(super) type Found = Option<((i32, i32, i32), String)>;

pub(super) enum Answer {
    Found(Found),
    Trades(Vec<Deal>),
}

/// Все ядра машины.
pub(super) fn cores() -> usize {
    thread::available_parallelism().map_or(1, usize::from)
}

impl Job {
    /// Ищет прямо в этом потоке, `threads` помощниками.
    pub(super) fn run(
        &self,
        shared: &Shared,
        saved: Option<&Saved>,
        threads: usize,
        cancel: &AtomicBool,
    ) -> Answer {
        let pipeline = shared.world.pipeline(self.dimension);
        let effort = Effort { threads, cancel };
        let from = (self.from[0], self.from[1], self.from[2]);
        match &self.query {
            Query::Biome { wanted, radius } => {
                let wanted: Vec<&str> = wanted.iter().map(String::as_str).collect();
                let found = pipeline.find_biome(&wanted, from, *radius, effort);
                Answer::Found(found.map(|(at, biome)| (at, biome.to_string())))
            }
            Query::Structure { wanted, rings } => {
                Answer::Found(pipeline.find_structure(wanted, from, *rings, effort))
            }
            Query::Trades { set, kind } => {
                let at = self.from.map(f64::from);
                let explore = explorer(shared, saved, self.dimension, at, threads);
                let seed = shared.world.seed;
                let deals = shared.loot.deals(set, kind, seed, Some(&explore));
                Answer::Trades(deals)
            }
        }
    }
}

/// Очередь поисков: идут по одному, поэтому десяток команд разом не забирает машину целиком.
pub(super) struct Searches {
    jobs: Sender<(u64, Job)>,
    done: Receiver<(u64, Answer)>,
    cancel: Arc<AtomicBool>,
    next: u64,
}

impl Searches {
    pub(super) fn start<'scope>(
        scope: &'scope Scope<'scope, '_>,
        shared: &'scope Shared,
        saved: Option<&'scope Saved>,
    ) -> Self {
        let (jobs, incoming) = mpsc::channel::<(u64, Job)>();
        let (outgoing, done) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let stop = Arc::clone(&cancel);
        scope.spawn(move || {
            for (id, job) in incoming {
                if stop.load(Ordering::Relaxed) {
                    return;
                }
                // половина ядер остается тику и генерации чанков
                let threads = match job.threads {
                    0 => (cores() / 2).max(1),
                    threads => threads,
                };
                let answer = job.run(shared, saved, threads, &stop);
                if outgoing.send((id, answer)).is_err() {
                    return;
                }
            }
        });
        Self {
            jobs,
            done,
            cancel,
            next: 0,
        }
    }

    /// Ставит поиск в очередь и возвращает его номер.
    pub(super) fn submit(&mut self, job: Job) -> u64 {
        self.next += 1;
        // поток поиска живет, пока жив этот отправитель
        let _ = self.jobs.send((self.next, job));
        self.next
    }

    /// Следующий готовый ответ, если есть.
    pub(super) fn ready(&self) -> Option<(u64, Answer)> {
        self.done.try_recv().ok()
    }
}

impl Drop for Searches {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}
