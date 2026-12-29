//! Тик одного измерения: игроки, их чанки и движение, выгрузка и сохранение мира. Все изменяемое
//! состояние измерения принадлежит его [`Game`].

mod actions;
mod advancements;
mod beacons;
mod boats;
mod brush;
pub(crate) mod books;
mod campfires;
mod cargo;
mod carts;
mod charges;
mod clock;
mod clouds;
mod combat;
mod compass;
mod conduits;
mod construct;
mod commands;
mod containers;
mod crossbow;
pub(crate) mod decor;
mod dimensions;
mod dispensing;
mod dragon;
mod dragon_path;
mod dragon_phases;
mod drops;
mod effects;
mod ender_eyes;
mod entities;
mod experience;
mod falling;
mod fight;
mod fishing;
mod flight;
mod frost;
mod forced;
mod furnaces;
pub(crate) mod gateway;
mod grid;
pub(crate) mod health;
mod holders;
mod horns;
mod hoppers;
mod lightning;
mod mace;
mod maps;
mod mobs;
mod orbs;
mod playerdata;
mod projectiles;
mod rails;
mod recipebook;
mod search;
pub(crate) mod signs;
mod sleeping;
mod soul;
mod spawn;
pub(crate) mod spawners;
mod spawning;
mod spear;
mod spyglass;
mod stands;
mod stats;
mod use_block;
pub(crate) mod vaults;
mod stored;
pub(crate) mod survival;
mod teams;
mod tickrate;
mod tnt;
mod tools;
mod travel;
mod waypoints;
pub(crate) mod trial_spawners;
mod trident;
mod vehicles;
mod walls;
mod weather;

pub use clock::Timelines;
pub use dimensions::run;
pub(crate) use fight::{uuid_of, uuid_tag};
pub(crate) use tnt::Blast;

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use column_protocol::clientbound::Property;
use column_protocol::clientbound::play;
use column_protocol::serverbound::Play;
use column_protocol::text::Text;
use column_storage::{ClockData, LIGHTNING_ROD as ROD, LevelInfo, NETHER_PORTAL, load_points};
use column_worldgen::biome_source::obfuscate_seed;
use column_worldgen::dimension::Dimension;
use column_worldgen::fxhash::{FxBuild, FxHashMap, FxHashSet};
use column_worldgen::nbt::Tag;
use column_worldgen::random::{LegacyRandom, Random};
use column_worldgen::service::{ChunkPos, ChunkService, FullChunk};

use crate::chunk::CachedChunk;
use crate::connection::{Joined, Outbox};
use crate::items::Stack;
use crate::placement::{self, Pos};
use crate::profile::{self, Lap, Meter};
use crate::border::{self, WorldBorder};
use crate::rules::Rule;
use crate::tracking::Tracker;
use crate::{Saved, Shared};
use column_worldgen::features::level::BlockRules;

const KEEP_ALIVE: Duration = Duration::from_secs(15);
/// Флаги способностей творческого режима: неуязвимость, можно летать, мгновенная постройка.
/// Дальше этого от начала координат клиента не пускаем (граница мира ванили).
const MAX_COORDINATE: f64 = 3.0e7;
/// Ненужные чанки проверяются четыре раза в секунду и выгружаются через полминуты без дела,
/// порциями: сотни разом держали бы замок службы и тик десятки миллисекунд.
const UNLOAD_EVERY: i64 = 5;
const UNLOAD_GRACE: u32 = 120;
const UNLOAD_AT_ONCE: usize = 96;
/// Автосохранение раз в пять минут, как в ванили, порциями по тикам.
const AUTOSAVE_EVERY: i64 = 6000;
const AUTOSAVE_PER_TICK: usize = 16;

/// Чанк, нужный хотя бы одному игроку.
#[derive(Default)]
struct Slot {
    /// Сколько раз чанк нужен игрокам: сам или как сосед видимого.
    users: u32,
    chunk: Option<Arc<CachedChunk>>,
}

/// Чанки 3x3 вокруг `(x, z)`.
/// Сколько тик тратит на постобработку чанков, остальное ждет следующего.
const POST_BUDGET: Duration = Duration::from_millis(15);

fn around((x, z): ChunkPos) -> impl Iterator<Item = ChunkPos> {
    (-1..=1).flat_map(move |dz| (-1..=1).map(move |dx| (x + dx, z + dz)))
}

/// Чанк построен окончательно: его постобработка прошла. Только такой виден клиенту.
fn finished(slots: &FxHashMap<ChunkPos, Slot>, pos: ChunkPos) -> bool {
    slots
        .get(&pos)
        .and_then(|s| s.chunk.as_ref())
        .is_some_and(|c| !c.marked())
}

/// Можно ли тикать чанк: он достроен, и все соседи на месте.
fn ticking(slots: &FxHashMap<ChunkPos, Slot>, pos: ChunkPos) -> bool {
    finished(slots, pos) && around(pos).all(|p| slots.get(&p).is_some_and(|s| s.chunk.is_some()))
}

/// Чанки, ждущие постобработки.
#[derive(Default)]
struct Unfinished {
    queue: VecDeque<ChunkPos>,
    waiting: FxHashSet<ChunkPos>,
}

impl Unfinished {
    /// Чанк, уже стоящий в очереди, второй раз не встает: соседи приходят по очереди, и без
    /// этого каждый напоминал бы о себе до девяти раз.
    fn push(&mut self, pos: ChunkPos) {
        if self.waiting.insert(pos) {
            self.queue.push_back(pos);
        }
    }

    fn pop(&mut self) -> Option<ChunkPos> {
        let pos = self.queue.pop_front()?;
        self.waiting.remove(&pos);
        Some(pos)
    }
}

/// Лежит ли чанк не дальше `range` чанков хотя бы от одного из `centers`.
fn near(centers: &[ChunkPos], (x, z): ChunkPos, range: i32) -> bool {
    centers
        .iter()
        .any(|&(cx, cz)| (x - cx).abs().max((z - cz).abs()) <= range)
}

/// Видимый чанк держит и соседей: без них не пройти постобработку и тики.
fn hold(slots: &mut FxHashMap<ChunkPos, Slot>, dirty: &mut Vec<ChunkPos>, pos: ChunkPos) {
    for p in around(pos) {
        let slot = slots.entry(p).or_default();
        slot.users += 1;
        if slot.users == 1 {
            dirty.push(p);
        }
    }
}

fn unhold(slots: &mut FxHashMap<ChunkPos, Slot>, dirty: &mut Vec<ChunkPos>, pos: ChunkPos) {
    for p in around(pos) {
        if let Some(slot) = slots.get_mut(&p) {
            slot.users -= 1;
            if slot.users == 0 {
                dirty.push(p);
            }
        }
    }
}

