//! Постоянная служба генерации чанков: потоки живут все время, запросы приходят на ходу.
//!
//! Вызывающий просит полные чанки (`request`), отказывается от них (`release`) и сообщает, где
//! игроки (`set_focus`). Служба сама раскладывает запрос на задачи трех видов и выполняет их на
//! всех своих потоках, не блокируя вызывающего: чистые стадии чанка (шум, поверхность, карверы),
//! FEATURES с центром в чанке (пишет в 3x3) и свет (читает 3x3).
//!
//! Полному чанку нужны FEATURES всех центров на расстоянии Чебышева не больше 2 (ближние пишут в
//! сам чанк, дальние в соседей, от блоков которых зависит свет), а этим центрам нужны чистые стадии до
//! расстояния 3. Конфликтующие FEATURES (центры не дальше 2) идут строго в порядке постановки в
//! очередь, поэтому блоки определяются последовательностью вызовов и не зависят от числа потоков,
//! пока ничего не отменяется. Из готовых задач первой берется ближайшая к игрокам.
//!
//! Данные чанков пока не выгружаются: для этого нужно сохранение на диск, потому что FEATURES
//! соседей пишут и в недостроенные чанки.

use std::cmp::Reverse;
use std::collections::BinaryHeap;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};

use crate::features::level::ChunkData;
use crate::fxhash::FxHashMap;
use crate::light::ChunkLight;
use crate::pipeline::{Pipeline, footprint};

/// Координаты чанка `(x, z)`.
pub type ChunkPos = (i32, i32);

/// Готовый чанк: блоки окончательны, свет посчитан.
#[derive(Clone)]
pub struct FullChunk {
    pub pos: ChunkPos,
    pub chunk: Arc<ChunkData>,
    pub light: Arc<ChunkLight>,
}

#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum Stage {
    #[default]
    Idle,
    Queued,
    Running,
    Done,
}

#[derive(Default)]
struct Cell {
    /// Сколько раз чанк запрошен и еще не отпущен.
    tickets: u32,
    /// Скольким запрошенным чанкам нужны здесь чистые стадии и FEATURES.
    want_pre: u32,
    want_decor: u32,
    pre: Stage,
    decor: Stage,
    light: Stage,
    /// Порядковый номер задачи FEATURES: конфликтующие выполняются по нему.
    decor_seq: u64,
    /// Чего ждет FEATURES: чистых стадий в 3x3 и более ранних конфликтующих задач.
    decor_wait: u32,
    /// Сколько FEATURES в 5x5 еще не закончено.
    light_wait: u32,
    /// `None`, пока чанк не построен или взят задачей FEATURES.
    chunk: Option<Arc<ChunkData>>,
    full_light: Option<Arc<ChunkLight>>,
}

/// Вид задачи в порядке предпочтения при равном расстоянии: сначала то, что завершает чанк.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Kind {
    Light,
    Decorate,
    Pre,
}

/// Готовая к запуску задача. Порядок полей задает приоритет (меньше значит раньше).
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Ready {
    distance: u32,
    kind: Kind,
    seq: u64,
    pos: ChunkPos,
}

enum Job {
    Pre(ChunkPos),
    Decorate(ChunkPos, Vec<ChunkData>),
    Light(ChunkPos, Vec<Arc<ChunkData>>),
}

#[derive(Default)]
struct State {
    cells: FxHashMap<ChunkPos, Cell>,
    ready: BinaryHeap<Reverse<Ready>>,
    focus: Vec<ChunkPos>,
    next_seq: u64,
    /// Задачи в очереди и в работе.
    outstanding: usize,
    full: Vec<FullChunk>,
    commit_order: Vec<ChunkPos>,
    shutdown: bool,
    failed: bool,
}

fn distance(a: ChunkPos, b: ChunkPos) -> u32 {
    a.0.abs_diff(b.0).max(a.1.abs_diff(b.1))
}

/// Квадрат `(2r+1)^2` вокруг `c`.
fn square(c: ChunkPos, r: i32) -> impl Iterator<Item = ChunkPos> {
    (-r..=r).flat_map(move |dz| (-r..=r).map(move |dx| (c.0 + dx, c.1 + dz)))
}

impl State {
    fn distance_to_focus(&self, p: ChunkPos) -> u32 {
        self.focus
            .iter()
            .map(|&f| distance(f, p))
            .min()
            .unwrap_or(0)
    }

    fn cell(&mut self, p: ChunkPos) -> &mut Cell {
        self.cells.entry(p).or_default()
    }

    fn stage(&self, p: ChunkPos, pick: impl Fn(&Cell) -> Stage) -> Stage {
        self.cells.get(&p).map(pick).unwrap_or_default()
    }

