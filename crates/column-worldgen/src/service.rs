//! Постоянная служба генерации чанков: потоки живут все время, запросы приходят на ходу.
//!
//! Вызывающий просит полные чанки (`request`), отказывается от них (`release`) и сообщает, где
//! игроки и куда они летят (`set_focus`). Служба сама раскладывает запрос на задачи трех видов и выполняет их на
//! всех своих потоках, не блокируя вызывающего: чистые стадии чанка (шум, поверхность, карверы),
//! FEATURES с центром в чанке (пишет в 3x3) и свет (читает 3x3).
//!
//! Полному чанку нужны FEATURES всех центров на расстоянии Чебышева не больше 2 (ближние пишут в
//! сам чанк, дальние в соседей, от блоков которых зависит свет), а этим центрам нужны чистые стадии до
//! расстояния 3. Конфликтующие FEATURES (центры не дальше 2) идут строго в порядке постановки в
//! очередь, поэтому блоки определяются последовательностью вызовов и не зависят от числа потоков,
//! пока ничего не отменяется. Из готовых задач первой берется ближайшая к игрокам.
//!
//! С хранилищем ([`ChunkStore`]) задача чистых стадий сначала пробует прочитать чанк, поэтому
//! сохраненный чанк не строится заново. Ненужные чанки выгружает [`ChunkService::unload`],
//! измененные уходят в хранилище, в том числе недостроенные: FEATURES соседей уже могли в них
//! писать. Без хранилища ничего не выгружается.
//!
//! Изменения блоков идут через [`ChunkService::edit`]: правка готовых чанков 3x3 вместе с
//! пересчетом их света. Отложенные тики готовых чанков служба держит в [`Ticks`] и отдает в
//! порядке выполнения через [`ChunkService::due_ticks`]. Фичи вне генерации (деревья из
//! саженцев) идут через [`ChunkService::feature_edit`].

use std::cmp::Reverse;
use std::collections::{BTreeMap, BinaryHeap, VecDeque};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use crate::biome_source::{obfuscate_seed, zoom_quart};
use crate::blocks::StateId;
use crate::dimension::Dimension;
use crate::features::growth;
use crate::features::level::Heightmap;
use crate::features::level::{
    BlockData, BlockEvent, BlockRules, BlockView, ChunkData, FeatureLevel, Live, Moving,
    MovingList, Primed, ShapeRules, Sound, Toggles, Updates, flag,
};
use crate::features::providers::Vertical;
use crate::fxhash::{FxHashMap, FxHashSet};
use crate::light::{self, Change, ChunkLight, Sections, Window};
use crate::nbt::Tag;
use crate::pipeline::{Pipeline, footprint};
use crate::ticks::{self, TickPos, Ticks};

/// Координаты чанка `(x, z)`.
pub type ChunkPos = (i32, i32);

/// Готовый чанк: блоки окончательны, свет посчитан.
#[derive(Clone)]
pub struct FullChunk {
    pub pos: ChunkPos,
    pub chunk: Arc<ChunkData>,
    pub light: Arc<ChunkLight>,
}

/// Постоянное хранилище чанков.
pub trait ChunkStore: Sync {
    /// Сохраненный чанк, если он есть. Вызывается из потоков генерации вместо чистых стадий.
    fn load(&self, pos: ChunkPos) -> Option<StoredChunk>;

    /// Принимает чанк на сохранение. Вызывается под замком службы, поэтому должна только поставить
    /// чанк в очередь, а следующий `load` этой позиции обязан вернуть уже эту версию.
    fn save(&self, chunk: StoredChunk);
}

/// Чанк с тем, что нужно для продолжения генерации: в таком виде он сохраняется и загружается.
#[derive(Clone)]
pub struct StoredChunk {
    pub chunk: ChunkData,
    /// FEATURES с центром в этом чанке уже выполнены.
    pub decorated: bool,
    /// Свет готового чанка; `None`, пока не посчитан.
    pub light: Option<ChunkLight>,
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
    /// Изменен после загрузки и еще не отдан в хранилище.
    dirty: bool,
    /// Билет выдан готовому чанку: соседи ради него не заказывались.
    alone: bool,
    /// Сколько проходов выгрузки подряд чанк никому не нужен.
    idle: u32,
}

impl Cell {
    /// Никому не нужен и не участвует в задачах.
    fn unneeded(&self) -> bool {
        self.tickets == 0
            && self.want_pre == 0
            && self.want_decor == 0
            && ![self.pre, self.decor, self.light].contains(&Stage::Running)
            // блоки взяты задачей FEATURES соседа
            && !(self.pre == Stage::Done && self.chunk.is_none())
    }
}

/// Вид задачи в порядке предпочтения при равном расстоянии: сначала то, что завершает чанк.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Kind {
    Light,
    Decorate,
    Pre,
}

impl Kind {
    /// Как далеко от задачи стоят чанки, что ее ждут: свет нужен своему чанку, FEATURES чанкам
    /// на расстоянии до 2, чистые стадии до 3.
    fn reach(self) -> u64 {
        match self {
            Kind::Light => 0,
            Kind::Decorate => 2,
            Kind::Pre => 3,
        }
    }
}

/// Готовая к запуску задача. Порядок полей задает приоритет (меньше значит раньше).
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Ready {
    urgency: u32,
    kind: Kind,
    seq: u64,
    pos: ChunkPos,
}

enum Job {
    Pre(ChunkPos),
    Decorate(ChunkPos, Vec<ChunkData>),
    Light(ChunkPos, Vec<Arc<ChunkData>>),
}

/// Сколько заняли задачи одного вида.
#[derive(Clone, Copy, Default)]
pub struct JobTime {
    pub count: u32,
    pub total: Duration,
    pub worst: Duration,
}

impl JobTime {
    fn add(&mut self, time: Duration) {
        self.count += 1;
        self.total += time;
        self.worst = self.worst.max(time);
    }
}

/// Виды задач в [`Load::jobs`].
const READ: usize = 0;
const TERRAIN: usize = 1;
const DECORATE: usize = 2;
const LIGHT: usize = 3;
const COMMIT: usize = 4;

/// Загрузка службы для замеров: очередь и время задач с прошлого опроса.
#[derive(Clone, Copy, Default)]
pub struct Load {
    /// Чтение с диска, рельеф, декорации, свет и запись результата под замком.
    pub jobs: [JobTime; 5],
    pub queued: usize,
    pub running: usize,
    pub outstanding: usize,
}

#[derive(Default)]
struct State {
    jobs: [JobTime; 5],
    cells: FxHashMap<ChunkPos, Cell>,
    ready: BinaryHeap<Reverse<Ready>>,
    /// По игроку: где он и куда летит; у стоящего это одна и та же клетка.
    focus: Vec<(ChunkPos, ChunkPos)>,
    next_seq: u64,
    /// Где искать ждущие FEATURES при смене курса; взятые и отмененные выпадают тогда же.
    decorating: FxHashSet<ChunkPos>,
    /// Задачи в очереди и в работе.
    outstanding: usize,
    full: Vec<FullChunk>,
    commit_order: Vec<ChunkPos>,
    /// Отложенные тики готовых чанков: блоков и жидкостей, очереди раздельные.
    ticks: Ticks,
    fluids: Ticks,
    /// Выключения красных факелов за последние 60 тиков.
    toggles: Toggles,
    /// Тики блоков, набранные на этот игровой тик и еще не выполненные.
    due: FxHashSet<((i32, i32, i32), u32)>,
    /// Едущие блоки поршней.
    moving: MovingList,
    /// Номер последней записи в `moving`.
    moved: u64,
    /// Готовые чанки, чьи едущие блоки еще не подняты из данных.
    asleep: Vec<ChunkPos>,
    /// События блоков, ждущие своей очереди.
    block_events: BlockEvents,
    /// Время суток для правок (`BlockView::day_time`).
    day_time: i64,
    /// Уровни дождя и грозы для правок (`BlockView::weather`).
    weather: (f32, f32),
    /// Правила игры, от которых зависят блоки.
    rules: BlockRules,
    /// Задачи, взятые потоками и еще не законченные.
    running: usize,
    /// Новые задачи не выдаются: служба закрывается.
    closing: bool,
    shutdown: bool,
    failed: bool,
}

/// Очередь событий блоков: в порядке поступления, одинаковое событие стоит в ней один раз.
#[derive(Default)]
struct BlockEvents {
    queue: VecDeque<BlockEvent>,
    waiting: FxHashSet<BlockEvent>,
}

impl BlockEvents {
    fn push(&mut self, event: BlockEvent) {
        if self.waiting.insert(event) {
            self.queue.push_back(event);
        }
    }

    fn pop(&mut self) -> Option<BlockEvent> {
        let event = self.queue.pop_front()?;
        self.waiting.remove(&event);
        Some(event)
    }
}