struct Player {
    name: String,
    uuid: u128,
    /// Адрес, с которого пришел, без порта.
    ip: String,
    entity_id: i32,
    out: Outbox,
    position: [f64; 3],
    rotation: (f32, f32),
    tracker: Tracker,
    pace: Pace,
    view_distance: i32,
    /// Номер перемещения, которое клиент еще не подтвердил: до того его движения не принимаются.
    teleport: Option<i32>,
    keep_alive_at: Instant,
    keep_alive_pending: Option<i64>,
    /// Инвентарь в номерах `InventoryMenu`.
    inventory: [Option<Stack>; 46],
    /// Инвентарь как окно, открытое окно хранилища или верстака, стопка в руке и номер последнего
    /// окна.
    own: containers::Window,
    window: Option<containers::Window>,
    carried: Option<Stack>,
    windows: i32,
    /// Эндер-сундук свой у каждого игрока и пока живет, только пока игрок на сервере.
    ender: Vec<Option<Stack>>,
    /// Выбранная ячейка пояса, 0..9.
    held: usize,
    sneaking: bool,
    /// Нажатые клавиши движения из `player_input`.
    keys: u8,
    /// Номер лодки, в которой сидит.
    riding: Option<i32>,
    sprinting: bool,
    flying: bool,
    /// Планирует на крыльях, и сколько тиков уже.
    gliding: bool,
    glide: u32,
    /// Скорость по горизонтали в прошлом движении и уперся ли клиент в стену сейчас.
    speed: f64,
    bumped: bool,
    on_ground: bool,
    game_mode: u8,
    digging: survival::Digging,
    vitals: health::Vitals,
    xp: experience::Experience,
    /// Видимые слои скина и ведущая рука из настроек клиента.
    skin_parts: u8,
    main_hand: i32,
    /// Кто этого игрока видит и что им о нем разослано.
    watchers: BTreeSet<u64>,
    sent: entities::Sent,
    combat: combat::Combat,
    /// Сколько тиков портал еще не действует и ждет ли игрок перехода.
    portal_cooldown: i32,
    /// Сколько тиков игрок набрал в портале Нижнего мира.
    portal_time: i32,
    travelling: bool,
    /// Клиент показывает титры после Края: игрока в мире нет, пока он не вернется.
    won: bool,
    seen_credits: bool,
    /// Достижения и открытые рецепты.
    advances: advancements::Progress,
    book: recipebook::RecipeBook,
    stats: stats::Stats,
    /// Номер сущности, чьими глазами смотрит наблюдатель.
    camera: Option<i32>,
    /// Когда игрок в последний раз что-то делал: по этому считается простой.
    active: Instant,
    /// Сон в кровати и своя точка возрождения.
    sleep: sleeping::Sleep,
    respawn: Option<sleeping::Respawn>,
    /// Где умер в последний раз.
    death: Option<(&'static str, Pos)>,
    /// Метки `/tag`.
    tags: BTreeSet<String>,
    /// Заданное командой `/attribute`.
    attributes: crate::effects::Commanded,
    /// Свой значок на полоске локатора.
    icon: waypoints::Icon,
    /// Номера карт в инвентаре на прошлом тике.
    maps: BTreeSet<i32>,
    /// Прочитанное из файла игрока при входе: поля, которых сервер не знает, уйдут обратно.
    saved: Option<Arc<Tag>>,
}

/// На сколько тиков полета вперед берутся чанки.
const LOOKAHEAD_TICKS: f64 = 80.0;
/// Быстрее этого, в блоках за тик, игрок летит: пешком запас не нужен.
const FLYING: f64 = 0.4;
/// Больше этого за тик не пролетают: это перенос, а не скорость.
const JUMPED: f64 = 10.0;

/// Куда и как быстро движется игрок по горизонтали, сглаженно: пакеты движения приходят неровно.
#[derive(Default)]
struct Pace {
    from: [f64; 2],
    speed: [f64; 2],
    /// Чанк впереди по курсу, отданный в прошлый раз.
    to: ChunkPos,
}

impl Pace {
    /// Раз в тик: чанк, где игрок окажется через [`LOOKAHEAD_TICKS`], не дальше `limit` чанков.
    fn lead(&mut self, position: [f64; 3], limit: u32) -> ChunkPos {
        let now = [position[0], position[2]];
        let step = [now[0] - self.from[0], now[1] - self.from[1]];
        self.from = now;
        if step[0].hypot(step[1]) > JUMPED {
            self.speed = [0.0; 2];
        } else {
            self.speed = std::array::from_fn(|i| self.speed[i] * 0.8 + step[i] * 0.2);
        }
        let speed = self.speed[0].hypot(self.speed[1]);
        let scale = if speed < FLYING {
            0.0
        } else {
            (f64::from(limit) * 16.0 / speed).min(LOOKAHEAD_TICKS)
        };
        self.to = chunk_of([
            position[0] + self.speed[0] * scale,
            position[1],
            position[2] + self.speed[1] * scale,
        ]);
        self.to
    }
}

/// Отдает клиенту пакет чанков из `batch`; пустой не шлется.
fn send_batch(player: &Player, slots: &FxHashMap<ChunkPos, Slot>, batch: &[ChunkPos]) {
    if batch.is_empty() {
        return;
    }
    player.out.packet(play::chunk_batch_start());
    for pos in batch {
        let chunk = slots.get(pos).and_then(|s| s.chunk.clone());
        player
            .out
            .chunk(chunk.expect("в очереди только готовые чанки"));
    }
    player
        .out
        .packet(play::chunk_batch_finished(batch.len() as i32));
}

/// Зерно случайных чисел мира: ваниль берет его из часов.
fn seed_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos() as i64)
}

fn chunk_of(position: [f64; 3]) -> ChunkPos {
    (
        (position[0].floor() as i32) >> 4,
        (position[2].floor() as i32) >> 4,
    )
}