    fn push(&mut self, kind: Kind, pos: ChunkPos, seq: u64) {
        let distance = self.distance_to_focus(pos);
        self.ready.push(Reverse(Ready {
            distance,
            kind,
            seq,
            pos,
        }));
    }

    fn take_seq(&mut self) -> u64 {
        self.next_seq += 1;
        self.next_seq
    }

    fn emit(&mut self, pos: ChunkPos) {
        let cell = &self.cells[&pos];
        let (Some(chunk), Some(light)) = (&cell.chunk, &cell.full_light) else {
            unreachable!("готовый чанк без блоков или света");
        };
        self.full.push(FullChunk {
            pos,
            chunk: chunk.clone(),
            light: light.clone(),
        });
    }

    fn add_ticket(&mut self, p: ChunkPos) {
        let cell = self.cell(p);
        cell.tickets += 1;
        if cell.tickets > 1 {
            if cell.light == Stage::Done {
                self.emit(p);
            }
            return;
        }
        for k in square(p, 3) {
            self.want_pre(k);
        }
        for c in square(p, 2) {
            self.want_decorate(c);
        }
        self.want_light(p);
    }

    fn want_pre(&mut self, k: ChunkPos) {
        let cell = self.cell(k);
        cell.want_pre += 1;
        if cell.pre == Stage::Idle {
            cell.pre = Stage::Queued;
            self.outstanding += 1;
            let seq = self.take_seq();
            self.push(Kind::Pre, k, seq);
        }
    }

    fn want_decorate(&mut self, c: ChunkPos) {
        let cell = self.cell(c);
        cell.want_decor += 1;
        if cell.decor != Stage::Idle {
            return;
        }
        let missing = footprint(c.0, c.1)
            .into_iter()
            .filter(|&k| self.stage(k, |c| c.pre) != Stage::Done)
            .count();
        let earlier = square(c, 2)
            .filter(|&n| n != c)
            .filter(|&n| matches!(self.stage(n, |c| c.decor), Stage::Queued | Stage::Running))
            .count();
        let seq = self.take_seq();
        let wait = (missing + earlier) as u32;
        let cell = self.cell(c);
        cell.decor = Stage::Queued;
        cell.decor_seq = seq;
        cell.decor_wait = wait;
        self.outstanding += 1;
        if wait == 0 {
            self.push(Kind::Decorate, c, seq);
        }
    }

    fn want_light(&mut self, p: ChunkPos) {
        match self.stage(p, |c| c.light) {
            Stage::Done => self.emit(p),
            Stage::Queued | Stage::Running => {}
            Stage::Idle => {
                let wait = square(p, 2)
                    .filter(|&c| self.stage(c, |c| c.decor) != Stage::Done)
                    .count() as u32;
                let cell = self.cell(p);
                cell.light = Stage::Queued;
                cell.light_wait = wait;
                self.outstanding += 1;
                if wait == 0 {
                    let seq = self.take_seq();
                    self.push(Kind::Light, p, seq);
                }
            }
        }
    }

    fn drop_ticket(&mut self, p: ChunkPos) {
        let Some(cell) = self.cells.get_mut(&p) else {
            return;
        };
        if cell.tickets == 0 {
            return;
        }
        cell.tickets -= 1;
        if cell.tickets > 0 {
            return;
        }
        if cell.light == Stage::Queued {
            cell.light = Stage::Idle;
            self.outstanding -= 1;
        }
        self.full.retain(|f| f.pos != p);
        // Сначала FEATURES, потом чистые стадии, которых они ждали.
        for c in square(p, 2) {
            let cell = self.cell(c);
            cell.want_decor -= 1;
            if cell.want_decor == 0 && cell.decor == Stage::Queued {
                cell.decor = Stage::Idle;
                let seq = cell.decor_seq;
                self.outstanding -= 1;
                self.unblock_later(c, seq);
            }
        }
        for k in square(p, 3) {
            let cell = self.cell(k);
            cell.want_pre -= 1;
            if cell.want_pre == 0 && cell.pre == Stage::Queued {
                cell.pre = Stage::Idle;
                self.outstanding -= 1;
            }
        }
    }

    /// Задача FEATURES `c` с номером `seq` закончена или отменена: более поздние соседи ее больше
    /// не ждут.
    fn unblock_later(&mut self, c: ChunkPos, seq: u64) {
        for n in square(c, 2).filter(|&n| n != c) {
            let Some(cell) = self.cells.get_mut(&n) else {
                continue;
            };
            if cell.decor == Stage::Queued && cell.decor_seq > seq {
                cell.decor_wait -= 1;
                if cell.decor_wait == 0 {
                    let seq = cell.decor_seq;
                    self.push(Kind::Decorate, n, seq);
                }
            }
        }
    }