/// Кладет в чанк то, что ждет в очередях, перед сохранением.
fn pack_ticks(ticks: &Ticks, fluids: &Ticks, pos: ChunkPos, chunk: &mut ChunkData) {
    if let Some(ticks) = ticks.pack(pos) {
        chunk.block_ticks = ticks;
    }
    if let Some(ticks) = fluids.pack(pos) {
        chunk.fluid_ticks = ticks;
    }
}

/// Данные едущего блока в том виде, в каком их хранит ваниль.
fn moving_tag(data: &BlockData, moving: &Moving) -> Tag {
    let text = data.reg.format_state(moving.state);
    let (name, rest) = text.split_once('[').unwrap_or((&text, ""));
    let mut state = vec![("Name".to_string(), Tag::String(name.to_string()))];
    let properties: Vec<_> = rest
        .trim_end_matches(']')
        .split(',')
        .filter_map(|p| p.split_once('='))
        .map(|(k, v)| (k.to_string(), Tag::String(v.to_string())))
        .collect();
    if !properties.is_empty() {
        state.push(("Properties".to_string(), Tag::Compound(properties)));
    }
    Tag::Compound(vec![
        ("blockState".to_string(), Tag::Compound(state)),
        ("facing".to_string(), Tag::Int(moving.facing.into())),
        ("progress".to_string(), Tag::Float(moving.previous)),
        ("extending".to_string(), Tag::Byte(moving.extending.into())),
        ("source".to_string(), Tag::Byte(moving.source.into())),
    ])
}

/// Едущий блок из сохраненных данных.
fn read_moving(data: &BlockData, tag: &Tag) -> Option<Moving> {
    let saved = tag.get("blockState")?;
    let mut state = data.reg.default_state(saved.get("Name")?.as_str()?)?;
    if let Some(Tag::Compound(properties)) = saved.get("Properties") {
        for (name, value) in properties {
            state = data.reg.with_property(state, name, value.as_str()?)?;
        }
    }
    let flag = |name| tag.get(name).and_then(Tag::as_int).unwrap_or(0) != 0;
    let progress = match tag.get("progress") {
        Some(&Tag::Float(v)) => v,
        _ => 0.0,
    };
    Some(Moving {
        state,
        facing: tag.get("facing").and_then(Tag::as_int).unwrap_or(0) as u8,
        progress,
        previous: progress,
        extending: flag("extending"),
        source: flag("source"),
        ticked: 0,
        number: 0,
    })
}

/// Срочность чанка `p` для игрока, который сейчас в `from` и летит к `to`: чем меньше, тем раньше.
/// Это расстояние до игрока, где отход от пути полета стоит втрое дороже движения вдоль него,
/// чтобы впереди летящего чанки не кончались, даже когда генерация не успевает за всем кругом.
/// У стоящего (`from == to`) порядок обычный, кольцами.
///
/// `reach` нужен задачам, без которых не достроить чанки вокруг: они спешат так же, как самый
/// нужный чанк на расстоянии до `reach` от них, иначе он ждал бы соседей из конца очереди.
fn urgency((from, to): (ChunkPos, ChunkPos), p: ChunkPos, reach: u64) -> u32 {
    let path = (i64::from(to.0 - from.0), i64::from(to.1 - from.1));
    let rel = (i64::from(p.0 - from.0), i64::from(p.1 - from.1));
    let length = path.0 * path.0 + path.1 * path.1;
    // ближайшая к чанку клетка курса: он продолжается и за точку `to`
    let (mut x, mut z) = (0, 0);
    if length > 0 {
        let along = (rel.0 * path.0 + rel.1 * path.1).max(0);
        x = (path.0 * along + length / 2).div_euclid(length);
        z = (path.1 * along + length / 2).div_euclid(length);
    }
    let aside = (rel.0 - x).unsigned_abs().max((rel.1 - z).unsigned_abs());
    let away = rel.0.unsigned_abs().max(rel.1.unsigned_abs());
    (away.saturating_sub(reach) + 2 * aside.saturating_sub(reach)) as u32
}

/// Номер FEATURES на время перенумерации: место в порядке еще не назначено.
const UNNUMBERED: u64 = u64::MAX;

/// Квадрат `(2r+1)^2` вокруг `c`.
fn square(c: ChunkPos, r: i32) -> impl Iterator<Item = ChunkPos> {
    (-r..=r).flat_map(move |dz| (-r..=r).map(move |dx| (c.0 + dx, c.1 + dz)))
}

impl State {
    fn urgency(&self, p: ChunkPos, reach: u64) -> u32 {
        self.focus
            .iter()
            .map(|&f| urgency(f, p, reach))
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
        let urgency = self.urgency(pos, kind.reach());
        self.ready.push(Reverse(Ready {
            urgency,
            kind,
            seq,
            pos,
        }));
    }