/// Мир одного измерения: его игроки, чанки и летящие блоки.
pub struct Game<'a> {
    shared: &'a Shared,
    dimension: &'static Dimension,
    players: BTreeMap<u64, Player>,
    slots: FxHashMap<ChunkPos, Slot>,
    /// Чанки, на которые у службы генерации есть билет.
    requested: HashSet<ChunkPos, FxBuild>,
    /// Чанки, у которых за тик изменилось число пользователей.
    dirty: Vec<ChunkPos>,
    /// Чанки, которым, возможно, пора пройти постобработку.
    unfinished: Unfinished,
    /// Печи под присмотром тика.
    furnaces: FxHashMap<Pos, furnaces::Live>,
    stands: FxHashMap<Pos, stands::Live>,
    campfires: FxHashMap<Pos, campfires::Live>,
    hives: FxHashMap<Pos, mobs::bees::Hive>,
    spawners: spawners::Cages,
    vaults: vaults::Vaults,
    trials: trial_spawners::Trials,
    /// Идет взрыв заряженного крипера: первый подходящий убитый теряет голову.
    beheading: bool,
    /// Тики до следующей попытки появления фантомов.
    phantom_wait: i32,
    peddler: mobs::trader::Peddler,
    raids: mobs::raid::Raids,
    shots: projectiles::Shots,
    rockets: flight::Rockets,
    hooks: fishing::Hooks,
    knots: mobs::leash::Knots,
    /// Настройки ядра: чем оно отступает от ванили.
    tuning: crate::tuning::Tuning,
    spawn: [f64; 3],
    spawn_angle: (f32, f32),
    game_time: i64,
    /// Тики сервера: идут и когда мир остановлен командой `tick`.
    ticks: i64,
    /// Идет ли мир в этом тике.
    running: bool,
    /// Темп для вошедших: частота, остановлен ли, сколько шагов осталось.
    pace: (f32, bool, i32),
    border: WorldBorder,
    /// Чанки `forceload` в порядке их записи.
    forced: BTreeSet<(i64, ChunkPos)>,
    forced_changed: bool,
    /// Прибывшие порталом, что еще не вышли из него: номер и тики.
    settled: BTreeMap<i32, i32>,
    /// Копия общих часов, их ведет координатор измерений.
    clocks: [ClockData; 2],
    weather: weather::Weather,
    /// Падающие блоки в полете.
    falling: Vec<falling::Thrown>,
    /// Взведенный динамит по номерам сущностей.
    tnt: BTreeMap<i32, tnt::Lit>,
    /// Предметы на земле по номерам сущностей.
    drops: drops::Drops,
    /// Сферы опыта по номерам сущностей.
    orbs: orbs::Orbs,
    /// Существа по номерам сущностей.
    mobs: mobs::Mobs,
    /// Рамки, картины и стойки.
    decor: grid::Grid<decor::Decor>,
    boats: grid::Grid<boats::Boat>,
    carts: grid::Grid<carts::Cart>,
    /// Нажатые сенсорные рельсы и тик, когда проверить каждую снова.
    detectors: BTreeMap<placement::Pos, i64>,
    bolts: BTreeMap<i32, lightning::Bolt>,
    /// Драконы Края по номерам сущностей; за номером каждого идут номера его частей.
    dragons: BTreeMap<i32, Box<dragon::Dragon>>,
    clouds: clouds::Clouds,
    ender_eyes: BTreeMap<i32, ender_eyes::Eye>,
    /// Жители, чьи сделки надо составить в потоке поисков: номер, набор, край и место.
    wanted_deals: Vec<(i32, String, String, [f64; 3])>,
    /// Заказанные сделки: номер поиска и жителя.
    awaited_deals: Vec<(u64, i32)>,
    gateways: gateway::Gateways,
    fireballs: clouds::Fireballs,
    /// Бой с драконом: только в Краю.
    fight: Option<fight::Fight>,
    /// Громоотводы измерения: в них целятся молнии.
    rods: BTreeSet<Pos>,
    /// Отдача от щита существам: номер и направление. Отдается после их тика.
    recoils: Vec<(i32, f64, f64)>,
    /// Кто сейчас правит табличку на этом месте.
    sign_editors: FxHashMap<placement::Pos, u64>,
    hoppers: hoppers::Hoppers,
    /// Раздатчики и выбрасыватели, сработавшие и еще не выдавшие.
    dispensing: Vec<Pos>,
    /// Вести командным блокам: `true` это их тик, иначе поменялся сосед.
    commanded: Vec<(Pos, bool)>,
    /// Поставленные тыквы: из них может сложиться голем.
    constructs: Vec<Pos>,
    songs: holders::Songs,
    /// Маяки прогруженных чанков.
    beacons: BTreeMap<Pos, beacons::Beacon>,
    conduits: BTreeMap<Pos, conduits::Conduit>,
    /// Подозрительные блоки, которые сейчас чистят.
    brushed: BTreeMap<Pos, brush::Dusting>,
    /// Файлы сущностей; без сохраняемого мира их нет.
    stored: Option<stored::Stored>,
    meter: Meter,
    focus_changed: bool,
    saved: Option<&'a Saved>,
    /// Идет автосохранение: еще остались измененные чанки.
    autosaving: bool,
    /// Случайные числа мира: возраст посаженных лоз, пятна мшистого ковра.
    random: LegacyRandom,
    /// `Level.randValue`: выбор клеток случайных тиков.
    cell_seed: i32,
    /// Пакеты для всех игроков сервера, их разошлет общий цикл.
    outgoing: Vec<Vec<u8>>,
    /// Сообщения не всем: их разносят по измерениям вместе с `outgoing`.
    notices: Vec<(teams::Audience, Vec<u8>)>,
    /// Команды игроков, исполняет их общий цикл: они касаются всех измерений.
    commands: Vec<(u64, String)>,
    /// Запросы подсказок: игрок, номер запроса и строка.
    suggests: Vec<(u64, i32, String)>,
    /// Запросы окна правил игры: кто и что просит изменить; пустой список это просьба прислать.
    rule_requests: Vec<(u64, Vec<(String, String)>)>,
    /// Правила блоков, уже отданные службе чанков.
    applied_rules: BlockRules,
    /// Досмотревшие титры, их забирает Верхний мир.
    respawns: Vec<u64>,
    /// Сколько здесь людей и сколько из них спит.
    sleepers: sleeping::Sleepers,
    /// Ночь проспали: общие часы пора перевести на утро.
    night_skipped: bool,
    /// Закрытые окна, о которых блоки еще не знают.
    closing: Vec<(containers::Storage, Vec<Pos>)>,
    /// События, слышные всему серверу: номер и место.
    heard: Vec<(i32, (i32, i32, i32))>,
    /// Порталы измерения и чанки, где их список еще не записан.
    portals: BTreeSet<Pos>,
    changed_portals: BTreeSet<ChunkPos>,
    changed_rods: BTreeSet<ChunkPos>,
}

impl<'a> Game<'a> {
    pub fn new(
        shared: &'a Shared,
        dimension: &'static Dimension,
        saved: Option<&'a Saved>,
        level: &LevelInfo,
        (x, y, z): (i32, i32, i32),
    ) -> Self {
        let mut game = Self {
            shared,
            dimension,
            players: BTreeMap::new(),
            slots: HashMap::default(),
            unfinished: Unfinished::default(),
            furnaces: FxHashMap::default(),
            stands: FxHashMap::default(),
            campfires: FxHashMap::default(),
            hives: FxHashMap::default(),
            spawners: spawners::Cages::default(),
            vaults: vaults::Vaults::new(),
            trials: trial_spawners::Trials::new(),
            beheading: false,
            phantom_wait: 0,
            peddler: mobs::trader::Peddler::default(),
            raids: mobs::raid::Raids::default(),
            shots: projectiles::Shots::new(),
            rockets: Default::default(),
            hooks: fishing::Hooks::new(),
            knots: mobs::leash::Knots::new(),
            tuning: crate::tuning::Tuning::VANILLA,
            requested: HashSet::default(),
            dirty: Vec::new(),
            spawn: [f64::from(x) + 0.5, f64::from(y), f64::from(z) + 0.5],
            spawn_angle: level.spawn_angle,
            game_time: level.game_time,
            ticks: level.game_time,
            forced: BTreeSet::new(),
            forced_changed: false,
            settled: BTreeMap::new(),
            running: true,
            pace: (20.0, false, 0),
            border: saved.map_or_else(WorldBorder::default, |saved| {
                let found = saved.dir.dimension_data(dimension, border::RECORD);
                let found = found.unwrap_or_else(|e| {
                    eprintln!("граница мира не прочитана: {e}");
                    None
                });
                WorldBorder::load(found.as_ref())
            }),
            clocks: level.clocks,
            weather: weather::Weather::new(level.weather),
            falling: Vec::new(),
            tnt: BTreeMap::new(),
            drops: drops::Drops::default(),
            orbs: Default::default(),
            mobs: Default::default(),
            decor: Default::default(),
            boats: Default::default(),
            carts: Default::default(),
            detectors: BTreeMap::new(),
            bolts: Default::default(),
            dragons: BTreeMap::new(),
            clouds: Default::default(),
            ender_eyes: BTreeMap::new(),
            wanted_deals: Vec::new(),
            awaited_deals: Vec::new(),
            gateways: Default::default(),
            fireballs: Default::default(),
            fight: (dimension.id == Dimension::END.id).then(|| {
                let record = saved.and_then(|saved| {
                    let found = saved.dir.dimension_data(dimension, fight::RECORD);
                    found.unwrap_or_else(|e| {
                        eprintln!("бой с драконом не прочитан: {e}");
                        None
                    })
                });
                let bar = u128::from(seed_now() as u64) << 64 | 0xD4A6_0000_0000_B055;
                fight::Fight::load(record.as_ref(), shared.world.seed, bar)
            }),
            rods: saved.map_or_else(BTreeSet::new, |saved| {
                load_points(&saved.dir.poi_dir(dimension), ROD).unwrap_or_else(|e| {
                    eprintln!("громоотводы не прочитаны: {e}");
                    BTreeSet::new()
                })
            }),
            changed_rods: BTreeSet::new(),
            recoils: Vec::new(),
            sign_editors: Default::default(),
            hoppers: Default::default(),
            dispensing: Vec::new(),
            commanded: Vec::new(),
            constructs: Vec::new(),
            songs: Default::default(),
            beacons: Default::default(),
            conduits: Default::default(),
            brushed: Default::default(),
            stored: saved.map(|saved| stored::Stored::new(saved.dir.entity_dir(dimension))),
            meter: Meter::default(),
            focus_changed: false,
            saved,
            autosaving: false,
            random: LegacyRandom::new(seed_now()),
            cell_seed: seed_now() as i32,
            outgoing: Vec::new(),
            notices: Vec::new(),
            commands: Vec::new(),
            suggests: Vec::new(),
            rule_requests: Vec::new(),
            applied_rules: BlockRules::default(),
            respawns: Vec::new(),
            sleepers: Default::default(),
            night_skipped: false,
            closing: Vec::new(),
            heard: Vec::new(),
            portals: saved.map_or_else(BTreeSet::new, |saved| {
                load_points(&saved.dir.poi_dir(dimension), NETHER_PORTAL).unwrap_or_else(|e| {
                    eprintln!("порталы не прочитаны: {e}");
                    BTreeSet::new()
                })
            }),
            changed_portals: BTreeSet::new(),
        };
        game.load_forced();
        game
    }