    /// Следующая задача по приоритету; записи об отмененных и уже взятых пропускаются.
    fn pop(&mut self) -> Option<Job> {
        while let Some(Reverse(r)) = self.ready.pop() {
            let cell = self.cells.get_mut(&r.pos).expect("задача без чанка");
            match r.kind {
                Kind::Pre if cell.pre == Stage::Queued => {
                    cell.pre = Stage::Running;
                    return Some(Job::Pre(r.pos));
                }
                Kind::Decorate
                    if cell.decor == Stage::Queued
                        && cell.decor_wait == 0
                        && cell.decor_seq == r.seq =>
                {
                    cell.decor = Stage::Running;
                    self.commit_order.push(r.pos);
                    let chunks = footprint(r.pos.0, r.pos.1)
                        .into_iter()
                        .map(|k| {
                            let shared = self.cell(k).chunk.take().expect("чанк 3x3 отсутствует");
                            // После света своей области чанк раздается читателям и FEATURES его
                            // больше не берут, поэтому здесь ссылка всегда одна.
                            Arc::into_inner(shared).expect("чанк читают во время FEATURES")
                        })
                        .collect();
                    return Some(Job::Decorate(r.pos, chunks));
                }
                Kind::Light if cell.light == Stage::Queued && cell.light_wait == 0 => {
                    cell.light = Stage::Running;
                    let chunks = footprint(r.pos.0, r.pos.1)
                        .into_iter()
                        .map(|k| self.cells[&k].chunk.clone().expect("чанк 3x3 отсутствует"))
                        .collect();
                    return Some(Job::Light(r.pos, chunks));
                }
                _ => {}
            }
        }
        None
    }

    fn finish_pre(&mut self, k: ChunkPos, chunk: ChunkData) {
        let cell = self.cell(k);
        cell.pre = Stage::Done;
        cell.chunk = Some(Arc::new(chunk));
        self.outstanding -= 1;
        for c in square(k, 1) {
            let Some(cell) = self.cells.get_mut(&c) else {
                continue;
            };
            if cell.decor == Stage::Queued {
                cell.decor_wait -= 1;
                if cell.decor_wait == 0 {
                    let seq = cell.decor_seq;
                    self.push(Kind::Decorate, c, seq);
                }
            }
        }
    }

    fn finish_decorate(&mut self, c: ChunkPos, chunks: Vec<ChunkData>) {
        for chunk in chunks {
            let pos = (chunk.x, chunk.z);
            self.cell(pos).chunk = Some(Arc::new(chunk));
        }
        let cell = self.cell(c);
        cell.decor = Stage::Done;
        let seq = cell.decor_seq;
        self.outstanding -= 1;
        self.unblock_later(c, seq);
        for p in square(c, 2) {
            let Some(cell) = self.cells.get_mut(&p) else {
                continue;
            };
            if cell.light == Stage::Queued {
                cell.light_wait -= 1;
                if cell.light_wait == 0 {
                    let seq = self.take_seq();
                    self.push(Kind::Light, p, seq);
                }
            }
        }
    }

    fn finish_light(&mut self, p: ChunkPos, light: ChunkLight) {
        let cell = self.cell(p);
        cell.light = Stage::Done;
        cell.full_light = Some(Arc::new(light));
        let wanted = cell.tickets > 0;
        self.outstanding -= 1;
        if wanted {
            self.emit(p);
        }
    }

    fn refocus(&mut self, focus: &[ChunkPos]) {
        self.focus = focus.to_vec();
        let queued: Vec<Ready> = std::mem::take(&mut self.ready)
            .into_iter()
            .map(|Reverse(r)| r)
            .collect();
        for r in queued {
            self.push(r.kind, r.pos, r.seq);
        }
    }
}

#[derive(Default)]
struct Shared {
    state: Mutex<State>,
    /// Появилась готовая задача или пора выходить.
    work: Condvar,
    /// Появился готовый чанк или кончилась работа.
    done: Condvar,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Останавливает потоки, когда работа с службой закончена (в том числе паникой).
struct StopOnDrop<'a>(&'a Shared);

impl Drop for StopOnDrop<'_> {
    fn drop(&mut self) {
        self.0.lock().shutdown = true;
        self.0.work.notify_all();
    }
}

/// Паника потока не должна оставить вызывающего ждать чанк, которого не будет.
struct FailOnPanic<'a>(&'a Shared);