    /// Срочность первой задачи в очереди: близость, вид и номер.
    fn head(&self) -> Option<(u32, Kind, u64)> {
        let first = self.ready.peek().filter(|_| !self.closing);
        first.map(|Reverse(r)| (r.urgency, r.kind, r.seq))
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
        if cell.light == Stage::Done {
            // Готовый чанк окончателен: соседи ради него не нужны.
            cell.alone = true;
            self.emit(p);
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
        self.cell(c).decor = Stage::Queued;
        self.decorating.insert(c);
        self.outstanding += 1;
        self.number_decorate(c);
    }

    /// Дает ждущим FEATURES очередной номер и считает, чего они ждут: чистых стадий в 3x3 и
    /// конфликтующих задач, что уже выполняются или получили номер раньше.
    fn number_decorate(&mut self, c: ChunkPos) {
        let missing = footprint(c.0, c.1)
            .into_iter()
            .filter(|&k| self.stage(k, |c| c.pre) != Stage::Done)
            .count();
        let earlier = square(c, 2)
            .filter(|&n| n != c)
            .filter(|n| {
                self.cells.get(n).is_some_and(|x| {
                    x.decor == Stage::Running
                        || x.decor == Stage::Queued && x.decor_seq != UNNUMBERED
                })
            })
            .count();
        let seq = self.take_seq();
        let wait = (missing + earlier) as u32;
        let cell = self.cell(c);
        cell.decor_seq = seq;
        cell.decor_wait = wait;
        if wait == 0 {
            self.push(Kind::Decorate, c, seq);
        }
    }

    /// Нумерует ждущие FEATURES заново по нынешней срочности. Иначе после смены курса нужная
    /// сейчас задача стояла бы за соседней, поставленной раньше и уже никому не срочной.
    fn renumber_decorations(&mut self) {
        let cells = &self.cells;
        self.decorating
            .retain(|c| cells.get(c).is_some_and(|x| x.decor == Stage::Queued));
        let mut order: Vec<(u32, u64, ChunkPos)> = self
            .decorating
            .iter()
            .map(|&c| {
                let urgency = self.urgency(c, Kind::Decorate.reach());
                (urgency, self.cells[&c].decor_seq, c)
            })
            .collect();
        order.sort_unstable();
        for &(.., c) in &order {
            self.cell(c).decor_seq = UNNUMBERED;
        }
        for &(.., c) in &order {
            self.number_decorate(c);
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
        let alone = std::mem::take(&mut cell.alone);
        self.full.retain(|f| f.pos != p);
        if !alone {
            self.cancel_plan(p);
        }
    }

    /// Снимает все, что заказано ради чанка `p`.
    fn cancel_plan(&mut self, p: ChunkPos) {
        let cell = self.cell(p);
        if cell.light == Stage::Queued {
            cell.light = Stage::Idle;
            self.outstanding -= 1;
        }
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
        if self.closing {
            return None;
        }
        while let Some(Reverse(r)) = self.ready.pop() {
            // Запись об отмененной задаче могла пережить выгрузку чанка.
            let Some(cell) = self.cells.get_mut(&r.pos) else {
                continue;
            };
            match r.kind {
                Kind::Pre if cell.pre == Stage::Queued => {
                    cell.pre = Stage::Running;
                    self.running += 1;
                    return Some(Job::Pre(r.pos));
                }
                Kind::Decorate
                    if cell.decor == Stage::Queued
                        && cell.decor_wait == 0
                        && cell.decor_seq == r.seq =>
                {
                    cell.decor = Stage::Running;
                    self.running += 1;
                    self.commit_order.push(r.pos);
                    let chunks = footprint(r.pos.0, r.pos.1)
                        .into_iter()
                        .map(|k| {
                            let cell = self.cell(k);
                            // Готовый чанк не меняется. Задача соседа может дойти до него только
                            // если на диске остался несогласованный набор: тогда она получает копию.
                            if cell.light == Stage::Done {
                                let shared = cell.chunk.as_ref().expect("чанк 3x3 отсутствует");
                                return ChunkData::clone(shared);
                            }
                            let shared = cell.chunk.take().expect("чанк 3x3 отсутствует");
                            Arc::into_inner(shared).expect("чанк читают во время FEATURES")
                        })
                        .collect();
                    return Some(Job::Decorate(r.pos, chunks));
                }
                Kind::Light if cell.light == Stage::Queued && cell.light_wait == 0 => {
                    cell.light = Stage::Running;
                    self.running += 1;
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

    /// Чистые стадии чанка `k` готовы: построены только что (`fresh`) или прочитаны из хранилища
    /// вместе с тем, что с чанком успели сделать дальше.
    fn finish_pre(&mut self, k: ChunkPos, got: StoredChunk, fresh: bool) {
        let cell = self.cell(k);
        cell.pre = Stage::Done;
        cell.chunk = Some(Arc::new(got.chunk));
        cell.dirty = fresh;
        self.outstanding -= 1;
        if got.decorated {
            self.mark_decorated(k);
        }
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
        if let Some(light) = got.light {
            let cell = self.cell(k);
            // Запрошенный чанк оказался готовым: соседи ради него не нужны.
            if cell.tickets > 0 && !cell.alone {
                cell.alone = true;
                self.cancel_plan(k);
            }
            self.mark_lit(k, light);
        }
    }

    /// FEATURES с центром `c` больше не нужны: выполнены сейчас или раньше.
    fn mark_decorated(&mut self, c: ChunkPos) {
        let cell = self.cell(c);
        let was = std::mem::replace(&mut cell.decor, Stage::Done);
        let seq = cell.decor_seq;
        if matches!(was, Stage::Queued | Stage::Running) {
            self.outstanding -= 1;
            self.unblock_later(c, seq);
        }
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

    fn mark_lit(&mut self, p: ChunkPos, light: ChunkLight) {
        let cell = self.cell(p);
        let was = std::mem::replace(&mut cell.light, Stage::Done);
        cell.full_light = Some(Arc::new(light));
        let wanted = cell.tickets > 0;
        if matches!(was, Stage::Queued | Stage::Running) {
            self.outstanding -= 1;
        }
        if let Some(chunk) = self.cells[&p].chunk.clone() {
            self.ticks.load(p, &chunk.block_ticks);
            self.fluids.load(p, &chunk.fluid_ticks);
            if !chunk.block_entity_nbt.is_empty() {
                self.asleep.push(p);
            }
        }
        if wanted {
            self.emit(p);
        }
    }

    /// Едущие блоки из данных готового чанка снова встают в очередь шагов.
    fn wake_moving(&mut self, data: &BlockData, p: ChunkPos) {
        let Some(chunk) = self.cells.get(&p).and_then(|c| c.chunk.clone()) else {
            return;
        };
        let mut found: Vec<_> = chunk
            .block_entity_nbt
            .iter()
            .filter_map(|(&pos, tag)| Some((pos, read_moving(data, tag)?)))
            .collect();
        found.sort_by_key(|&(pos, _)| pos);
        for (pos, mut moving) in found {
            if !self.moving.iter().any(|(at, _)| *at == pos) {
                self.moved += 1;
                moving.number = self.moved;
                self.moving.push((pos, moving));
            }
        }
    }

    fn finish_decorate(&mut self, c: ChunkPos, chunks: Vec<ChunkData>) {
        for chunk in chunks {
            let cell = self.cell((chunk.x, chunk.z));
            if cell.light != Stage::Done {
                cell.chunk = Some(Arc::new(chunk));
                cell.dirty = true;
            }
        }
        self.cell(c).dirty = true;
        self.mark_decorated(c);
    }

    fn finish_light(&mut self, p: ChunkPos, light: ChunkLight) {
        self.cell(p).dirty = true;
        self.mark_lit(p, light);
    }

    /// Чанки с изменившимися тиками надо сохранить заново.
    fn mark_ticked(&mut self) {
        let changed = self.ticks.take_changed();
        for pos in changed.into_iter().chain(self.fluids.take_changed()) {
            if let Some(cell) = self.cells.get_mut(&pos) {
                cell.dirty = true;
            }
        }
    }

    fn unload(&mut self, grace: u32, limit: usize, store: &dyn ChunkStore) -> usize {
        self.mark_ticked();
        let mut drop = Vec::new();
        for (&pos, cell) in &mut self.cells {
            if !cell.unneeded() {
                cell.idle = 0;
            } else if cell.idle >= grace {
                // не влезшие в порцию ждут следующего прохода
                if drop.len() < limit {
                    drop.push(pos);
                }
            } else {
                cell.idle += 1;
            }
        }
        for &pos in &drop {
            let Some(cell) = self.cells.remove(&pos) else {
                continue;
            };
            if let Some(chunk) = cell.chunk.filter(|_| cell.dirty) {
                let mut chunk = Arc::unwrap_or_clone(chunk);
                pack_ticks(&self.ticks, &self.fluids, pos, &mut chunk);
                store.save(StoredChunk {
                    chunk,
                    decorated: cell.decor == Stage::Done,
                    light: cell.full_light.map(Arc::unwrap_or_clone),
                });
            }
            self.ticks.unload(pos);
            self.fluids.unload(pos);
            // сами блоки остаются в данных чанка и поедут, когда он вернется
            self.moving.retain(|((x, _, z), _)| (x >> 4, z >> 4) != pos);
        }
        drop.len()
    }

    /// Отдает в хранилище копии не более чем `limit` измененных чанков.
    fn save_dirty(&mut self, limit: usize, store: &dyn ChunkStore) -> usize {
        self.mark_ticked();
        let mut saved = 0;
        for (&pos, cell) in &mut self.cells {
            if saved == limit {
                break;
            }
            // Чанк, взятый задачей FEATURES, останется измененным до следующего раза.
            let Some(chunk) = cell.chunk.as_ref().filter(|_| cell.dirty) else {
                continue;
            };
            let mut chunk = ChunkData::clone(chunk);
            pack_ticks(&self.ticks, &self.fluids, pos, &mut chunk);
            store.save(StoredChunk {
                chunk,
                decorated: cell.decor == Stage::Done,
                light: cell.full_light.as_deref().cloned(),
            });
            cell.dirty = false;
            saved += 1;
        }
        saved
    }

    fn refocus(&mut self, focus: &[(ChunkPos, ChunkPos)]) {
        self.focus = focus.to_vec();
        let queued: Vec<Ready> = std::mem::take(&mut self.ready)
            .into_iter()
            .map(|Reverse(r)| r)
            .collect();
        for r in queued {
            // FEATURES расставляются ниже заново
            if r.kind != Kind::Decorate {
                self.push(r.kind, r.pos, r.seq);
            }
        }
        self.renumber_decorations();
    }
}

/// Правка готовых чанков области 3x3: читать можно всю область. Писать дальше блока от
/// центрального чанка можно, если готова и окрестность соседа: свет там считается в ее окне.
pub struct EditView<'d> {
    data: &'d BlockData,
    dimension: &'static Dimension,
    min_y: i32,
    center: ChunkPos,
    chunks: [Arc<ChunkData>; 9],
    /// Свет тех же чанков до правки.
    light: [Arc<ChunkLight>; 9],
    /// Измененные позиции и состояния, что были там до правки.
    changes: Vec<((i32, i32, i32), StateId)>,
    /// Позиции из `changes`.
    seen: FxHashSet<(i32, i32, i32)>,
    ticks: &'d mut Ticks,
    fluids: &'d mut Ticks,
    day_time: i64,
    events: Vec<LevelEvent>,
    sounds: Vec<Sound>,
    tnt: Vec<Primed>,
    dispensed: Vec<(i32, i32, i32)>,
    commanded: Vec<((i32, i32, i32), bool)>,
    spilled: Vec<Spilled>,
    destroyed: Vec<Destroyed>,
    /// Где стоят игроки, если огню разрешено расходиться только рядом с ними.
    players: Option<Vec<[f64; 3]>>,
    /// Уровни дождя и грозы.
    weather: (f32, f32),
    rules: BlockRules,
    /// Зерно размытия границ биомов.
    zoom_seed: i64,
    updates: Updates,
    toggles: &'d mut Toggles,
    /// Тики блоков, набранные на этот игровой тик и еще не выполненные.
    due: &'d mut FxHashSet<((i32, i32, i32), u32)>,
    moving: &'d mut MovingList,
    moved: &'d mut u64,
    block_events: &'d mut BlockEvents,
    /// Правка идет из тиков мира.
    in_tick: bool,
    /// В каких чанках области можно писать дальше блока от центрального; выясняется, когда туда
    /// впервые пишут: обычной правке это не нужно.
    writable: [Option<bool>; 9],
    cells: &'d FxHashMap<ChunkPos, Cell>,
}

impl EditView<'_> {
    /// Ограничивает распространение огня окрестностью игроков.
    pub fn set_players(&mut self, players: Vec<[f64; 3]>) {
        self.players = Some(players);
    }

    /// Данные блока-сущности в позиции, если у него есть хоть какие-то.
    pub fn block_entity(&self, pos: (i32, i32, i32)) -> Option<Arc<Tag>> {
        let chunk = &self.chunks[self.slot(pos.0, pos.2)?];
        chunk.block_entity_nbt.get(&pos).cloned()
    }

    /// Правка делается из тиков мира, от этого зависит, как поршень убирается.
    pub fn set_in_tick(&mut self) {
        self.in_tick = true;
    }

    /// Набранный тик блока начал выполняться.
    pub fn ran_tick(&mut self, pos: (i32, i32, i32), block: u32) {
        self.due.remove(&(pos, block));
    }

    /// Изменил ли что-нибудь вызывающий.
    pub fn changed(&self) -> bool {
        !self.changes.is_empty()
    }

    /// Забирает таблицу добычи и ее зерно: контейнер наполняется один раз.
    pub fn take_loot(&mut self, pos: (i32, i32, i32)) -> Option<(String, i64)> {
        let i = self.slot(pos.0, pos.2)?;
        self.chunks[i].loot.get(&pos)?;
        Arc::make_mut(&mut self.chunks[i]).loot.remove(&pos)
    }

    /// Еще не выданное содержимое контейнера: таблица добычи и зерно.
    pub fn loot(&self, pos: (i32, i32, i32)) -> Option<(String, i64)> {
        self.chunks[self.slot(pos.0, pos.2)?].loot.get(&pos).cloned()
    }

    pub fn set_loot(&mut self, pos: (i32, i32, i32), loot: (String, i64)) {
        if let Some(i) = self.slot(pos.0, pos.2) {
            Arc::make_mut(&mut self.chunks[i]).loot.insert(pos, loot);
        }
    }

    /// Заменяет биомы клеток 4x4x4 центрального чанка: `f` получает блок угла клетки и прежний
    /// биом и отвечает новым или ничем. Возвращает число замененных клеток.
    pub fn fill_biomes(
        &mut self,
        mut f: impl FnMut((i32, i32, i32), &str) -> Option<&'static str>,
    ) -> u32 {
        let (x0, z0) = (self.center.0 * 16, self.center.1 * 16);
        let changes: Vec<(usize, &'static str)> = self.chunks[4]
            .biomes
            .iter()
            .enumerate()
            .filter_map(|(i, &old)| {
                let at = (
                    x0 + (i as i32 & 3) * 4,
                    self.min_y + (i as i32 >> 4) * 4,
                    z0 + (i as i32 >> 2 & 3) * 4,
                );
                f(at, old).map(|new| (i, new))
            })
            .collect();
        let count = changes.len() as u32;
        if count > 0 {
            let biomes = Arc::make_mut(&mut Arc::make_mut(&mut self.chunks[4]).biomes);
            for (i, new) in changes {
                biomes[i] = new;
            }
        }
        count
    }

    /// Поставленные тики блоков в кубе, по всему измерению.
    pub fn block_ticks_within(&self, low: TickPos, high: TickPos) -> Vec<ticks::SavedTick> {
        self.ticks.within(low, high)
    }

    /// Переносит поставленный тик: с тем же сроком и очередностью.
    pub fn copy_block_tick(&mut self, tick: ticks::SavedTick) {
        if self.slot(tick.pos.0, tick.pos.2).is_some() {
            self.ticks
                .schedule(tick.pos, tick.block, tick.delay, tick.priority);
        }
    }

    /// Меняет данные блока-сущности. Вне окна 3x3 не делает ничего.
    pub fn set_block_entity(&mut self, pos: (i32, i32, i32), nbt: Arc<Tag>) {
        if let Some(i) = self.slot(pos.0, pos.2) {
            Arc::make_mut(&mut self.chunks[i])
                .block_entity_nbt
                .insert(pos, nbt);
        }
    }

    /// Номер чанка в окне 3x3.
    fn slot(&self, x: i32, z: i32) -> Option<usize> {
        let (dx, dz) = ((x >> 4) - self.center.0, (z >> 4) - self.center.1);
        (dx.abs() <= 1 && dz.abs() <= 1).then(|| ((dz + 1) * 3 + dx + 1) as usize)
    }

    fn inside(&self, y: i32) -> bool {
        y >= self.min_y && ((y - self.min_y) as usize) < self.chunks[4].blocks.len() >> 8
    }

    /// Снимает пометки постобработки центрального чанка: позиции по секциям снизу вверх, внутри
    /// секции в порядке пометки.
    fn take_marks(&mut self) -> Vec<(i32, i32, i32)> {
        let (x0, z0) = (self.center.0 * 16, self.center.1 * 16);
        let chunk = Arc::make_mut(&mut self.chunks[4]);
        let mut marks = Vec::new();
        for (section, list) in chunk.post_process.iter_mut().enumerate() {
            let y0 = self.min_y + section as i32 * 16;
            marks.extend(std::mem::take(list).into_iter().map(|packed| {
                let p = i32::from(packed);
                (x0 + (p & 15), y0 + (p >> 4 & 15), z0 + (p >> 8 & 15))
            }));
        }
        marks
    }
}

impl BlockView for EditView<'_> {
    fn updates(&mut self) -> &mut Updates {
        &mut self.updates
    }

    fn data(&self) -> &BlockData {
        self.data
    }

    fn get(&self, x: i32, y: i32, z: i32) -> StateId {
        match self.slot(x, z) {
            Some(i) if self.inside(y) => {
                let at = (((y - self.min_y) as usize) << 8) | (((z & 15) << 4) | (x & 15)) as usize;
                self.chunks[i].blocks[at]
            }
            _ => self.data.air,
        }
    }

    fn day_time(&self) -> i64 {
        self.day_time
    }

    fn biome(&self, x: i32, y: i32, z: i32) -> &str {
        let Some(i) = self.slot(x, z) else {
            return "";
        };
        let biomes = &self.chunks[i].biomes;
        let top = (biomes.len() / 16).saturating_sub(1) as i32;
        let quart = ((y - self.min_y) >> 2).clamp(0, top);
        let at = (quart << 4) | (((z >> 2) & 3) << 2) | ((x >> 2) & 3);
        biomes.get(at as usize).copied().unwrap_or("")
    }

    fn block_biome(&self, x: i32, y: i32, z: i32) -> &str {
        let (qx, qy, qz) = zoom_quart(self.zoom_seed, x, y, z);
        self.biome(qx << 2, qy << 2, qz << 2)
    }

    fn dimension(&self) -> &'static Dimension {
        self.dimension
    }

    fn weather(&self) -> (f32, f32) {
        self.weather
    }

    fn height(&self, map: Heightmap, x: i32, z: i32) -> i32 {
        self.slot(x, z).map_or(self.min_y, |i| {
            self.chunks[i].top(map, x, z, self.data, self.min_y)
        })
    }

    fn rules(&self) -> BlockRules {
        self.rules
    }

    fn fire_spreads(&self, pos: (i32, i32, i32)) -> bool {
        let Some(players) = &self.players else {
            return true;
        };
        let corner = [pos.0, pos.1, pos.2].map(f64::from);
        let radius = self.rules.fire_radius;
        if radius == -1 {
            return true;
        }
        let reach = f64::from(radius) * f64::from(radius);
        players.iter().any(|p| {
            let distance: f64 = (0..3).map(|i| (p[i] - corner[i]).powi(2)).sum();
            distance < reach
        })
    }

    fn level_event(&mut self, pos: (i32, i32, i32), event: i32, data: i32) {
        self.events.push((pos, event, data));
    }

    fn drop_resources(&mut self, pos: (i32, i32, i32), state: StateId) {
        let (x, y, z) = pos;
        let (above, below) = (self.get(x, y + 1, z), self.get(x, y - 1, z));
        let nbt = self.block_entity(pos);
        self.destroyed.push(Destroyed {
            pos,
            state,
            above,
            below,
            nbt,
        });
    }

    fn set(&mut self, x: i32, y: i32, z: i32, state: StateId) -> bool {
        let (lx, lz) = (x - self.center.0 * 16, z - self.center.1 * 16);
        let near = (-1..=16).contains(&lx) && (-1..=16).contains(&lz);
        let Some(i) = self.slot(x, z) else {
            return false;
        };
        if !self.inside(y) {
            return false;
        }
        let cells = self.cells;
        if !near && !*self.writable[i].get_or_insert_with(|| lit_around(cells, (x >> 4, z >> 4))) {
            return false;
        }
        if self.get(x, y, z) == state {
            return true;
        }
        let at = (x, y, z);
        // другой блок на месте едущего убирает его запись
        let data = self.data;
        if let Some(i) = self.moving.iter().position(|(pos, _)| *pos == at)
            && data.reg.block_index_of(self.get(x, y, z)) != data.reg.block_index_of(state)
        {
            self.moving.remove(i);
        }
        let nbt = self.chunks[i].block_entity_nbt.get(&at).cloned();
        let loot = self.chunks[i].loot.get(&at).cloned();
        let old = Arc::make_mut(&mut self.chunks[i]).replace(self.data, self.min_y, x, y, z, state);
        let chunk = &self.chunks[i];
        let kept = chunk.block_entity_nbt.contains_key(&at) || chunk.loot.contains_key(&at);
        if (nbt.is_some() || loot.is_some()) && !kept {
            let biome = self.block_biome(x, y, z).to_string();
            self.spilled.push(Spilled {
                pos: at,
                old,
                nbt,
                loot,
                biome,
            });
        }
        if self.seen.insert((x, y, z)) {
            self.changes.push(((x, y, z), old));
        }
        true
    }

    /// Свет самой правки еще не пересчитан; над миром и вне окна полный небесный.
    fn light(&self, x: i32, y: i32, z: i32) -> (u8, u8) {
        self.slot(x, z)
            .and_then(|i| self.light[i].at(y - self.min_y, x, z))
            .unwrap_or((15, 0))
    }

    fn has_block_tick(&self, x: i32, y: i32, z: i32, block: u32) -> bool {
        self.slot(x, z).is_some() && self.ticks.has((x, y, z), block)
    }

    fn schedule_block_tick(&mut self, x: i32, y: i32, z: i32, block: u32, delay: i32) {
        if self.slot(x, z).is_some() {
            self.ticks.schedule((x, y, z), block, delay, ticks::NORMAL);
        }
    }

    fn schedule_fluid_tick(&mut self, x: i32, y: i32, z: i32, fluid: u32, delay: i32) {
        if self.slot(x, z).is_some() {
            self.fluids.schedule((x, y, z), fluid, delay, ticks::NORMAL);
        }
    }

    fn schedule_priority_tick(
        &mut self,
        x: i32,
        y: i32,
        z: i32,
        block: u32,
        delay: i32,
        priority: i8,
    ) {
        if self.slot(x, z).is_some() {
            self.ticks.schedule((x, y, z), block, delay, priority);
        }
    }

    fn will_tick(&self, x: i32, y: i32, z: i32, block: u32) -> bool {
        self.due.contains(&((x, y, z), block))
    }

    fn torch_history(&mut self) -> Option<(i64, &mut Toggles)> {
        Some((self.ticks.now(), self.toggles))
    }

    fn entity_data(&self, x: i32, y: i32, z: i32) -> Option<Arc<Tag>> {
        self.block_entity((x, y, z))
    }

    fn block_event(&mut self, pos: (i32, i32, i32), action: u8, value: u8) {
        let block = self.data.reg.block_index_of(self.get(pos.0, pos.1, pos.2));
        let event = BlockEvent {
            pos,
            block,
            action,
            value,
        };
        self.block_events.push(event);
    }

    fn moving(&self, x: i32, y: i32, z: i32) -> Option<Moving> {
        let at = (x, y, z);
        self.moving
            .iter()
            .find(|(pos, _)| *pos == at)
            .map(|&(_, m)| m)
    }

    fn set_moving(&mut self, x: i32, y: i32, z: i32, moving: Option<Moving>) {
        let at = (x, y, z);
        let slot = self.moving.iter().position(|(pos, _)| *pos == at);
        let Some(mut moving) = moving else {
            if let Some(slot) = slot {
                self.moving.remove(slot);
            }
            if let Some(i) = self.slot(x, z) {
                Arc::make_mut(&mut self.chunks[i])
                    .block_entity_nbt
                    .remove(&at);
            }
            return;
        };
        match slot {
            Some(slot) => {
                moving.number = self.moving[slot].1.number;
                self.moving[slot].1 = moving;
            }
            None => {
                *self.moved += 1;
                moving.number = *self.moved;
                self.moving.push((at, moving));
            }
        }
        let tag = moving_tag(self.data, &moving);
        self.set_block_entity(at, Arc::new(tag));
    }

    fn height_range(&self) -> (i32, i32) {
        let height = (self.chunks[4].blocks.len() >> 8) as i32;
        (self.min_y, self.min_y + height - 1)
    }

    fn prime_tnt(&mut self, primed: Primed) {
        self.tnt.push(primed);
    }

    fn dispense(&mut self, pos: (i32, i32, i32)) {
        self.dispensed.push(pos);
    }

    fn command_block(&mut self, pos: (i32, i32, i32), ticked: bool) {
        self.commanded.push((pos, ticked));
    }

    fn sound(&mut self, sound: Sound) {
        self.sounds.push(sound);
    }

    fn game_time(&self) -> i64 {
        self.ticks.now()
    }

    fn handling_tick(&self) -> bool {
        self.in_tick
    }

    fn comparator_output(&self, x: i32, y: i32, z: i32) -> u8 {
        let tag = self.block_entity((x, y, z));
        let value = tag.as_deref().and_then(|t| t.get("OutputSignal"));
        value
            .and_then(Tag::as_int)
            .map_or(0, |v| v.clamp(0, 15) as u8)
    }

    fn set_comparator_output(&mut self, x: i32, y: i32, z: i32, value: u8) {
        let tag = self.block_entity((x, y, z));
        let mut entries = match tag.as_deref() {
            Some(Tag::Compound(entries)) => entries.clone(),
            _ => vec![(
                "id".to_string(),
                Tag::String("minecraft:comparator".to_string()),
            )],
        };
        entries.retain(|(key, _)| key != "OutputSignal");
        entries.push(("OutputSignal".to_string(), Tag::Int(value.into())));
        let tag = Tag::Compound(entries);
        self.set_block_entity((x, y, z), Arc::new(tag));
    }
}

/// `levelEvent` из правки: позиция, номер события и его данные.
pub type LevelEvent = ((i32, i32, i32), i32, i32);

/// Что изменила правка.
/// Что случайные тики выбрали в одном чанке.
pub struct RandomCells {
    pub chunk: ChunkPos,
    /// Колонки под осадки: `(x, z)`.
    pub columns: Vec<(i32, i32)>,
    pub cells: Vec<TickPos>,
}

/// Убранный правкой блок-сущность: что в нем лежало.
pub struct Spilled {
    pub pos: (i32, i32, i32),
    pub old: StateId,
    pub nbt: Option<Arc<Tag>>,
    /// Таблица добычи и зерно, если хранилище еще не открывали.
    pub loot: Option<(String, i64)>,
    pub biome: String,
}

/// Разрушенный миром блок и соседи сверху и снизу в этот миг.
pub struct Destroyed {
    pub pos: (i32, i32, i32),
    pub state: StateId,
    pub above: StateId,
    pub below: StateId,
    /// Данные блока в этот миг: часть из них уносит выпавший предмет.
    pub nbt: Option<Arc<Tag>>,
}

#[derive(Default)]
pub struct Edited {
    /// Новые снимки чанков, где изменились блоки или свет.
    pub chunks: Vec<FullChunk>,
    /// Изменившиеся световые секции.
    pub light: Vec<(ChunkPos, Sections)>,
    /// Изменившиеся блоки в порядке изменения.
    pub blocks: Vec<((i32, i32, i32), StateId)>,
    /// Звуки и частицы по порядку.
    pub events: Vec<LevelEvent>,
    pub sounds: Vec<Sound>,
    /// Взведенный за правку динамит: из него мир делает сущности.
    pub tnt: Vec<Primed>,
    /// Сработавшие за правку раздатчики и выбрасыватели.
    pub dispensed: Vec<(i32, i32, i32)>,
    /// Вести командным блокам по порядку; `true` это тик блока.
    pub commanded: Vec<((i32, i32, i32), bool)>,
    /// Убранные блоки-сущности по порядку.
    pub spilled: Vec<Spilled>,
    /// Блоки, оставляющие добычу, по порядку.
    pub destroyed: Vec<Destroyed>,
}

/// Готовы ли все чанки 3x3 вокруг `center`.
fn lit_around(cells: &FxHashMap<ChunkPos, Cell>, center: ChunkPos) -> bool {
    footprint(center.0, center.1)
        .iter()
        .all(|p| cells.get(p).is_some_and(|c| c.light == Stage::Done))
}

impl State {
    /// Запоминает новый снимок готового чанка: его надо сохранить, а еще не забранный готовый
    /// снимок не должен вернуть прежний.
    fn store(&mut self, pos: ChunkPos, chunk: Arc<ChunkData>, light: Arc<ChunkLight>) -> FullChunk {
        let cell = self.cell(pos);
        cell.dirty = true;
        cell.chunk = Some(chunk.clone());
        cell.full_light = Some(light.clone());
        let full = FullChunk { pos, chunk, light };
        if let Some(waiting) = self.full.iter_mut().find(|c| c.pos == pos) {
            *waiting = full.clone();
        }
        full
    }

    fn take_spawned(&mut self, pos: ChunkPos) -> Vec<Tag> {
        let Some(cell) = self.cells.get_mut(&pos) else {
            return Vec::new();
        };
        let Some(chunk) = cell.chunk.as_mut().filter(|c| !c.spawned.is_empty()) else {
            return Vec::new();
        };
        cell.dirty = true;
        std::mem::take(&mut Arc::make_mut(chunk).spawned)
    }

    /// Готовые чанки 3x3 вокруг `center`, если все они есть.
    fn window(&self, center: ChunkPos) -> Option<[(Arc<ChunkData>, Arc<ChunkLight>); 9]> {
        let mut found = Vec::with_capacity(9);
        for p in footprint(center.0, center.1) {
            let cell = self.cells.get(&p)?;
            if cell.light != Stage::Done {
                return None;
            }
            found.push((cell.chunk.clone()?, cell.full_light.clone()?));
        }
        found.try_into().ok()
    }
}

/// Пробуждение потоков: у служб одного пула оно общее.
#[derive(Default)]
struct Signal {
    /// Растет с каждой новой работой.
    epoch: Mutex<u64>,
    changed: Condvar,
}

impl Signal {
    fn epoch(&self) -> u64 {
        *self.epoch.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn raise(&self) {
        *self.epoch.lock().unwrap_or_else(PoisonError::into_inner) += 1;
        self.changed.notify_all();
    }

    /// Спит, пока номер не уйдет дальше `seen`.
    fn wait_after(&self, seen: u64) {
        let guard = self.epoch.lock().unwrap_or_else(PoisonError::into_inner);
        let woken = self.changed.wait_while(guard, |epoch| *epoch == seen);
        drop(woken.unwrap_or_else(PoisonError::into_inner));
    }
}

struct Shared {
    state: Mutex<State>,
    /// Появился готовый чанк или кончилась работа.
    done: Condvar,
    /// Появилась готовая задача или пора выходить.
    work: Arc<Signal>,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Останавливает потоки, когда работа с службой закончена (в том числе паникой).
struct StopOnDrop<'a>(&'a [Shared]);

impl Drop for StopOnDrop<'_> {
    fn drop(&mut self) {
        for shared in self.0 {
            shared.lock().shutdown = true;
            shared.work.raise();
        }
    }
}

/// Паника потока не должна оставить вызывающего ждать чанк, которого не будет.
struct FailOnPanic<'a, 'p, 'b>(&'a [Lane<'p, 'b>]);

impl Drop for FailOnPanic<'_, '_, '_> {
    fn drop(&mut self) {
        if std::thread::panicking() {
            for lane in self.0 {
                lane.shared.lock().failed = true;
                lane.shared.work.raise();
                lane.shared.done.notify_all();
            }
        }
    }
}

/// Несколько правок под одним замком. Тики мира меняют одни и те же чанки тысячами раз за тик,
/// поэтому чанк копируется, освещается и запоминается один раз, в [`Session::finish`]. Пока
/// пачка жива, любой другой вызов службы из того же потока зависнет.
pub struct Session<'a, 's> {
    service: &'a ChunkService<'s>,
    st: MutexGuard<'a, State>,
    /// Измененные чанки, служба о них еще не знает.
    held: FxHashMap<ChunkPos, Arc<ChunkData>>,
    /// Изменившиеся позиции по порядку первого изменения.
    changed: Vec<(i32, i32, i32)>,
    seen: FxHashSet<(i32, i32, i32)>,
    /// Изменения по окнам, в которых пересчитывать свет.
    relit: BTreeMap<ChunkPos, Vec<Change>>,
    edited: Edited,
}

impl Session<'_, '_> {
    /// Одна правка пачки, как [`ChunkService::edit`]. Свет до конца пачки остается прежним.
    pub fn edit<R>(&mut self, center: ChunkPos, f: impl FnOnce(&mut EditView) -> R) -> Option<R> {
        let window = self.st.window(center)?;
        let around = footprint(center.0, center.1);
        let (day_time, weather, rules) = (self.st.day_time, self.st.weather, self.st.rules);
        let State {
            ticks,
            fluids,
            toggles,
            due,
            moving,
            moved,
            block_events,
            cells,
            ..
        } = &mut *self.st;
        let service = self.service;
        let held = &mut self.held;
        let mut view = EditView {
            data: service.blocks,
            dimension: service.dimension,
            min_y: service.min_y,
            center,
            chunks: std::array::from_fn(|i| {
                held.remove(&around[i])
                    .unwrap_or_else(|| window[i].0.clone())
            }),
            light: std::array::from_fn(|i| window[i].1.clone()),
            changes: Vec::new(),
            seen: FxHashSet::default(),
            ticks,
            fluids,
            day_time,
            events: Vec::new(),
            sounds: Vec::new(),
            tnt: Vec::new(),
            dispensed: Vec::new(),
            commanded: Vec::new(),
            spilled: Vec::new(),
            destroyed: Vec::new(),
            updates: Updates::default(),
            toggles,
            due,
            moving,
            moved,
            block_events,
            in_tick: false,
            writable: [None; 9],
            cells,
            players: None,
            weather,
            rules,
            zoom_seed: service.zoom_seed,
        };
        let result = f(&mut view);
        self.edited.events.append(&mut view.events);
        self.edited.sounds.append(&mut view.sounds);
        self.edited.tnt.append(&mut view.tnt);
        self.edited.dispensed.append(&mut view.dispensed);
        self.edited.commanded.append(&mut view.commanded);
        self.edited.spilled.append(&mut view.spilled);
        self.edited.destroyed.append(&mut view.destroyed);
        // свет ближних изменений считается в окне правки, дальних в окне их чанка
        let near = |x: i32, z: i32| {
            let (lx, lz) = (x - center.0 * 16, z - center.1 * 16);
            (-1..=16).contains(&lx) && (-1..=16).contains(&lz)
        };
        for &(pos, old) in &view.changes {
            if !self.seen.insert(pos) {
                continue;
            }
            self.changed.push(pos);
            let (x, y, z) = pos;
            let of = if near(x, z) { center } else { (x >> 4, z >> 4) };
            self.relit.entry(of).or_default().push(Change {
                x: (x - (of.0 - 1) * 16) as usize,
                y: (y - service.min_y) as usize,
                z: (z - (of.1 - 1) * 16) as usize,
                old,
            });
        }
        for (i, chunk) in view.chunks.into_iter().enumerate() {
            // не только блоки: могли сняться пометки или смениться данные блоков-сущностей
            if !Arc::ptr_eq(&chunk, &window[i].0) {
                self.held.insert(around[i], chunk);
            }
        }
        Some(result)
    }

    /// Постобработка чанка `center` (`LevelChunk.postProcessGeneration`): пометки снимаются, `f`
    /// получает их позиции. `None`, если не все чанки 3x3 готовы: тогда пометки остаются.
    pub fn post_process<R>(
        &mut self,
        center: ChunkPos,
        f: impl FnOnce(&mut EditView, &[(i32, i32, i32)]) -> R,
    ) -> Option<R> {
        self.edit(center, |view| {
            let marks = view.take_marks();
            f(view, &marks)
        })
    }

    /// Запоминает измененные чанки, пересчитывает свет и отдает все изменения пачки.
    pub fn finish(mut self) -> Edited {
        let mut chunks = BTreeMap::new();
        for (pos, chunk) in std::mem::take(&mut self.held) {
            let light = self.st.cells[&pos].full_light.clone();
            let light = light.expect("чанк брали освещенным");
            chunks.insert(pos, self.st.store(pos, chunk, light));
        }
        let mut sections = BTreeMap::new();
        for (center, changes) in std::mem::take(&mut self.relit) {
            self.service
                .relight(&mut self.st, center, &changes, &mut chunks, &mut sections);
        }
        let min_y = self.service.min_y;
        let cells = &self.st.cells;
        self.edited.blocks = self
            .changed
            .iter()
            .map(|&(x, y, z)| {
                let chunk = cells[&(x >> 4, z >> 4)].chunk.as_ref();
                let at = (((y - min_y) as usize) << 8) | (((z & 15) << 4) | (x & 15)) as usize;
                let state = chunk.expect("чанк только что правили").blocks[at];
                ((x, y, z), state)
            })
            .collect();
        self.edited.chunks = chunks.into_values().collect();
        self.edited.light = sections.into_iter().collect();
        self.edited
    }
}

/// Доступ к работающей службе (см. [`Pipeline::serve`]).
pub struct ChunkService<'s> {
    shared: &'s Shared,
    store: Option<&'s dyn ChunkStore>,
    blocks: &'s BlockData,
    min_y: i32,
    zoom_seed: i64,
    dimension: &'static Dimension,
}

impl ChunkService<'_> {
    /// Просит полные чанки. Повторный запрос того же чанка добавляет ему билет; уже готовый чанк
    /// выдается снова.
    pub fn request(&self, chunks: &[ChunkPos]) {
        let mut st = self.shared.lock();
        let mut ordered = chunks.to_vec();
        ordered.sort_by_key(|&p| (st.urgency(p, 0), p));
        for p in ordered {
            st.add_ticket(p);
        }
        drop(st);
        self.shared.work.raise();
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
        self.shared.work.raise();
        self.shared.done.notify_all();
    }