    /// Часы служб чанков перед первым тиком.
    fn start(&self, service: &ChunkService) {
        service.set_time(self.game_time);
        service.set_day_time(self.day_time());
    }

    /// Какие из общих часов идут в этом измерении: у Края свои, остальные смотрят на Верхний мир.
    fn clock_index(&self) -> usize {
        usize::from(self.dimension.index() == Dimension::END.index())
    }

    /// Правила игры, от которых зависят блоки.
    fn block_rules(&self) -> BlockRules {
        let rules = &self.shared.rules;
        BlockRules {
            fire_radius: rules.get(Rule::FireSpreadRadius),
            water_conversion: rules.on(Rule::WaterSourceConversion),
            lava_conversion: rules.on(Rule::LavaSourceConversion),
            vines_spread: rules.on(Rule::SpreadVines),
            snow_layers: rules.get(Rule::MaxSnowAccumulationHeight),
            tnt_explodes: rules.on(Rule::TntExplodes),
        }
    }

    fn day_time(&self) -> i64 {
        self.clocks[self.clock_index()].total_ticks
    }


    /// Ни игроков, ни чанков: тику почти нечего делать.
    fn idle(&self) -> bool {
        self.players.is_empty() && self.slots.is_empty()
    }

    fn has_player(&self, id: u64) -> bool {
        self.players.contains_key(&id)
    }

    fn player_count(&self) -> usize {
        self.players.len()
    }

    fn player_by_uuid(&self, uuid: u128) -> Option<u64> {
        self.players
            .iter()
            .find(|(_, p)| p.uuid == uuid)
            .map(|(&id, _)| id)
    }

    fn identity(&self, id: u64) -> Option<(u128, String, u8)> {
        let player = self.players.get(&id)?;
        Some((player.uuid, player.name.clone(), player.game_mode))
    }

    /// Кто сейчас здесь, для списка игроков.
    fn roster(&self) -> impl Iterator<Item = (u128, String, u8)> {
        let players = self.players.values();
        players.map(|p| (p.uuid, p.name.clone(), p.game_mode))
    }

    /// `DedicatedServer.isUnderSpawnProtection`: вокруг точки появления строят только операторы,
    /// пока они вообще назначены.
    fn protected(&self, id: u64, pos: (i32, i32, i32)) -> bool {
        let radius = self.shared.config.spawn_protection;
        if radius <= 0 || self.dimension.id != Dimension::OVERWORLD.id {
            return false;
        }
        let (x, _, z) = self.spawn_block();
        let Some(player) = self.players.get(&id) else {
            return false;
        };
        let ops = self.shared.ops.lock().expect("список операторов");
        !ops.is_empty()
            && ops.level(player.uuid) == 0
            && (pos.0 - x).abs().max((pos.2 - z).abs()) <= radius
    }

    fn spawn_block(&self) -> (i32, i32, i32) {
        let [x, y, z] = self.spawn.map(|v| v.floor() as i32);
        (x, y, z)
    }

    fn level(&self) -> LevelInfo {
        LevelInfo {
            seed: self.shared.world.seed,
            spawn: Some(self.spawn_block()),
            spawn_angle: self.spawn_angle,
            game_time: self.game_time,
            clocks: self.clocks,
            weather: self.weather.data,
            difficulty: self.shared.difficulty(),
        }
    }

    /// Выгружает ненужные чанки и по расписанию сохраняет измененные.
    fn keep_world(&mut self, service: &ChunkService) {
        let Some(saved) = self.saved else {
            return;
        };
        saved.stores[self.dimension.index()].set_time(self.game_time);
        // после `save-off` на диск не уходит ничего из мира, поэтому и выгружать нечего
        if !self.shared.autosave.load(Ordering::Relaxed) {
            self.autosaving = false;
            return;
        }
        if self.ticks % UNLOAD_EVERY == 0 {
            service.unload(UNLOAD_GRACE, UNLOAD_AT_ONCE);
        }
        if self.ticks % AUTOSAVE_EVERY == 0 {
            self.flush_furnaces(None, service);
            self.flush_stands(None, service);
            self.flush_campfires(None, service);
            self.flush_hives(None, service);
            self.flush_spawners(None, service);
            self.flush_vaults(None, service);
            self.flush_trials(None, service);
            self.autosaving = true;
        }
        if self.autosaving {
            self.autosaving = service.save_dirty(AUTOSAVE_PER_TICK) == AUTOSAVE_PER_TICK;
        }
    }

    fn tick(&mut self, service: &ChunkService) {
        let shared = self.shared;
        let mut lap = Lap::start(shared.pulse.as_deref());
        let running = self.running;
        self.ticks += 1;
        if running {
            self.border.tick();
        }
        if self.dimension.weather && running {
            let running = shared.rules.on(Rule::AdvanceWeather);
            for packet in self.weather.advance(&mut self.random, running) {
                self.broadcast(&packet);
            }
            let (rain, thunder) = self.weather.levels();
            service.set_weather(rain, thunder);
        }
        lap.mark("погода");
        let rules = self.block_rules();
        if rules != self.applied_rules {
            service.set_block_rules(rules);
            self.applied_rules = rules;
        }
        if running {
            service.set_time(self.game_time);
            service.set_day_time(self.day_time());
        }
        self.tick_digging(service);
        lap.mark("копание");
        self.tick_vitals(service);
        lap.mark("здоровье");
        if running {
            self.run_block_ticks(service);
            lap.mark("тики блоков");
            self.run_fluid_ticks(service);
            lap.mark("тики жидкостей");
            self.run_random_ticks(service);
            lap.mark("случайные тики");
            self.run_block_events(service);
            lap.mark("события блоков");
        }
        self.run_falling(service);
        lap.mark("падающие блоки");
        self.run_tnt(service);
        lap.mark("динамит");
        self.tick_drops();
        lap.mark("предметы");
        self.tick_orbs();
        lap.mark("опыт");
        if running {
            self.tick_fight(service);
            self.spawn_naturally();
            self.spawn_phantoms();
            self.spawn_trader();
            self.tick_raids(service);
            self.tick_patrols();
            self.tick_spawners(service);
            self.tick_vaults(service);
            self.tick_trials(service);
        }
        self.run_constructs(service);
        self.tick_mobs(service);
        self.tick_shots(service);
        self.tick_gliding();
        self.tick_rockets(service);
        self.tick_compasses();
        self.tick_beacons();
        self.tick_brushed(service);
        self.tick_conduits(service);
        self.tick_hooks();
        self.tick_gateways(service);
        self.tick_decor(service);
        self.tick_boats();
        self.tick_carts(service);
        self.tick_bolts(service);
        self.tick_dragons(service);
        self.tick_fireballs(service);
        self.tick_clouds(service);
        self.tick_ender_eyes();
        lap.mark("существа");
        if running {
            self.run_moving_blocks(service);
            lap.mark("поршни");
            self.tick_songs(service);
            self.tick_hoppers(service);
            lap.mark("воронки");
            self.tick_furnaces(service);
            lap.mark("печи");
            self.tick_stands(service);
            lap.mark("варка");
            self.tick_campfires(service);
            self.tick_hives(service);
            lap.mark("костры");
        }
        self.tick_sleep(service);
        lap.mark("сон");
        self.tick_maps();
        lap.mark("карты");
        self.tick_advancements();
        lap.mark("достижения");
        self.tick_stats();
        lap.mark("статистика");
        self.send_furnace_data();
        self.send_stand_data();
        self.check_windows(service);
        lap.mark("окна");
        self.sync_requests(service);
        lap.mark("запросы чанков");
        for chunk in service.poll() {
            let (pos, spawned) = (chunk.pos, !chunk.chunk.spawned.is_empty());
            self.chunk_ready(chunk);
            // сущности построек отдаются только чанку, который сервер и правда взял
            if spawned && self.slots.contains_key(&pos) {
                let records = service.take_spawned(pos);
                self.wake_spawned(pos, records);
            }
        }
        lap.mark("приход чанков");
        self.post_process(service);
        lap.mark("доводка чанков");
        self.keep_world(service);
        lap.mark("сохранение");

        let now = Instant::now();
        let mut silent = Vec::new();
        // часы клиент ведет сам, раз в секунду сверяется только время игры
        let time = (self.ticks % 20 == 0).then(|| play::set_time(self.game_time, &[]));
        for (&id, player) in &mut self.players {
            if now.duration_since(player.keep_alive_at) >= KEEP_ALIVE {
                if player.keep_alive_pending.is_some() {
                    silent.push(id);
                    continue;
                }
                let value = self.game_time;
                player.out.packet(play::keep_alive(value));
                player.keep_alive_pending = Some(value);
                player.keep_alive_at = now;
            }
            if let Some(packet) = &time {
                player.out.packet(packet.clone());
            }
            let batch = player.tracker.next_batch();
            send_batch(player, &self.slots, &batch);
        }
        for id in silent {
            self.kick(id, "Истекло время ожидания ответа", service);
        }
        self.kick_idle(now, service);
        lap.mark("рассылка");
        self.sync_players();
        lap.mark("видимость игроков");
        let (time, dimension) = (self.game_time, self.dimension.id);
        let spent = lap.finish(|| format!("тик {time}, {dimension}"));
        self.meter.tick(spent);
    }

