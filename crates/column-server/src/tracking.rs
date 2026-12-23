//! Что видит один игрок: набор чанков вокруг него и порядок их отправки. Правила видимости и
//! темп пакетами с подтверждением повторяют ванильные (`ChunkTrackingView`, `PlayerChunkSender`).

use std::collections::HashSet;

use column_worldgen::fxhash::FxBuild;
use column_worldgen::service::ChunkPos;

type Set = HashSet<ChunkPos, FxBuild>;

const START_RATE: f32 = 9.0;
const MIN_RATE: f32 = 0.01;
const MAX_RATE: f32 = 64.0;
const MAX_UNACKNOWLEDGED: u32 = 10;

/// Виден ли чанк из центра при дальности `view`: круг со скругленными краями.
pub fn is_visible(center: ChunkPos, view: i32, chunk: ChunkPos) -> bool {
    let gap = |a: i32, b: i32| u64::from(a.abs_diff(b).saturating_sub(1));
    let (dx, dz) = (gap(center.0, chunk.0), gap(center.1, chunk.1));
    let view = u64::from(view.max(0).unsigned_abs());
    dx * dx + dz * dz < view * view
}

fn visible(center: ChunkPos, view: i32) -> impl Iterator<Item = ChunkPos> {
    let r = view + 1;
    (-r..=r)
        .flat_map(move |dz| (-r..=r).map(move |dx| (center.0 + dx, center.1 + dz)))
        .filter(move |&p| is_visible(center, view, p))
}

/// Изменение набора после движения или смены дальности.
#[derive(Default)]
pub struct Change {
    /// Чанки, ставшие видимыми.
    pub added: Vec<ChunkPos>,
    /// Чанки, переставшие быть видимыми.
    pub removed: Vec<ChunkPos>,
    /// Из них те, что клиент уже получил и должен забыть.
    pub forget: Vec<ChunkPos>,
}

pub struct Tracker {
    center: ChunkPos,
    tracked: Set,
    /// Готовы, но еще не отправлены.
    ready: Set,
    sent: Set,
    /// Чанки впереди по курсу: загружаются заранее, клиенту не идут, пока не станут видимыми.
    ahead: Set,
    /// Откуда и с какой дальностью посчитан `ahead`: свой центр, точка впереди, дальность.
    ahead_of: (ChunkPos, ChunkPos, i32),
    rate: f32,
    quota: f32,
    unacknowledged: u32,
    max_unacknowledged: u32,
}

impl Default for Tracker {
    fn default() -> Self {
        Self {
            center: (0, 0),
            tracked: Set::default(),
            ready: Set::default(),
            sent: Set::default(),
            ahead: Set::default(),
            ahead_of: ((0, 0), (0, 0), 0),
            rate: START_RATE,
            quota: 0.0,
            unacknowledged: 0,
            max_unacknowledged: 1,
        }
    }
}

impl Tracker {
    pub fn center(&self) -> ChunkPos {
        self.center
    }

    /// Все чанки, что держатся ради игрока: видимые и взятые заранее.
    pub fn held(&self) -> impl Iterator<Item = ChunkPos> {
        self.tracked.iter().chain(&self.ahead).copied()
    }

    /// Держится ли чанк ради игрока.
    pub fn holds(&self, pos: ChunkPos) -> bool {
        self.tracked.contains(&pos) || self.ahead.contains(&pos)
    }

    /// Запас по курсу: чанки, что станут видны из `lead`, но еще не видны сейчас. Возвращает, что
    /// взять и что отпустить. Взятые раньше держатся, пока не отстанут больше чем на чанк, иначе
    /// при дрожании скорости край грузился бы и выгружался по кругу.
    pub fn set_ahead(&mut self, lead: ChunkPos, view: i32) -> (Vec<ChunkPos>, Vec<ChunkPos>) {
        let of = (self.center, lead, view);
        if of == self.ahead_of {
            return (Vec::new(), Vec::new());
        }
        self.ahead_of = of;
        let mut next = Set::default();
        if lead != self.center {
            let kept = self.ahead.iter().copied();
            next.extend(kept.filter(|&p| is_visible(lead, view + 1, p)));
            next.extend(visible(lead, view));
            next.retain(|p| !self.tracked.contains(p));
        }
        let added = next.difference(&self.ahead).copied().collect();
        let removed = self.ahead.difference(&next).copied().collect();
        self.ahead = next;
        (added, removed)
    }

    pub fn set_view(&mut self, center: ChunkPos, view: i32) -> Change {
        self.center = center;
        let next: Set = visible(center, view).collect();
        let mut change = Change::default();
        for &p in self.tracked.difference(&next) {
            change.removed.push(p);
            self.ready.remove(&p);
            if self.sent.remove(&p) {
                change.forget.push(p);
            }
        }
        change.added = next.difference(&self.tracked).copied().collect();
        self.tracked = next;
        change
    }

    /// Отправлен ли чанк клиенту.
    pub fn has_sent(&self, pos: ChunkPos) -> bool {
        self.sent.contains(&pos)
    }