    /// Выгружает чанки, не нужные уже `grace` прошлых вызовов подряд; измененные отдает в
    /// хранилище. Возвращает, сколько выгружено. Без хранилища ничего не делает.
    pub fn unload(&self, grace: u32, limit: usize) -> usize {
        let Some(store) = self.store else {
            return 0;
        };
        self.shared.lock().unload(grace, limit, store)
    }

    /// Отдает в хранилище не более `limit` измененных чанков, не выгружая их (автосохранение).
    /// Возвращает, сколько отдано.
    /// Отдает сущности, поставленные в чанк генератором: каждая оживает один раз.
    pub fn take_spawned(&self, pos: ChunkPos) -> Vec<Tag> {
        self.shared.lock().take_spawned(pos)
    }

    pub fn save_dirty(&self, limit: usize) -> usize {
        let Some(store) = self.store else {
            return 0;
        };
        self.shared.lock().save_dirty(limit, store)
    }

    /// Закрывает службу: новые задачи не начинаются, начатые дорабатывают, все измененное уходит
    /// в хранилище, память освобождается. Дальше служба ничего не строит.
    pub fn close(&self) {
        let mut st = self.shared.lock();
        st.closing = true;
        while st.running > 0 && !st.failed {
            st = self
                .shared
                .done
                .wait(st)
                .unwrap_or_else(PoisonError::into_inner);
        }
        let Some(store) = self.store else {
            return;
        };
        for cell in st.cells.values_mut() {
            cell.idle = 0;
            cell.tickets = 0;
            cell.want_pre = 0;
            cell.want_decor = 0;
        }
        st.unload(0, usize::MAX, store);
        st.full.clear();
        st.ready.clear();
        st.outstanding = 0;
    }