    /// Сообщает службе генерации, какие чанки стали нужны и ненужны, и где стоят игроки.
    fn sync_requests(&mut self, service: &ChunkService) {
        self.look_ahead();
        if std::mem::take(&mut self.focus_changed) {
            let present = self.players.values().filter(|p| !p.won);
            let focus: Vec<(ChunkPos, ChunkPos)> =
                present.map(|p| (p.tracker.center(), p.pace.to)).collect();
            service.set_focus(&focus);
        }
        let mut request = Vec::new();
        let mut release = Vec::new();
        for pos in std::mem::take(&mut self.dirty) {
            if self.slots.get(&pos).is_some_and(|s| s.users > 0) {
                if self.requested.insert(pos) {
                    self.meter.requested(pos);
                    request.push(pos);
                }
            } else {
                self.slots.remove(&pos);
                if self.requested.remove(&pos) {
                    self.meter.released(pos);
                    release.push(pos);
                }
            }
        }
        if !release.is_empty() {
            // множество: чанки уходят сотнями, и каждую печь или воронку ищут среди них
            let gone: FxHashSet<ChunkPos> = release.iter().copied().collect();
            self.flush_furnaces(Some(&gone), service);
            self.flush_stands(Some(&gone), service);
            self.forget_hoppers(&gone);
            self.forget_songs(&gone);
            self.forget_beacons(&gone);
            self.forget_conduits(&gone);
            self.flush_campfires(Some(&gone), service);
            self.flush_hives(Some(&gone), service);
            self.flush_spawners(Some(&gone), service);
            self.flush_vaults(Some(&gone), service);
            self.flush_trials(Some(&gone), service);
            self.unload_entities(&gone);
            service.release(&release);
        }
        if !request.is_empty() {
            service.request(&request);
        }
    }

    fn chunk_ready(&mut self, full: FullChunk) {
        let pos = full.pos;
        self.meter.arrived(pos);
        let Some(slot) = self.slots.get_mut(&pos) else {
            return;
        };
        if slot.chunk.is_none() {
            slot.chunk = Some(Arc::new(CachedChunk::new(full, self.dimension)));
        }
        self.wake_furnaces(pos);
        self.wake_stands(pos);
        self.wake_hoppers(pos);
        self.wake_songs(pos);
        self.wake_beacons(pos);
        self.wake_conduits(pos);
        self.wake_campfires(pos);
        self.wake_hives(pos);
        self.wake_spawners(pos);
        self.wake_vaults(pos);
        self.wake_trials(pos);
        self.wake_entities(pos);
        // этот чанк мог замкнуть окно соседа
        for near in around(pos) {
            self.unfinished.push(near);
        }
        if finished(&self.slots, pos) {
            if self.players.values().any(|p| p.tracker.holds(pos)) {
                self.encode_ahead(pos);
            }
            for player in self.players.values_mut() {
                player.tracker.chunk_ready(pos);
            }
        }
    }

    /// Отдает достроенный чанк потокам, что соберут его кадр до отправки.
    fn encode_ahead(&self, pos: ChunkPos) {
        if let Some(chunk) = self.slots.get(&pos).and_then(|s| s.chunk.clone()) {
            // потоки живут до остановки сервера
            let _ = self.shared.prepare.send(Some(chunk));
        }
    }

    /// Постобработка видимых чанков, чьи соседи уже построены (`ChunkMap.prepareTickingChunk`).
    fn post_process(&mut self, service: &ChunkService) {
        let started = Instant::now();
        let mut marked_blocks = 0;
        // недоделанное остается в очереди и идет первым в следующем тике
        let mut done = Vec::new();
        let mut session = service.session();
        while let Some(pos) = self.unfinished.pop() {
            let marked = self
                .slots
                .get(&pos)
                .and_then(|s| s.chunk.as_ref())
                .is_some_and(|c| c.marked());
            if !marked || !self.players.values().any(|p| p.tracker.holds(pos)) {
                continue;
            }
            let data = &self.shared.world.blocks;
            let random = &mut self.random;
            // Окна еще нет: чанк вернется в список вместе с недостающим соседом.
            let Some(found) = session.post_process(pos, |view, marks| {
                for &mark in marks {
                    placement::post_process(data, view, mark, random);
                }
                marks.len()
            }) else {
                continue;
            };
            marked_blocks += found;
            done.push(pos);
            // пачка только что пришедших чанков не должна растягивать тик
            if started.elapsed() > POST_BUDGET {
                break;
            }
        }
        let edited = session.finish();
        let (chunks, changes) = (done.len(), edited.blocks.len());
        self.publish(edited);
        for pos in done {
            if finished(&self.slots, pos) {
                self.encode_ahead(pos);
                for player in self.players.values_mut() {
                    player.tracker.chunk_ready(pos);
                }
            }
        }
        let took = started.elapsed();
        if self.shared.pulse.is_some() && took > profile::SLOW {
            eprintln!(
                "[профиль] доводка: чанков {chunks}, пометок {marked_blocks}, изменено {changes}, {:.1} мс",
                took.as_secs_f64() * 1000.0
            );
        }
    }