    /// Чанк построен: если игрок его видит и еще не получил, он встает в очередь.
    pub fn chunk_ready(&mut self, pos: ChunkPos) {
        if self.tracked.contains(&pos) && !self.sent.contains(&pos) {
            self.ready.insert(pos);
        }
    }

    /// Сколько готовых чанков еще не отправлено и сколько клиент просит в тик.
    pub fn backlog(&self) -> (usize, f32) {
        (self.ready.len(), self.rate)
    }

    /// Чанки очередного пакета, ближние первыми; пусто, если пока отправлять нечего или клиент не
    /// успевает подтверждать.
    pub fn next_batch(&mut self) -> Vec<ChunkPos> {
        if self.unacknowledged >= self.max_unacknowledged {
            return Vec::new();
        }
        self.quota = (self.quota + self.rate).min(self.rate.max(1.0));
        self.take_batch()
    }

    /// Пакет вне очереди тика, из того, что от темпа тика еще осталось: чанки, уже готовые к
    /// мгновению, когда игрок их увидел, не ждут следующего тика.
    pub fn next_batch_now(&mut self) -> Vec<ChunkPos> {
        if self.unacknowledged >= self.max_unacknowledged {
            return Vec::new();
        }
        self.take_batch()
    }

    fn take_batch(&mut self) -> Vec<ChunkPos> {
        if self.quota < 1.0 || self.ready.is_empty() {
            return Vec::new();
        }
        let center = self.center;
        let distance = |p: ChunkPos| {
            let (dx, dz) = (
                u64::from(p.0.abs_diff(center.0)),
                u64::from(p.1.abs_diff(center.1)),
            );
            (dx * dx + dz * dz, p)
        };
        let mut batch: Vec<ChunkPos> = self.ready.iter().copied().collect();
        let take = (self.quota.floor() as usize).min(batch.len());
        if take < batch.len() {
            batch.select_nth_unstable_by_key(take, |&p| distance(p));
            batch.truncate(take);
        }
        batch.sort_unstable_by_key(|&p| distance(p));
        for p in &batch {
            self.ready.remove(p);
            self.sent.insert(*p);
        }
        self.unacknowledged += 1;
        self.quota -= batch.len() as f32;
        batch
    }

    /// Клиент принял пакет и назвал желаемое число чанков в тик.
    pub fn batch_received(&mut self, desired: f32) {
        self.unacknowledged = self.unacknowledged.saturating_sub(1);
        self.rate = if desired.is_nan() {
            MIN_RATE
        } else {
            desired.clamp(MIN_RATE, MAX_RATE)
        };
        if self.unacknowledged == 0 {
            self.quota = 1.0;
        }
        self.max_unacknowledged = MAX_UNACKNOWLEDGED;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn view_is_a_rounded_square() {
        // дальность считается от края соседних чанков, поэтому по прямой виден и чанк на 5,
        // а дальний угол квадрата срезан
        assert!(is_visible((0, 0), 5, (5, 0)));
        assert!(is_visible((0, 0), 5, (5, 3)));
        assert!(!is_visible((0, 0), 5, (5, 5)));
        assert!(!is_visible((0, 0), 5, (6, 0)));
    }

    #[test]
    fn batches_go_nearest_first_and_wait_for_acknowledgement() {
        let mut t = Tracker::default();
        let change = t.set_view((0, 0), 3);
        assert!(change.removed.is_empty());
        for p in change.added {
            t.chunk_ready(p);
        }
        let first = t.next_batch();
        assert_eq!(first.len(), 9);
        assert!(first.iter().all(|p| p.0.abs() <= 1 && p.1.abs() <= 1));
        assert!(t.next_batch().is_empty(), "первый пакет еще не подтвержден");
        t.batch_received(64.0);
        assert!(t.next_batch().len() > 9);
    }

    #[test]
    fn chunks_ahead_are_held_but_not_sent() {
        let mut t = Tracker::default();
        t.set_view((0, 0), 3);
        let (added, removed) = t.set_ahead((4, 0), 3);
        assert!(removed.is_empty() && !added.is_empty());
        assert!(added.iter().all(|&p| t.holds(p) && !t.tracked.contains(&p)));
        t.chunk_ready(added[0]);
        assert_eq!(t.backlog().0, 0);
        // долетели: запас стал видимым и из него ушел
        t.set_view((4, 0), 3);
        let (again, gone) = t.set_ahead((4, 0), 3);
        assert!(again.is_empty());
        assert_eq!(gone.len(), added.len());
        assert!(t.held().count() == t.held().collect::<HashSet<_>>().len());
    }

    #[test]
    fn moving_away_forgets_only_sent_chunks() {
        let mut t = Tracker::default();
        for p in t.set_view((0, 0), 2).added {
            t.chunk_ready(p);
        }
        let sent = t.next_batch();
        let change = t.set_view((100, 0), 2);
        assert_eq!(change.forget.len(), sent.len());
        assert!(change.removed.len() > sent.len());
        assert!(t.next_batch().is_empty());
    }
}
