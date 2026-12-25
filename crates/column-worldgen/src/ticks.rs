//! Отложенные тики блоков: очереди чанков и порядок выполнения, как в `LevelChunkTicks` и
//! `LevelTicks` ванили.

use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashSet};

use crate::fxhash::{FxBuild, FxHashMap};
use crate::service::ChunkPos;

pub type TickPos = (i32, i32, i32);

/// `TickPriority.NORMAL`.
pub const NORMAL: i8 = 0;

/// Тик в том виде, в каком он хранится с чанком: `delay` отсчитывается с того момента, когда чанк
/// начал тикать.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SavedTick {
    pub pos: TickPos,
    pub block: u32,
    pub delay: i32,
    /// `TickPriority`: от -3 до 3.
    pub priority: i8,
}

/// Поставленный тик. Порядок полей задает порядок очереди чанка (`DRAIN_ORDER`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Queued {
    trigger: i64,
    priority: i8,
    order: i64,
    pos: TickPos,
    block: u32,
}

/// Тики одного чанка.
#[derive(Default)]
struct ChunkQueue {
    /// Прочитанные вместе с чанком; задержки начнут отсчитываться, когда он начнет тикать.
    pending: Vec<SavedTick>,
    queue: BinaryHeap<Reverse<Queued>>,
    /// Один блок в одной позиции ждет только один тик.
    present: HashSet<(TickPos, u32), FxBuild>,
}

impl ChunkQueue {
    fn unpack(&mut self, now: i64) {
        // прочитанные тики идут раньше любых новых того же приоритета
        let first = -(self.pending.len() as i64);
        for (order, t) in (first..).zip(self.pending.drain(..)) {
            self.queue.push(Reverse(Queued {
                trigger: now + i64::from(t.delay),
                priority: t.priority,
                order,
                pos: t.pos,
                block: t.block,
            }));
        }
    }

    fn head(&self) -> Option<&Queued> {
        self.queue.peek().map(|r| &r.0)
    }

    fn poll(&mut self) -> Option<Queued> {
        let tick = self.queue.pop()?.0;
        self.present.remove(&(tick.pos, tick.block));
        Some(tick)
    }
}

fn chunk_of(pos: TickPos) -> ChunkPos {
    (pos.0 >> 4, pos.2 >> 4)
}

/// Тики всех готовых чанков.
#[derive(Default)]
pub struct Ticks {
    chunks: FxHashMap<ChunkPos, ChunkQueue>,
    /// Номер следующей постановки (`Level.nextSubTickCount`).
    order: i64,
    /// Время игры.
    now: i64,
    /// Чанки, чьи тики менялись после прошлого `take_changed`.
    changed: Vec<ChunkPos>,
}

impl Ticks {
    pub fn set_time(&mut self, now: i64) {
        self.now = now;
    }

    /// Время игры, от которого считаются задержки.
    pub fn now(&self) -> i64 {
        self.now
    }

    /// Принимает тики готового чанка; у уже принятого они свои.
    pub fn load(&mut self, chunk: ChunkPos, saved: &[SavedTick]) {
        self.chunks.entry(chunk).or_insert_with(|| ChunkQueue {
            pending: saved.to_vec(),
            queue: BinaryHeap::new(),
            present: saved.iter().map(|t| (t.pos, t.block)).collect(),
        });
    }

    pub fn unload(&mut self, chunk: ChunkPos) {
        self.chunks.remove(&chunk);
    }

    /// Тики чанка в виде для сохранения; `None`, если чанк не принят.
    pub fn pack(&self, chunk: ChunkPos) -> Option<Vec<SavedTick>> {
        let chunk = self.chunks.get(&chunk)?;
        let mut queued: Vec<&Queued> = chunk.queue.iter().map(|r| &r.0).collect();
        queued.sort_unstable_by_key(|q| q.order);
        let queued = queued.into_iter().map(|q| SavedTick {
            pos: q.pos,
            block: q.block,
            delay: (q.trigger - self.now) as i32,
            priority: q.priority,
        });
        Some(chunk.pending.iter().copied().chain(queued).collect())
    }

    /// Тики в кубе от `low` до `high` в порядке постановки: прочитанные с чанком идут раньше новых.
    pub fn within(&self, low: TickPos, high: TickPos) -> Vec<SavedTick> {
        let inside = |p: TickPos| {
            (low.0..=high.0).contains(&p.0)
                && (low.1..=high.1).contains(&p.1)
                && (low.2..=high.2).contains(&p.2)
        };
        let mut found: Vec<(i64, SavedTick)> = Vec::new();
        for z in low.2 >> 4..=high.2 >> 4 {
            for x in low.0 >> 4..=high.0 >> 4 {
                let Some(chunk) = self.chunks.get(&(x, z)) else {
                    continue;
                };
                let pending = chunk.pending.iter().filter(|t| inside(t.pos));
                found.extend(pending.map(|&t| (i64::MIN, t)));
                let queued = chunk.queue.iter().map(|r| &r.0);
                found.extend(queued.filter(|q| inside(q.pos)).map(|q| {
                    let tick = SavedTick {
                        pos: q.pos,
                        block: q.block,
                        delay: (q.trigger - self.now) as i32,
                        priority: q.priority,
                    };
                    (q.order, tick)
                }));
            }
        }
        found.sort_by_key(|&(order, _)| order);
        found.into_iter().map(|(_, tick)| tick).collect()
    }