    /// Правит блоки готовых чанков 3x3 вокруг `center` (см. [`EditView`]) и обновляет их свет.
    /// `None`, если не все девять чанков готовы. Задачи генерации в эти чанки уже не пишут: свет
    /// чанка считается, когда его окрестность окончательна.
    pub fn edit<R>(
        &self,
        center: ChunkPos,
        f: impl FnOnce(&mut EditView) -> R,
    ) -> Option<(R, Edited)> {
        let mut session = self.session();
        let result = session.edit(center, f)?;
        Some((result, session.finish()))
    }

    /// Начинает пачку правок, см. [`Session`].
    pub fn session(&self) -> Session<'_, '_> {
        Session {
            service: self,
            st: self.shared.lock(),
            held: FxHashMap::default(),
            changed: Vec::new(),
            seen: FxHashSet::default(),
            relit: BTreeMap::new(),
            edited: Edited::default(),
        }
    }

    /// Пересчет света после изменений в окне `center`, блоки которых уже записаны.
    fn relight(
        &self,
        st: &mut State,
        center: ChunkPos,
        changes: &[Change],
        chunks: &mut BTreeMap<ChunkPos, FullChunk>,
        relit: &mut BTreeMap<ChunkPos, Sections>,
    ) {
        let window = st
            .window(center)
            .expect("окрестность проверена перед правкой");
        let mut light = Window {
            blocks: std::array::from_fn(|i| &window[i].0.blocks),
            light: std::array::from_fn(|i| window[i].1.clone()),
            sky: self.dimension.sky_light,
        };
        let sections = light::update(self.blocks, &mut light, changes);
        let updated = light.light;
        for (i, pos) in footprint(center.0, center.1).into_iter().enumerate() {
            if !sections[i].is_empty() {
                let total = relit.entry(pos).or_default();
                total.sky |= sections[i].sky;
                total.block |= sections[i].block;
                let chunk = window[i].0.clone();
                chunks.insert(pos, st.store(pos, chunk, updated[i].clone()));
            }
        }
    }