    /// Берет заранее чанки по курсу летящих: к тому времени, как они станут видны, они уже готовы.
    fn look_ahead(&mut self) {
        let limit = self.shared.config.view_distance;
        let lookahead = self.shared.config.lookahead;
        for player in self.players.values_mut().filter(|p| !p.won) {
            let view = player.view_distance.clamp(2, limit.max(2));
            let before = player.pace.to;
            let lead = player.pace.lead(player.position, lookahead);
            self.focus_changed |= lead != before;
            let (added, removed) = player.tracker.set_ahead(lead, view);
            for pos in added {
                hold(&mut self.slots, &mut self.dirty, pos);
                // чанк мог уже лежать в памяти соседом видимого, тогда его никто не напомнит
                self.unfinished.push(pos);
                if finished(&self.slots, pos)
                    && let Some(chunk) = self.slots.get(&pos).and_then(|s| s.chunk.clone())
                {
                    let _ = self.shared.prepare.send(Some(chunk));
                }
            }
            for pos in removed {
                unhold(&mut self.slots, &mut self.dirty, pos);
            }
        }
    }

    /// Приводит набор чанков игрока в соответствие с его местом и дальностью.
    fn update_view(&mut self, id: u64) {
        let limit = self.shared.config.view_distance;
        let Some(player) = self.players.get_mut(&id).filter(|p| !p.won) else {
            return;
        };
        let view = player.view_distance.clamp(2, limit.max(2));
        let center = chunk_of(player.position);
        if center != player.tracker.center() {
            player
                .out
                .packet(play::set_chunk_cache_center(center.0, center.1));
            self.focus_changed = true;
        }
        let change = player.tracker.set_view(center, view);
        for (x, z) in change.forget {
            player.out.packet(play::forget_level_chunk(x, z));
        }
        // сначала новые: общие соседи не должны выгрузиться и загрузиться снова
        for &pos in &change.added {
            hold(&mut self.slots, &mut self.dirty, pos);
        }
        for pos in change.removed {
            unhold(&mut self.slots, &mut self.dirty, pos);
        }
        for pos in change.added {
            if finished(&self.slots, pos) {
                player.tracker.chunk_ready(pos);
            } else {
                self.unfinished.push(pos);
            }
        }
    }

    /// Номер часов в реестре клиента.
    fn clock_id(&self, clock: usize) -> i32 {
        let name = column_storage::CLOCK_NAMES[clock];
        self.shared.registries.id("world_clock", name).unwrap_or(0)
    }

    /// Все часы разом, для вошедшего в измерение.
    fn time_packet(&self) -> Vec<u8> {
        let clocks: [_; 2] = std::array::from_fn(|i| {
            let advancing = self.shared.rules.on(Rule::AdvanceTime);
            clock::network(self.clock_id(i), &self.clocks[i], advancing)
        });
        play::set_time(self.game_time, &clocks)
    }

    fn broadcast(&self, packet: &[u8]) {
        for player in self.players.values() {
            player.out.packet(packet.to_vec());
        }
    }

    fn broadcast_except(&self, id: u64, packet: &[u8]) {
        for (&other, player) in &self.players {
            if other != id {
                player.out.packet(packet.to_vec());
            }
        }
    }

    fn announce(&mut self, text: &Text) {
        println!("{}", self.shared.language.render(text));
        self.outgoing.push(play::system_chat(text, false));
    }

    /// Уровень прав игрока.
    fn permission(&self, uuid: u128) -> u8 {
        self.shared
            .ops
            .lock()
            .expect("список операторов")
            .level(uuid)
    }

    /// Сообщает клиенту его уровень прав и дерево доступных команд
    /// (`PlayerList.sendPlayerPermissionLevel`).
    fn send_permissions(&self, player: &Player) {
        let level = self.permission(player.uuid);
        // события сущности 24..28 это уровни прав 0..4
        player
            .out
            .packet(play::entity_event(player.entity_id, 24 + level));
        let tree = &self.shared.command_packets[usize::from(level)];
        player.out.packet(tree.clone());
    }