impl Drop for FailOnPanic<'_> {
    fn drop(&mut self) {
        if std::thread::panicking() {
            self.0.lock().failed = true;
            self.0.work.notify_all();
            self.0.done.notify_all();
        }
    }
}

/// Доступ к работающей службе (см. [`Pipeline::serve`]).
pub struct ChunkService<'s> {
    shared: &'s Shared,
}

impl ChunkService<'_> {
    /// Просит полные чанки. Повторный запрос того же чанка добавляет ему билет; уже готовый чанк
    /// выдается снова.
    pub fn request(&self, chunks: &[ChunkPos]) {
        let mut st = self.shared.lock();
        let mut ordered = chunks.to_vec();
        ordered.sort_by_key(|&p| (st.distance_to_focus(p), p));
        for p in ordered {
            st.add_ticket(p);
        }
        drop(st);
        self.shared.work.notify_all();
        self.shared.done.notify_all();
    }

    /// Снимает по билету. Когда чанк больше никому не нужен, еще не начатая ради него работа
    /// отменяется.
    pub fn release(&self, chunks: &[ChunkPos]) {
        let mut st = self.shared.lock();
        for &p in chunks {
            st.drop_ticket(p);
        }
        drop(st);
        self.shared.work.notify_all();
        self.shared.done.notify_all();
    }

    /// Чанки, в которых стоят игроки: от них считается приоритет задач.
    pub fn set_focus(&self, players: &[ChunkPos]) {
        self.shared.lock().refocus(players);
    }

    /// Забирает готовые чанки, не дожидаясь остальных.
    pub fn poll(&self) -> Vec<FullChunk> {
        self.take(|_| false)
    }

    /// Ждет хотя бы один готовый чанк; пусто, если работы не осталось.
    pub fn wait(&self) -> Vec<FullChunk> {
        self.take(|st| st.full.is_empty() && st.outstanding > 0)
    }

    /// Ждет окончания всей поставленной работы.
    pub fn wait_idle(&self) -> Vec<FullChunk> {
        self.take(|st| st.outstanding > 0)
    }

    fn take(&self, keep_waiting: impl Fn(&State) -> bool) -> Vec<FullChunk> {
        let mut st = self.shared.lock();
        loop {
            assert!(!st.failed, "поток генерации чанков упал");
            if !keep_waiting(&st) {
                return std::mem::take(&mut st.full);
            }
            st = self
                .shared
                .done
                .wait(st)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }

    /// Порядок, в котором запускались FEATURES: последовательная генерация в этом порядке дает те
    /// же блоки.
    pub fn commit_order(&self) -> Vec<ChunkPos> {
        self.shared.lock().commit_order.clone()
    }
}

impl Pipeline<'_> {
    /// Держит службу генерации на `threads` потоках, пока выполняется `f`. Незаконченная к концу
    /// `f` работа бросается.
    pub fn serve<R>(&self, threads: usize, f: impl FnOnce(&ChunkService) -> R) -> R {
        let shared = Shared::default();
        std::thread::scope(|scope| {
            let _stop = StopOnDrop(&shared);
            for _ in 0..threads.max(1) {
                scope.spawn(|| worker(self, &shared));
            }
            f(&ChunkService { shared: &shared })
        })
    }
}

fn worker(pipeline: &Pipeline, shared: &Shared) {
    let _fail = FailOnPanic(shared);
    let generator = pipeline.generator();
    loop {
        let job = {
            let mut st = shared.lock();
            loop {
                if st.shutdown || st.failed {
                    return;
                }
                if let Some(job) = st.pop() {
                    break job;
                }
                st = shared.work.wait(st).unwrap_or_else(PoisonError::into_inner);
            }
        };
        let st = match job {
            Job::Pre((x, z)) => {
                let chunk = pipeline.pre_features_with(generator.as_ref(), x, z);
                let mut st = shared.lock();
                st.finish_pre((x, z), chunk);
                st
            }
            Job::Decorate(c, chunks) => {
                let chunks = pipeline.decorate(generator.as_ref(), c, chunks);
                let mut st = shared.lock();
                st.finish_decorate(c, chunks);
                st
            }
            Job::Light(p, chunks) => {
                let region = pipeline.gather_light(chunks.iter().map(|c| &**c));
                drop(chunks);
                let light = pipeline.light(&region);
                let mut st = shared.lock();
                st.finish_light(p, light);
                st
            }
        };
        let (more, progress) = (st.ready.len(), !st.full.is_empty() || st.outstanding == 0);
        drop(st);
        // Одну из новых задач возьмет этот же поток, остальных надо разбудить.
        if more > 1 {
            shared.work.notify_all();
        }
        if progress {
            shared.done.notify_all();
        }
    }
}