    /// Постобработка одного чанка, см. [`Session::post_process`].
    pub fn post_process<R>(
        &self,
        center: ChunkPos,
        f: impl FnOnce(&mut EditView, &[(i32, i32, i32)]) -> R,
    ) -> Option<(R, Edited)> {
        let mut session = self.session();
        let result = session.post_process(center, f)?;
        Some((result, session.finish()))
    }

    /// Фича в живом мире (дерево из саженца): `f` видит копию готовых чанков 3x3 глазами генератора,
    /// а ее изменения переносятся правками по чанкам. `None`, если какой-то из нужных чанков не
    /// готов: тогда мир не меняется.
    pub fn feature_edit(
        &self,
        center: ChunkPos,
        rules: ShapeRules,
        f: impl FnOnce(&mut FeatureLevel),
    ) -> Option<Vec<Edited>> {
        let (window, day_time) = {
            let st = self.shared.lock();
            (st.window(center)?, st.day_time)
        };
        let live = Live {
            rules,
            light: window.iter().map(|(_, light)| light.clone()).collect(),
            day_time,
        };
        let vert = Vertical {
            min_y: self.min_y,
            height: (window[4].0.blocks.len() >> 8) as i32,
        };
        let chunks = window.iter().map(|(chunk, _)| (**chunk).clone()).collect();
        let mut level = FeatureLevel::live(self.blocks, vert, center, chunks, live);
        level.dimension = self.dimension;
        f(&mut level);
        let before: Vec<&ChunkData> = window.iter().map(|(chunk, _)| &**chunk).collect();
        // свет каждого чанка пересчитывается в его окне 3x3, поэтому правки идут по чанкам
        let mut parts: BTreeMap<ChunkPos, Vec<_>> = BTreeMap::new();
        for (pos, state) in growth::changes(&level, &before) {
            let chunk = (pos.0 >> 4, pos.2 >> 4);
            parts.entry(chunk).or_default().push((pos, state));
        }
        {
            let st = self.shared.lock();
            if !parts.keys().all(|&pos| st.window(pos).is_some()) {
                return None;
            }
        }
        let mut edited: Vec<Edited> = parts
            .into_iter()
            .filter_map(|(pos, blocks)| {
                let (_, edited) = self.edit(pos, |view| {
                    for ((x, y, z), state) in blocks {
                        view.set(x, y, z, state);
                    }
                })?;
                Some(edited)
            })
            .collect();
        // все тики ставятся разом из центра, чтобы сохранить их порядок
        let ticked = self.edit(center, |view| {
            for &((x, y, z), block, delay) in level.live_ticks() {
                view.schedule_block_tick(x, y, z, block, delay);
            }
            for &((x, y, z), fluid, delay) in level.live_fluid_ticks() {
                view.schedule_fluid_tick(x, y, z, fluid, delay);
            }
            for &(pos, event, data) in level.live_events() {
                view.level_event(pos, event, data);
            }
        });
        edited.extend(ticked.map(|(_, edited)| edited));
        Some(edited)
    }