    fn info<'p>(
        uuid: u128,
        name: &'p str,
        mode: u8,
        profiles: &'p std::collections::HashMap<u128, Vec<Property>>,
    ) -> play::PlayerInfo<'p> {
        play::PlayerInfo {
            properties: profiles.get(&uuid).map_or(&[], Vec::as_slice),
            uuid,
            name,
            game_mode: i32::from(mode),
            latency: 0,
        }
    }

    fn spawn_info(&self, mode: u8, death: Option<(&'static str, Pos)>) -> play::SpawnInfo<'static> {
        play::SpawnInfo {
            dimension_type: self
                .shared
                .registries
                .id("dimension_type", self.dimension.id)
                .unwrap_or(0),
            dimension: self.dimension.id,
            hashed_seed: obfuscate_seed(self.shared.world.seed),
            game_mode: mode,
            previous_game_mode: -1,
            debug: false,
            flat: self.shared.world.generation(self.dimension).flat(),
            death,
            portal_cooldown: 0,
            sea_level: self.shared.world.generation(self.dimension).sea_level,
        }
    }

    /// Граница, часы, точка появления и погода измерения (`PlayerList.sendLevelInfo`).
    fn send_level_info(&self, player: &Player) {
        let out = &player.out;
        out.packet(self.border_packet());
        out.packet(self.time_packet());
        out.packet(play::set_default_spawn_position(
            Dimension::OVERWORLD.id,
            self.spawn_block(),
            self.spawn_angle.0,
            self.spawn_angle.1,
        ));
        for packet in self.weather.greeting() {
            out.packet(packet);
        }
        out.packet(play::game_event(play::LEVEL_CHUNKS_LOAD_START, 0.0));
        let (rate, frozen, steps) = self.pace;
        out.packet(play::ticking_state(rate, frozen));
        out.packet(play::ticking_step(steps));
    }

    /// Новый игрок; `others` это игроки всех измерений для его списка, `saved` его данные из мира.
    fn join(&mut self, joined: Joined, others: &[(u128, String, u8)], saved: Option<Arc<Tag>>) {
        let mode = self.shared.default_mode.load(Ordering::Relaxed);
        let entity_id = self.shared.entity_id();
        let teleport = self.shared.teleport_id();
        let mut player = Player {
            name: joined.name,
            uuid: joined.uuid,
            ip: joined.ip,
            entity_id,
            out: joined.out,
            position: self.spawn,
            rotation: self.spawn_angle,
            tracker: Tracker::default(),
            pace: Pace::default(),
            view_distance: joined.settings.view_distance,
            teleport: Some(teleport),
            keep_alive_at: Instant::now(),
            keep_alive_pending: None,
            inventory: std::array::from_fn(|_| None),
            own: containers::Window::own(),
            window: None,
            carried: None,
            windows: 0,
            ender: vec![None; 27],
            held: 0,
            sneaking: false,
            keys: 0,
            riding: None,
            sprinting: false,
            flying: mode == survival::SPECTATOR,
            gliding: false,
            glide: 0,
            speed: 0.0,
            bumped: false,
            on_ground: false,
            game_mode: mode,
            digging: survival::Digging::default(),
            vitals: health::Vitals::default(),
            xp: Default::default(),
            skin_parts: joined.settings.skin_parts,
            main_hand: joined.settings.main_hand,
            watchers: BTreeSet::new(),
            combat: Default::default(),
            sent: entities::Sent::new(
                self.spawn,
                joined.settings.skin_parts,
                joined.settings.main_hand,
            ),
            portal_cooldown: 0,
            portal_time: 0,
            travelling: false,
            won: false,
            seen_credits: false,
            advances: Default::default(),
            book: Default::default(),
            stats: Default::default(),
            camera: None,
            active: Instant::now(),
            sleep: Default::default(),
            respawn: None,
            death: None,
            tags: BTreeSet::new(),
            attributes: Default::default(),
            icon: Default::default(),
            maps: BTreeSet::new(),
            saved,
        };
        if let Some(data) = player.saved.clone() {
            let (table, effects) = (&self.shared.item_table, &self.shared.effects);
            playerdata::restore(&mut player, &data, table, effects);
            if self.shared.config.force_game_mode && player.game_mode != mode {
                player.game_mode = mode;
                player.flying = mode == survival::SPECTATOR;
            }
            // сохраненному игроку без зерна стола оно выдается при загрузке
            if player.xp.seed() == 0 {
                player.xp.reseed(self.random.next_int());
            }
            player.sent = entities::Sent::new(player.position, player.skin_parts, player.main_hand);
        }
        let mode = player.game_mode;
        let config = &self.shared.config;
        let view = player.view_distance.clamp(2, config.view_distance.max(2));

        let out = &player.out;
        out.packet(play::login(&play::Login {
            entity_id: player.entity_id,
            hardcore: config.hardcore,
            dimensions: &Dimension::ALL.map(|d| d.id),
            max_players: config.max_players as i32,
            view_distance: view,
            simulation_distance: config.simulation_distance,
            reduced_debug_info: self.shared.rules.on(Rule::ReducedDebugInfo),
            show_death_screen: !self.shared.rules.on(Rule::ImmediateRespawn),
            limited_crafting: self.shared.rules.on(Rule::LimitedCrafting),
            spawn: self.spawn_info(mode, player.death),
            online_mode: config.online_mode,
            enforces_secure_chat: false,
        }));
        let difficulty = self.shared.difficulty();
        out.packet(play::change_difficulty(i32::from(difficulty), false));
        let abilities = survival::abilities(mode, player.flying);
        out.packet(play::player_abilities(abilities, 0.05, 0.1));
        out.packet(play::set_held_slot(player.held as i32));
        out.packet(self.shared.recipes.sync.clone());
        self.send_permissions(&player);
        out.packet(play::player_position(
            teleport,
            player.position,
            [0.0; 3],
            player.rotation.0,
            player.rotation.1,
            0,
        ));

        let profiles = self.shared.profiles.lock().expect("профили");
        let mut everyone: Vec<play::PlayerInfo> = others
            .iter()
            .map(|(uuid, name, mode)| Self::info(*uuid, name, *mode, &profiles))
            .collect();
        everyone.push(Self::info(player.uuid, &player.name, mode, &profiles));
        out.packet(play::player_info_add(&everyone));
        drop(profiles);
        self.send_level_info(&player);
        let center = chunk_of(player.position);
        out.packet(play::set_chunk_cache_center(center.0, center.1));

        self.players.insert(joined.id, player);
        self.send_recipe_book(joined.id);
        self.load_advancements(joined.id);
        self.load_stats(joined.id);
        self.send_inventory(joined.id);
        self.resend_effects(joined.id);
        self.focus_changed = true;
        self.update_view(joined.id);
    }

    /// Данные игрока в том виде, в каком они сейчас лягут в файл.
    fn player_data(&self, id: u64) -> Option<(u128, Tag)> {
        let player = self.players.get(&id)?;
        let data = playerdata::snapshot(
            player,
            self.dimension.id,
            &self.shared.item_table,
            &self.shared.effects,
            player.saved.as_deref(),
        );
        Some((player.uuid, data))
    }

    fn write_player(&self, id: u64) {
        let Some(saved) = self.saved else {
            return;
        };
        let Some((uuid, data)) = self.player_data(id) else {
            return;
        };
        if let Err(e) = saved.dir.save_player(uuid, &data) {
            eprintln!("данные игрока не сохранены: {e}");
        }
        self.save_advancements(id);
        self.save_stats(id);
    }

    /// Записывает всех игроков измерения.
    fn write_players(&self) {
        for &id in self.players.keys() {
            self.write_player(id);
        }
    }

    fn leave(&mut self, id: u64, service: &ChunkService) {
        self.wake(id, true, service);
        // стопка в руке и сетки крафта у ушедшего падают в мир
        let carried = self.players.get_mut(&id).and_then(|p| p.carried.take());
        for stack in carried.into_iter().chain(self.take_crafting(id)) {
            self.throw(id, stack);
        }
        self.drop_window(id);
        self.award_custom(id, "leave_game", 1);
        self.write_player(id);
        self.leave_fight(id);
        self.leave_withers(id);
        let Some(player) = self.players.remove(&id) else {
            return;
        };
        self.release_leashes(player.uuid);
        for pos in player.tracker.held() {
            unhold(&mut self.slots, &mut self.dirty, pos);
        }
        self.focus_changed = true;
        self.release_maps(id, &player);
        self.forget_player(id, &player);
        self.outgoing.push(play::player_info_remove(&[player.uuid]));
        let name = self.team_name(&player.name, Text::literal(player.name.clone()));
        let left = Text::translate("multiplayer.player.left", vec![name]);
        self.announce(&left.colored("yellow"));
    }

    fn kick(&mut self, id: u64, reason: impl Into<Text>, service: &ChunkService) {
        if let Some(player) = self.players.get(&id) {
            player.out.packet(play::disconnect(&reason.into()));
            player.out.close();
            self.leave(id, service);
        }
    }

    /// Выгоняет простоявших дольше, чем разрешает `setidletimeout`.
    fn kick_idle(&mut self, now: Instant, service: &ChunkService) {
        let minutes = self.shared.idle_minutes.load(Ordering::Relaxed);
        if minutes <= 0 {
            return;
        }
        let limit = Duration::from_secs(u64::from(minutes.unsigned_abs()) * 60);
        let idle: Vec<u64> = self
            .players
            .iter()
            .filter(|(_, p)| !p.won && now.duration_since(p.active) > limit)
            .map(|(&id, _)| id)
            .collect();
        for id in idle {
            let reason = Text::translate("multiplayer.disconnect.idling", Vec::new());
            self.kick(id, reason, service);
        }
    }

    /// Переносит игрока в пределах измерения.
    fn teleport(&mut self, id: u64, position: [f64; 3], rotation: (f32, f32)) {
        self.unseat(id);
        let teleport = self.shared.teleport_id();
        let Some(player) = self.players.get_mut(&id) else {
            return;
        };
        player.position = position;
        player.rotation = rotation;
        player.vitals.fall = 0.0;
        player.combat.halt();
        player.teleport = Some(teleport);
        let (yaw, pitch) = rotation;
        player.out.packet(play::player_position(
            teleport, position, [0.0; 3], yaw, pitch, 0,
        ));
        self.update_view(id);
    }

    fn packet(&mut self, id: u64, packet: Play, service: &ChunkService) {
        let Some(player) = self.players.get_mut(&id) else {
            return;
        };
        // взгляд и связь сами по себе простоя не прерывают (`resetLastActionTime`)
        if matches!(
            packet,
            Play::Chat(_)
                | Play::Command(_)
                | Play::Action(_)
                | Play::UseItemOn(_)
                | Play::UseItem(_)
                | Play::ContainerClick(_)
                | Play::Swing(_)
                | Play::Attack(_)
                | Play::Interact { .. }
                | Play::PlayerCommand(_)
                | Play::SetCarriedItem(_)
        ) || matches!(packet, Play::PlayerInput(keys) if keys != 0)
        {
            player.active = Instant::now();
        }
        match packet {
            Play::AcceptTeleportation(n) => {
                if player.teleport == Some(n) {
                    player.teleport = None;
                }
            }
            Play::ChunkBatchReceived(rate) => player.tracker.batch_received(rate),
            Play::ClientInformation(info) => {
                player.view_distance = i32::from(info.view_distance);
                player.skin_parts = info.skin_parts;
                player.main_hand = info.main_hand;
                self.update_view(id);
            }
            Play::KeepAlive(value) => {
                if player.keep_alive_pending == Some(value) {
                    player.keep_alive_pending = None;
                } else {
                    self.kick(id, "Неверный ответ на проверку связи", service);
                }
            }
            Play::Move {
                position,
                rotation,
                flags,
            } => {
                if player.teleport.is_some() || player.won {
                    return;
                }
                let (from, was_on_ground) = (player.position, player.on_ground);
                player.on_ground = flags & 1 != 0;
                player.bumped = flags & 2 != 0;
                if let Some(rotation) = rotation
                    && rotation.0.is_finite()
                    && rotation.1.is_finite()
                {
                    let wrap = actions::wrap_degrees;
                    player.rotation = (wrap(rotation.0), wrap(rotation.1));
                }
                // сидящего несет лодка: от клиента нужен только взгляд
                if let Some(position) = position
                    && player.riding.is_none()
                {
                    let sane = position
                        .iter()
                        .all(|v| v.is_finite() && v.abs() <= MAX_COORDINATE);
                    if !sane {
                        self.kick(id, "Недопустимые координаты", service);
                        return;
                    }
                    // лежащего сервер не двигает, а далеко ушедшего возвращает на кровать
                    if player.lying() {
                        let at = player.position;
                        let far: f64 = (0..3).map(|a| (position[a] - at[a]).powi(2)).sum();
                        if far > 1.0 {
                            let look = player.rotation;
                            self.teleport(id, at, look);
                        }
                        return;
                    }
                    let moved = chunk_of(position) != chunk_of(player.position);
                    player.position = position;
                    if moved {
                        self.update_view(id);
                        if let Some(player) = self.players.get_mut(&id) {
                            let batch = player.tracker.next_batch_now();
                            send_batch(player, &self.slots, &batch);
                        }
                    }
                }
                if self.players.get(&id).is_some_and(|p| p.riding.is_none()) {
                    self.moved(id, from, was_on_ground, service);
                }
            }
            Play::Chat(text) => {
                let name = player.name.clone();
                let shown = self.team_name(&name, Text::literal(name.clone()));
                let args = vec![shown, text.into()];
                self.announce(&Text::translate("chat.type.text", args));
            }
            Play::Command(command) => self.commands.push((id, command)),
            Play::Suggest(transaction, line) => self.suggests.push((id, transaction, line)),
            // правила общие для измерений, ими занимается общий цикл
            Play::GameRuleValues => self.rule_requests.push((id, Vec::new())),
            Play::SetGameRules(rules) if !rules.is_empty() => {
                self.rule_requests.push((id, rules));
            }
            Play::SetGameRules(_) => {}
            Play::Respawn => {
                let dead = !player.vitals.alive();
                if player.won || dead {
                    self.respawns.push(id);
                }
                // погибший в режиме одной жизни возвращается зрителем
                if dead && self.shared.config.hardcore {
                    self.set_game_mode(id, survival::SPECTATOR);
                }
            }
            // пока идут титры, в мире игрок ничего не делает
            Play::Action(_)
            | Play::UseItemOn(_)
            | Play::UseItem(_)
            | Play::ContainerClick(_)
            | Play::ContainerButton { .. }
                if player.won || !player.vitals.alive() => {}
            Play::ContainerClick(click) => self.container_click(id, click, service),
            Play::ContainerButton { container, button } => {
                self.container_button(id, container, button, service);
            }
            Play::ContainerClose(window) => self.close_window_by(id, window, service),
            Play::Action(action) => self.dig(id, action, service),
            Play::UseItemOn(click) => self.use_item_on(id, click, service),
            Play::SignUpdate(_) if player.won || !player.vitals.alive() => {}
            Play::SignUpdate(update) => self.sign_update(id, &update, service),
            Play::EditBook(_) if player.won || !player.vitals.alive() => {}
            Play::EditBook(edit) => self.edit_book(id, &edit),
            Play::SetCommandBlock(_) if player.won || !player.vitals.alive() => {}
            Play::SetCommandBlock(edit) => self.edit_command_block(id, edit, service),
            Play::SetBeacon { .. } if player.won || !player.vitals.alive() => {}
            Play::SetBeacon { primary, secondary } => {
                self.set_beacon(id, primary, secondary, service);
            }
            Play::PlaceRecipe {
                window,
                recipe,
                all,
            } => {
                if !player.won && player.vitals.alive() {
                    self.place_recipe(id, window, recipe, all, service);
                }
            }
            Play::RecipeBookSettings {
                book,
                open,
                filtering,
            } => self.book_settings(id, book, open, filtering),
            Play::RecipeSeen(recipe) => self.recipe_seen(id, recipe),
            Play::SeenAdvancements(tab) => self.select_tab(id, tab.as_deref()),
            Play::RequestStats => self.send_stats(id),
            Play::RenameItem(name) => self.rename_item(id, &name),
            Play::SelectTrade(index) => self.select_trade(id, index),
            Play::UseItem(used) => self.use_item(id, used, service),
            Play::SetCarriedItem(slot) => {
                if let Ok(slot @ 0..9) = usize::try_from(slot) {
                    player.held = slot;
                }
            }
            // предметы из ниоткуда берут только в творческом
            Play::SetCreativeSlot { .. } if !player.creative() => {}
            Play::SetCreativeSlot { slot, item } => {
                // Ячейка 0 это результат крафта, отрицательные выбрасывают предмет.
                let item = item.map(Stack::from_wire);
                let fits = item.as_ref().is_none_or(|s| self.shared.item_table.fits(s));
                if let Ok(slot @ 1..=actions::OFFHAND) = usize::try_from(slot)
                    && fits
                {
                    player.inventory[slot] = item;
                } else if let Some(thrown) = item
                    && slot < 0
                    && fits
                {
                    self.toss(id, thrown);
                }
            }
            Play::PlayerInput(keys) => {
                player.keys = keys;
                player.sneaking = keys & 32 != 0;
                if player.sneaking && player.riding.is_some() {
                    self.dismount(id);
                }
            }
            Play::MoveVehicle {
                position,
                yaw,
                on_ground,
                ..
            } => self.steer(id, position, yaw, on_ground),
            Play::PaddleBoat(left, right) => self.paddle(id, left, right),
            Play::PlayerCommand(0) => self.wake(id, false, service),
            Play::PlayerCommand(1) => player.sprinting = true,
            Play::PlayerCommand(5) => {
                if let Some(vehicle) = player.riding {
                    if self.pack_of(vehicle).is_some() {
                        self.open_mount(id, vehicle);
                    } else {
                        self.open_cargo(id, vehicle);
                    }
                }
            }
            Play::PlayerCommand(2) => player.sprinting = false,
            Play::PlayerCommand(6) => self.start_gliding(id),
            // Летать можно в творческом, а наблюдатель всегда летит.
            Play::Abilities { flying } => {
                player.flying =
                    player.creative() && flying || player.game_mode == survival::SPECTATOR;
            }
            Play::Swing(hand) => {
                player.combat.swing();
                let entity = player.entity_id;
                let action = if hand == 0 { 0 } else { 3 };
                self.send_to_watchers(id, &play::animate(entity, action));
            }
            Play::PlayerLoaded => player.vitals.loading = 0,
            Play::PickBlock {
                position,
                include_data,
            } => self.pick_block(id, position, include_data),
            // переключатель F3+F4: то же, что команда gamemode, включая сообщения
            Play::ChangeGameMode(mode) => {
                let uuid = player.uuid;
                let name = usize::try_from(mode)
                    .ok()
                    .and_then(|m| survival::MODES.get(m));
                if let Some(name) = name
                    && self.permission(uuid) >= 2
                {
                    self.commands.push((id, format!("gamemode {name}")));
                }
            }
            Play::Attack(entity) => self.attack(id, entity, service),
            Play::Interact {
                entity,
                hand,
                at,
                sneaking,
            } => {
                if let Some(player) = self.players.get_mut(&id) {
                    player.sneaking = sneaking;
                }
                self.interact(id, entity, hand, at);
            }
            Play::TickEnd => player.combat.tick_end(),
            Play::PlayerCommand(_) | Play::Other(_) => {}
        }
    }
}