    pub fn has(&self, pos: TickPos, block: u32) -> bool {
        self.chunks
            .get(&chunk_of(pos))
            .is_some_and(|c| c.present.contains(&(pos, block)))
    }

    /// Ставит тик через `delay` тиков, если такого еще нет. Чанк должен быть принят.
    pub fn schedule(&mut self, pos: TickPos, block: u32, delay: i32, priority: i8) {
        let at = chunk_of(pos);
        let Some(chunk) = self.chunks.get_mut(&at) else {
            return;
        };
        if !chunk.present.insert((pos, block)) {
            return;
        }
        chunk.queue.push(Reverse(Queued {
            trigger: self.now + i64::from(delay),
            priority,
            order: self.order,
            pos,
            block,
        }));
        self.order += 1;
        self.changed.push(at);
    }

    /// Забирает тики, которым пора, в порядке выполнения: из чанков, где `ticking`, не больше
    /// `max`.
    pub fn collect(
        &mut self,
        max: usize,
        ticking: impl Fn(ChunkPos) -> bool,
    ) -> Vec<(TickPos, u32)> {
        let now = self.now;
        // чанки, где пора, в порядке (приоритет, номер) их первого тика
        let mut due = BinaryHeap::new();
        for (&at, chunk) in &mut self.chunks {
            if chunk.present.is_empty() || !ticking(at) {
                continue;
            }
            // ваниль распаковывает тики, когда чанк начинает тикать: это случается между тиками,
            // поэтому отсчет идет от прошлого
            chunk.unpack(now - 1);
            if let Some(head) = chunk.head().filter(|h| h.trigger <= now) {
                due.push(Reverse((head.priority, head.order, at)));
            }
        }
        let mut run = Vec::new();
        while run.len() < max
            && let Some(Reverse((.., at))) = due.pop()
        {
            let chunk = self.chunks.get_mut(&at).expect("чанк из списка");
            let next = due
                .peek()
                .map(|&Reverse((priority, order, _))| (priority, order));
            // первый тик берется сразу, дальше из того же чанка, пока они не позже чужого
            let mut first = true;
            while run.len() < max
                && let Some(head) = chunk.head()
            {
                let later = next.is_some_and(|n| (head.priority, head.order) > n);
                if !first && (head.trigger > now || later) {
                    break;
                }
                first = false;
                let tick = chunk.poll().expect("есть первый тик");
                run.push((tick.pos, tick.block));
            }
            self.changed.push(at);
            if let Some(head) = chunk.head().filter(|h| h.trigger <= now) {
                due.push(Reverse((head.priority, head.order, at)));
            }
        }
        run
    }

    pub fn take_changed(&mut self) -> Vec<ChunkPos> {
        std::mem::take(&mut self.changed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ticks() -> Ticks {
        let mut t = Ticks::default();
        t.load((0, 0), &[]);
        t.load((1, 0), &[]);
        t
    }

    fn at(t: &mut Ticks, now: i64) -> Vec<(TickPos, u32)> {
        t.set_time(now);
        t.collect(100, |_| true)
    }

    #[test]
    fn chunks_merge_by_priority_then_order() {
        let mut t = ticks();
        t.schedule((0, 0, 0), 7, 6, NORMAL); // номер 0, чанк A
        t.schedule((16, 0, 0), 7, 6, NORMAL); // номер 1, чанк B
        t.schedule((1, 0, 0), 7, 5, NORMAL); // номер 2, чанк A, срок раньше
        // очередь чанка A начинается с тика, чей срок раньше, поэтому B выполняется первым
        assert_eq!(
            at(&mut t, 6),
            [((16, 0, 0), 7), ((1, 0, 0), 7), ((0, 0, 0), 7)]
        );
    }

    #[test]
    fn higher_priority_goes_first_and_limit_keeps_the_rest() {
        let mut t = ticks();
        t.schedule((0, 0, 0), 1, 1, NORMAL);
        t.schedule((16, 0, 0), 1, 1, -1);
        t.set_time(1);
        assert_eq!(t.collect(1, |_| true), [((16, 0, 0), 1)]);
        assert_eq!(t.collect(1, |_| true), [((0, 0, 0), 1)]);
        assert!(t.collect(1, |_| true).is_empty());
    }

    #[test]
    fn one_tick_per_block_and_position() {
        let mut t = ticks();
        t.schedule((0, 0, 0), 1, 5, NORMAL);
        t.schedule((0, 0, 0), 1, 9, NORMAL);
        t.schedule((0, 0, 0), 2, 9, NORMAL);
        assert!(t.has((0, 0, 0), 1));
        assert_eq!(at(&mut t, 5), [((0, 0, 0), 1)]);
        assert!(!t.has((0, 0, 0), 1));
        assert!(at(&mut t, 8).is_empty());
        assert_eq!(at(&mut t, 9), [((0, 0, 0), 2)]);
    }

    #[test]
    fn saved_delays_start_when_the_chunk_ticks() {
        let saved = SavedTick {
            pos: (3, 4, 5),
            block: 1,
            delay: 2,
            priority: NORMAL,
        };
        let mut t = Ticks::default();
        t.load((0, 0), &[saved]);
        t.set_time(100);
        assert!(t.collect(100, |_| false).is_empty());
        assert_eq!(t.pack((0, 0)), Some(vec![saved]));
        // чанк начал тикать после тика 199
        assert!(at(&mut t, 200).is_empty());
        assert_eq!(t.pack((0, 0)).unwrap()[0].delay, 1);
        assert_eq!(at(&mut t, 201), [((3, 4, 5), 1)]);
    }
}