    /// По игроку его чанк и чанк, куда он летит (у стоящего тот же): от них считается приоритет.
    pub fn set_focus(&self, players: &[(ChunkPos, ChunkPos)]) {
        self.shared.lock().refocus(players);
    }

    /// Время игры: от него считаются задержки новых и сохраняемых тиков.
    pub fn set_time(&self, now: i64) {
        let mut st = self.shared.lock();
        st.mark_ticked();
        st.ticks.set_time(now);
        st.fluids.set_time(now);
    }

    /// Время суток по часам мира, его видят правки.
    pub fn set_day_time(&self, day_time: i64) {
        self.shared.lock().day_time = day_time;
    }

    /// Уровни дождя и грозы для следующих правок.
    pub fn set_weather(&self, rain: f32, thunder: f32) {
        self.shared.lock().weather = (rain, thunder);
    }

    /// Правила игры для следующих правок.
    pub fn set_block_rules(&self, rules: BlockRules) {
        self.shared.lock().rules = rules;
    }

    /// Клетки случайных тиков (`ServerLevel.tickChunk`) в каждом чанке из `chunks` с готовыми
    /// соседями: сначала до `speed` колонок под осадки (когда `falls` выпал черед), потом по
    /// `speed` клеток на секцию с тикающими блоками. `pick` дает место внутри секции. Чанк, где
    /// делать нечего, не возвращается.
    pub fn random_cells(
        &self,
        chunks: &[ChunkPos],
        speed: u32,
        falls: &mut impl FnMut() -> bool,
        pick: &mut impl FnMut() -> (i32, i32, i32),
    ) -> Vec<RandomCells> {
        let st = self.shared.lock();
        let mut out = Vec::new();
        for &pos in chunks {
            if !lit_around(&st.cells, pos) {
                continue;
            }
            let Some(chunk) = st.cells[&pos].chunk.as_ref() else {
                continue;
            };
            let mut columns = Vec::new();
            for _ in 0..speed {
                if falls() {
                    let (x, _, z) = pick();
                    columns.push((pos.0 * 16 + x, pos.1 * 16 + z));
                }
            }
            let mut cells = Vec::new();
            let mut ticking = false;
            for section in chunk.ticking_sections() {
                for _ in 0..speed {
                    let (x, y, z) = pick();
                    let y = section as i32 * 16 + y;
                    let state = chunk.blocks[((y << 8) | (z << 4) | x) as usize];
                    ticking |= self.blocks.has(state, flag::RANDOM_TICKS);
                    cells.push((pos.0 * 16 + x, self.min_y + y, pos.1 * 16 + z));
                }
            }
            if !ticking {
                cells.clear();
            }
            if ticking || !columns.is_empty() {
                out.push(RandomCells {
                    chunk: pos,
                    columns,
                    cells,
                });
            }
        }
        out
    }

    /// Следующее событие блока; появившиеся по ходу выполнения встают в конец той же очереди.
    pub fn next_block_event(&self) -> Option<BlockEvent> {
        let mut st = self.shared.lock();
        st.block_events.pop()
    }

    /// Возвращает события чанков, что сейчас не тикают.
    pub fn keep_block_events(&self, events: Vec<BlockEvent>) {
        let mut st = self.shared.lock();
        for event in events {
            st.block_events.push(event);
        }
    }

    /// Едущие блоки в порядке их шагов: позиция и номер записи.
    pub fn moving_blocks(&self) -> Vec<((i32, i32, i32), u64)> {
        let mut st = self.shared.lock();
        for p in std::mem::take(&mut st.asleep) {
            st.wake_moving(self.blocks, p);
        }
        st.moving.iter().map(|&(pos, m)| (pos, m.number)).collect()
    }

    /// Забирает тики, которым пора, в порядке выполнения: не больше `max`, из чанков, где
    /// `ticking` и готовы все соседи.
    pub fn due_ticks(&self, max: usize, ticking: impl Fn(ChunkPos) -> bool) -> Vec<(TickPos, u32)> {
        let mut st = self.shared.lock();
        let State {
            cells, ticks, due, ..
        } = &mut *st;
        let run = ticks.collect(max, |c| ticking(c) && lit_around(cells, c));
        *due = run.iter().copied().collect();
        run
    }

    /// То же для тиков жидкостей: ваниль выполняет их после тиков блоков.
    pub fn due_fluid_ticks(
        &self,
        max: usize,
        ticking: impl Fn(ChunkPos) -> bool,
    ) -> Vec<(TickPos, u32)> {
        let mut st = self.shared.lock();
        let State { cells, fluids, .. } = &mut *st;
        fluids.collect(max, |c| ticking(c) && lit_around(cells, c))
    }

    /// Очередь и время задач с прошлого опроса.
    pub fn take_load(&self) -> Load {
        let mut st = self.shared.lock();
        Load {
            jobs: std::mem::take(&mut st.jobs),
            queued: st.ready.len(),
            running: st.running,
            outstanding: st.outstanding,
        }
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
        self.serve_stored(threads, None, f)
    }

    /// То же с хранилищем: сохраненные чанки читаются из него, выгруженные уходят в него.
    pub fn serve_stored<R>(
        &self,
        threads: usize,
        store: Option<&dyn ChunkStore>,
        f: impl FnOnce(&ChunkService) -> R,
    ) -> R {
        serve_together(threads, [(self, store)], |[service]| f(service))
    }
}

/// Несколько служб на общих `threads` потоках, например по одной на измерение: поток берет самую
/// срочную задачу из всех, так что простаивающее измерение не держит своих потоков.
pub fn serve_together<const N: usize, R>(
    threads: usize,
    sources: [(&Pipeline, Option<&dyn ChunkStore>); N],
    f: impl FnOnce([&ChunkService; N]) -> R,
) -> R {
    let work = Arc::new(Signal::default());
    let shared: [Shared; N] = std::array::from_fn(|_| Shared {
        state: Mutex::default(),
        done: Condvar::new(),
        work: work.clone(),
    });
    let lanes: [Lane; N] = std::array::from_fn(|at| Lane {
        pipeline: sources[at].0,
        shared: &shared[at],
        store: sources[at].1,
    });
    let lanes = &lanes;
    std::thread::scope(|scope| {
        let _stop = StopOnDrop(&shared);
        for _ in 0..threads.max(1) {
            scope.spawn(|| worker(lanes, &work));
        }
        let services: [ChunkService; N] = std::array::from_fn(|at| {
            let pipeline = lanes[at].pipeline;
            ChunkService {
                shared: lanes[at].shared,
                store: lanes[at].store,
                blocks: pipeline.blocks,
                min_y: pipeline.vert.min_y,
                zoom_seed: obfuscate_seed(pipeline.seed),
                dimension: pipeline.dimension,
            }
        });
        f(services.each_ref())
    })
}

/// Одна служба в пуле: что строить, где ее очередь и откуда читать сохраненное.
struct Lane<'p, 'a> {
    pipeline: &'p Pipeline<'a>,
    shared: &'p Shared,
    store: Option<&'p dyn ChunkStore>,
}

/// Самая срочная задача из всех служб и номер ее службы; `None`, когда пора выходить.
fn next_job(lanes: &[Lane], work: &Signal) -> Option<(usize, Job)> {
    loop {
        // номер читается до осмотра очередей: добавленное после него разбудит снова
        let seen = work.epoch();
        let mut best = None;
        for (at, lane) in lanes.iter().enumerate() {
            let st = lane.shared.lock();
            if st.shutdown || st.failed {
                return None;
            }
            if let Some(head) = st.head()
                && best.is_none_or(|(first, _)| head < first)
            {
                best = Some((head, at));
            }
        }
        match best {
            Some((_, at)) => {
                if let Some(job) = lanes[at].shared.lock().pop() {
                    return Some((at, job));
                }
            }
            None => work.wait_after(seen),
        }
    }
}

/// Потоки генерации уступают ядра тику: при занятых всех ядрах главный поток сервера получает
/// свое первым, и тик не растягивается, пока строятся чанки.
fn yield_to_ticks() {
    #[cfg(target_os = "linux")]
    {
        unsafe extern "C" {
            fn setpriority(which: i32, who: u32, priority: i32) -> i32;
        }
        // PRIO_PROCESS и 0 значат вызывающий поток: в Linux приоритет у каждого потока свой.
        // SAFETY: вызов не читает и не пишет память процесса.
        unsafe { setpriority(0, 0, 5) };
    }
}

fn worker(lanes: &[Lane], work: &Signal) {
    let _fail = FailOnPanic(lanes);
    yield_to_ticks();
    // у каждого потока свои кэши структур на каждую службу
    let mut generators: Vec<_> = lanes.iter().map(|_| None).collect();
    while let Some((at, job)) = next_job(lanes, work) {
        let Lane {
            pipeline,
            shared,
            store,
        } = lanes[at];
        let generator = generators[at].get_or_insert_with(|| pipeline.generator());
        let started = Instant::now();
        // задача занимает замок только на запись результата: ее время идет отдельной строкой
        let commit = |kind: usize, apply: &mut dyn FnMut(&mut State)| {
            let spent = started.elapsed();
            let mut st = shared.lock();
            let locked = Instant::now();
            apply(&mut st);
            st.jobs[kind].add(spent);
            st.jobs[COMMIT].add(locked.elapsed());
            st
        };
        let mut st = match job {
            Job::Pre((x, z)) => {
                let loaded = store.and_then(|s| s.load((x, z)));
                let fresh = loaded.is_none();
                let kind = if fresh { TERRAIN } else { READ };
                let mut got = Some(loaded.unwrap_or_else(|| StoredChunk {
                    chunk: pipeline.pre_features_with(generator.as_ref(), x, z),
                    decorated: false,
                    light: None,
                }));
                commit(kind, &mut |st| {
                    let got = got.take().expect("один раз");
                    st.finish_pre((x, z), got, fresh);
                })
            }
            Job::Decorate(c, chunks) => {
                let mut chunks = Some(pipeline.decorate(generator.as_ref(), c, chunks));
                commit(DECORATE, &mut |st| {
                    st.finish_decorate(c, chunks.take().expect("один раз"));
                })
            }
            Job::Light(p, chunks) => {
                let region = pipeline.gather_light(chunks.iter().map(|c| &**c));
                drop(chunks);
                let mut light = Some(pipeline.light(&region));
                commit(LIGHT, &mut |st| {
                    st.finish_light(p, light.take().expect("один раз"));
                })
            }
        };
        st.running -= 1;
        let more = st.ready.len();
        let progress = !st.full.is_empty() || st.outstanding == 0 || st.closing;
        drop(st);
        // Одну из новых задач возьмет этот же поток, остальных надо разбудить. Когда служб
        // несколько, он может уйти в чужую, поэтому будят и ради одной.
        if more > 1 || more == 1 && lanes.len() > 1 {
            work.raise();
        }
        if progress {
            shared.done.notify_all();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn standing_player_gets_rings_and_flying_one_its_path() {
        let standing = ((3, 3), (3, 3));
        let full = |f, p| urgency(f, p, 0);
        assert_eq!(full(standing, (5, 3)), full(standing, (3, 1)));
        assert!(full(standing, (4, 4)) < full(standing, (5, 3)));
        let flying = ((0, 0), (8, 0));
        // впереди по курсу раньше, чем сбоку и позади на том же расстоянии
        assert!(full(flying, (6, 0)) < full(flying, (0, 6)));
        assert!(full(flying, (6, 0)) < full(flying, (-6, 0)));
        assert!(full(flying, (12, 0)) < full(flying, (0, -5)));
        // но то, что рядом, не ждет дальнего конца пути
        assert!(full(flying, (0, 2)) < full(flying, (20, 0)));
        // рельеф в трех чанках от нужного спешит так же, как он
        assert_eq!(urgency(flying, (6, 3), 3), full(flying, (3, 0)));
    }
}
