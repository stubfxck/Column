//! Сервер Column: принимает клиентов Java Edition в режиме без проверки учетных записей, строит
//! мир, отдает его вокруг игроков и хранит на диске.

mod access;
mod advancements;
mod auth;
mod block_data;
mod bossbar;
mod brewing;
mod campfire;
mod chunk;
mod command;
mod command_storage;
mod component_wire;
mod connection;
mod border;
mod damage;
mod datapacks;
mod effects;
mod enchanting;
mod equipment;
mod fireworks;
mod functions;
mod furnace;
mod game;
mod hopper;
mod items;
mod language;
mod loot;
mod maps;
mod menu;
mod merchant;
mod mining;
mod mobs;
mod ops;
mod placement;
mod profile;
mod properties;
mod recipes;
mod registries;
mod remote;
mod resource_pack;
mod rules;
mod scoreboard;
mod sequences;
mod stations;
mod tracking;
mod trials;
mod tuning;
mod variants;
mod world;

use column_protocol::clientbound::Property;
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU8, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use column_storage::{ClockData, LevelInfo, WorldDir, WorldStore};
use column_worldgen::data::DataDir;
use column_worldgen::dimension::{Dimension, WorldType};
use column_worldgen::fxhash::FxHashMap;
use items::Items;
use loot::Loot;
use mining::Mining;
use recipes::Recipes;

use crate::access::Access;
use crate::chunk::ChunkEncoder;
use crate::command::tree::{PARSERS, Tree};
use crate::connection::Event;
use crate::game::Timelines;
use crate::language::Language;
use crate::ops::Ops;
use crate::placement::BlockItem;
use crate::registries::Registries;
use crate::rules::{Rule, Rules};
use crate::world::World;

pub use column_protocol::GAME_VERSION;
pub use properties::seed as parse_seed;
pub use resource_pack::ResourcePack;

pub type Result<T> = std::result::Result<T, String>;

/// Сколько событий соединений может ждать тика, прежде чем чтение притормозит.
const EVENT_QUEUE: usize = 4096;
/// Соединений сверх числа игроков: пинг из списка серверов и входящие.
const SPARE_CONNECTIONS: usize = 32;

#[derive(Debug, Clone)]
pub struct Config {
    pub address: String,
    /// Каталог с выводом генератора данных ванили (`data`, `reports`, `derived`).
    pub data_dir: PathBuf,
    /// Папка мира; `None`, чтобы ничего не сохранять (тогда чанки и не выгружаются).
    pub world_dir: Option<PathBuf>,
    /// Зерно нового мира, `None` это случайное. У сохраненного мира зерно свое.
    pub seed: Option<i64>,
    /// Наибольшая дальность видимости в чанках.
    pub view_distance: i32,
    /// На сколько чанков вперед по курсу полета грузить заранее; 0 выключает.
    pub lookahead: u32,
    /// Дальность симуляции: случайные тики идут в чанках не дальше нее от игрока, запланированные
    /// еще на чанк дальше.
    pub simulation_distance: i32,
    /// Случайных тиков на секцию чанка за тик (правило `randomTickSpeed`).
    pub random_tick_speed: Option<u32>,
    pub resource_pack: Option<ResourcePack>,
    /// `spawn-protection`: сторона запретного квадрата вокруг точки появления, 0 выключает.
    pub spawn_protection: i32,
    /// `online-mode`: вход только с подтвержденной учетной записью, соединение шифруется.
    pub online_mode: bool,
    /// `prevent-proxy-connections`: серверу сессий передается адрес игрока.
    pub prevent_proxy: bool,
    /// Сервер сессий и служба имен Mojang; тесты подставляют свои.
    pub session_host: String,
    pub api_host: String,
    /// `hardcore`: сложность всегда высшая, погибший становится зрителем.
    pub hardcore: bool,
    /// `force-gamemode`: вошедший получает режим сервера, а не тот, в котором вышел.
    pub force_game_mode: bool,
    /// `enable-status`: отвечать ли списку серверов.
    pub status: bool,
    /// `enable-rcon`: порт и пароль управления по RCON.
    pub rcon: Option<(u16, String)>,
    /// `enable-query`: порт статуса по UDP.
    pub query: Option<u16>,
    /// `level-type`: вид нового мира; у существующего свой.
    pub world_type: WorldType,
    /// Строить ли структуры в новом мире.
    pub generate_structures: bool,
    pub max_players: u32,
    pub motd: String,
    /// Печатать долгие тики, ожидание чанков и время генерации (`--profile`).
    pub profile: bool,
    /// Режим новых игроков по номеру ванили: выживание 0, творческий 1.
    pub game_mode: u8,
    /// Сложность по номеру ванили: мирная 0, легкая 1, обычная 2, сложная 3.
    pub difficulty: u8,
    /// Минуты простоя, после которых игрока выгоняют; ноль не выгоняет.
    pub idle_timeout: i32,
    /// Потоки генерации.
    pub threads: usize,
    /// Пакеты не короче этого сжимаются.
    pub compression: usize,
    /// Файл списка операторов; `None`, чтобы держать его только в памяти.
    pub ops_file: Option<PathBuf>,
    /// Папка белого списка и банов; `None`, чтобы держать их только в памяти.
    pub lists_dir: Option<PathBuf>,
    /// Пускать только по белому списку.
    pub white_list: bool,
    /// Выгонять и уже вошедших, которых в списке нет.
    pub enforce_whitelist: bool,
    /// Куда `whitelist on` и `off` записывают выбор.
    pub properties_file: Option<PathBuf>,
    /// Настройки ядра и его режим, перечитываются на ходу; `None` это ваниль.
    pub tuning_file: Option<PathBuf>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            address: "127.0.0.1:25565".into(),
            data_dir: "reference/vanilla-data".into(),
            world_dir: None,
            seed: None,
            view_distance: 10,
            lookahead: 5,
            simulation_distance: 10,
            random_tick_speed: None,
            resource_pack: None,
            spawn_protection: 16,
            online_mode: false,
            prevent_proxy: false,
            session_host: auth::SESSION_HOST.into(),
            api_host: auth::API_HOST.into(),
            hardcore: false,
            force_game_mode: false,
            status: true,
            rcon: None,
            query: None,
            world_type: WorldType::Normal,
            generate_structures: true,
            max_players: 20,
            game_mode: game::survival::CREATIVE,
            difficulty: 1,
            idle_timeout: 0,
            motd: "Column".into(),
            profile: false,
            threads: std::thread::available_parallelism().map_or(1, usize::from),
            compression: 256,
            ops_file: None,
            lists_dir: None,
            white_list: false,
            enforce_whitelist: false,
            properties_file: None,
            tuning_file: None,
        }
    }
}

/// Общее для всех потоков.
struct Shared {
    config: Config,
    /// Ключи проверки учетных записей; есть только с `online-mode`.
    keys: Option<auth::Keys>,
    /// Свойства профилей вошедших (скин) по UUID.
    profiles: Mutex<std::collections::HashMap<u128, Vec<Property>>>,
    rules: Rules,
    difficulty: AtomicU8,
    /// Режим новых игроков, его меняет `/defaultgamemode`.
    default_mode: AtomicU8,
    /// Пишется ли мир на диск по расписанию (`/save-off`, `/save-on`).
    autosave: AtomicBool,
    world: World,
    registries: Registries,
    encoder: ChunkEncoder,
    /// Предметы, ставящие блоки, по номерам.
    items: FxHashMap<i32, BlockItem>,
    pick_items: FxHashMap<column_worldgen::blocks::StateId, i32>,
    /// Дерево команд и пакет с ним для каждого уровня прав.
    commands: Tree,
    command_packets: [Vec<u8>; 5],
    ops: Mutex<Ops>,
    access: Mutex<Access>,
    timelines: Timelines,
    language: Language,
    /// Номер типа сущности игрока.
    player_type: i32,
    falling_type: i32,
    item_type: i32,
    orb_type: i32,
    tnt_type: i32,
    /// Звук и частицы взрыва в пакете.
    blast: game::Blast,
    /// Имена и стопки предметов.
    item_table: Items,
    loot: Loot,
    mining: Mining,
    recipes: Recipes,
    trials: trials::TrialConfigs,
    advancements: advancements::Advancements,
    effects: effects::Effects,
    enchants: equipment::Enchants,
    /// Типы урона по полным именам.
    damage_types: damage::DamageTypes,
    /// Минуты простоя, после которых игрока выгоняют; ноль не выгоняет.
    idle_minutes: AtomicI32,
    /// Запущенные секундомеры (`stopwatch`).
    stopwatches: Mutex<BTreeMap<String, Instant>>,
    /// Табло и команды игроков, общие для всех измерений.
    scoreboard: Mutex<scoreboard::Scoreboard>,
    bossbars: Mutex<bossbar::Bossbars>,
    storage: Mutex<command_storage::CommandStorage>,
    /// Карты, общие для всех измерений.
    maps: Mutex<maps::Maps>,
    map_colors: maps::Colors,
    goods: hopper::Goods,
    /// Виды существ.
    kinds: mobs::Kinds,
    paintings: game::decor::Paintings,
    online: AtomicUsize,
    /// Отметки тика для замеров, если они включены.
    pulse: Option<Arc<profile::Pulse>>,
    connections: AtomicUsize,
    /// Готовые чанки для потоков, что собирают их кадры заранее; `None` останавливает поток.
    prepare: mpsc::Sender<Option<Arc<chunk::CachedChunk>>>,
    /// Номера сущностей и перемещений общие на все измерения.
    entities: AtomicI32,
    teleports: AtomicI32,
}

impl Shared {
    fn difficulty(&self) -> u8 {
        self.difficulty.load(Ordering::Relaxed)
    }

    fn entity_id(&self) -> i32 {
        self.entities.fetch_add(1, Ordering::Relaxed)
    }

    /// Несколько номеров подряд: у дракона за своим идут номера частей.
    fn entity_ids(&self, count: i32) -> i32 {
        self.entities.fetch_add(count, Ordering::Relaxed)
    }

    fn teleport_id(&self) -> i32 {
        self.teleports.fetch_add(1, Ordering::Relaxed)
    }
}

/// Папка мира и хранилище чанков в ней.
struct Saved {
    /// В порядке `Dimension::ALL`.
    stores: Vec<WorldStore>,
    /// Замок папки держится, пока сервер жив.
    dir: WorldDir,
}

pub struct Server {
    saved: Option<Saved>,
    level: LevelInfo,
    listener: TcpListener,
    address: SocketAddr,
    shared: Arc<Shared>,
    events: SyncSender<Event>,
    queue: Receiver<Event>,
    to_prepare: Receiver<Option<Arc<chunk::CachedChunk>>>,
    stopping: Arc<AtomicBool>,
}

/// Останавливает работающий сервер из другого потока.
#[derive(Clone)]
pub struct Stopper {
    address: SocketAddr,
    events: SyncSender<Event>,
    stopping: Arc<AtomicBool>,
}

/// Отдает серверу команды с правами консоли.
#[derive(Clone)]
pub struct Console {
    events: SyncSender<Event>,
}

impl Console {
    /// Команда как ее набирают, с чертой или без. `false`, если сервер уже остановлен.
    pub fn run(&self, line: &str) -> bool {
        let line = line.trim().trim_start_matches('/').to_string();
        self.events.send(Event::Console(line)).is_ok()
    }
}

impl Stopper {
    pub fn stop(&self) {
        self.stopping.store(true, Ordering::Release);
        let _ = self.events.send(Event::Shutdown);
        // Будит поток, ждущий новых соединений.
        let _ = TcpStream::connect(self.address);
    }
}

impl Server {
    /// Открывает мир, загружает данные и занимает порт.
    pub fn bind(config: Config) -> Result<Self> {
        let data = DataDir::new(&config.data_dir);
        let dir = config
            .world_dir
            .as_deref()
            .map(WorldDir::open)
            .transpose()?;
        let known = match &dir {
            Some(dir) => dir.level()?,
            None => None,
        };
        let level = known.unwrap_or_else(|| LevelInfo {
            seed: config.seed.unwrap_or_else(random_seed),
            spawn: None,
            spawn_angle: (0.0, 0.0),
            game_time: 0,
            clocks: [ClockData::at(1000), ClockData::at(0)],
            weather: Default::default(),
            difficulty: config.difficulty,
        });
        if let Some(given) = config.seed.filter(|&s| s != level.seed) {
            eprintln!("зерно {given} не применяется: у мира свое {}", level.seed);
        }
        let rules = match &dir {
            Some(dir) => Rules::load(&dir.game_rules()?),
            None => Rules::default(),
        };
        if let Some(speed) = config.random_tick_speed {
            rules.set(Rule::RandomTickSpeed, speed as i32);
        }
        // вид мира задается при создании: у старого он записан в настройках генератора
        let fresh = known.is_none();
        let mut kind = if fresh {
            config.world_type
        } else {
            WorldType::Normal
        };
        if let Some(dir) = &dir {
            match dir.world_type()? {
                Some(saved) => kind = saved,
                None => dir.save_generator(level.seed, kind, config.generate_structures)?,
            }
        }
        let mut world = World::load(data, level.seed, kind)?;
        let saved_flag = match &dir {
            Some(dir) => dir.generate_structures()?,
            None => None,
        };
        world.structures = saved_flag.unwrap_or(config.generate_structures);
        let registries = Registries::load(&world.data)?;
        let scoreboard = match &dir {
            Some(dir) => dir.world_data("scoreboard")?,
            None => None,
        };
        let scoreboard = scoreboard.map(|data| scoreboard::Scoreboard::load(&data));
        let bossbars = match &dir {
            Some(dir) => dir.world_data("custom_boss_events")?,
            None => None,
        };
        let bossbars = bossbars.map(|data| {
            let mut next = level.seed as u128;
            bossbar::Bossbars::load(&data, move || {
                next = next.wrapping_mul(0x9E37_79B9_7F4A_7C15_F39C_C060_5CED_C835) + 1;
                next
            })
        });
        let saved = match dir {
            Some(dir) => {
                // Зерно нового мира записывается сразу, чтобы пережить и аварийную остановку.
                if known.is_none() {
                    dir.save_level(&level)?;
                    dir.save_game_rules(rules.saved())?;
                }
                let stores = Dimension::ALL
                    .into_iter()
                    .map(|d| world.store(&dir, &registries, d))
                    .collect::<Result<Vec<_>>>()?;
                Some(Saved { stores, dir })
            }
            None => None,
        };
        let encoder = ChunkEncoder::new(&world, &registries)?;
        let items = placement::block_items(&world.data, &world.blocks, |name| {
            registries.id("item", name)
        })?;
        let pick_items = placement::pick_items(&world.data, |name| registries.id("item", name))?;
        let commands = Tree::new();
        let parsers = PARSERS
            .iter()
            .map(|&name| Ok((name, registries.id("command_argument_type", name)?)))
            .collect::<Result<FxHashMap<_, _>>>()?;
        let command_packets =
            std::array::from_fn(|level| commands.packet(level as u8, &|name| parsers[name]));
        let ops = Mutex::new(Ops::load(config.ops_file.clone())?);
        let access = Mutex::new(Access::load(
            config.lists_dir.clone(),
            config.white_list,
            config.enforce_whitelist,
        )?);
        let timelines = Timelines::load(&world.data)?;
        let language = Language::load(&world.data);
        let player_type = registries.id("entity_type", "minecraft:player")?;
        let falling_type = registries.id("entity_type", "minecraft:falling_block")?;
        let item_type = registries.id("entity_type", "minecraft:item")?;
        let orb_type = registries.id("entity_type", "minecraft:experience_orb")?;
        let tnt_type = registries.id("entity_type", "minecraft:tnt")?;
        let blast = game::Blast::load(&registries)?;
        let item_table = Items::load(&world.data, &registries)?;
        world
            .blocks
            .stack_limits
            .get_or_init(|| item_table.stack_limits());
        let loot = Loot::load(&world.data, &registries, &item_table)?;
        let mining = Mining::load(&world.data, &item_table)?;
        let recipes = Recipes::load(&world.data, &item_table, &registries)?;
        let trials = trials::TrialConfigs::load(&world.data)?;
        let advancements =
            advancements::Advancements::load(&world.data, &item_table, &registries)?;
        let effects = effects::Effects::load(&world.data, &registries)?;
        let enchants = equipment::Enchants::load(&world.data, &registries)?;
        let damage_types = damage::load(&world.data, &registries)?;
        let goods = hopper::Goods::load(&world.data, &registries, &item_table)?;
        world
            .blocks
            .record_signals
            .get_or_init(|| goods.record_signals.clone());
        let kinds = mobs::Kinds::load(&world.data, &registries);
        let paintings = game::decor::Paintings::load(&world.data, &registries);
        let map_colors = maps::Colors::parse(&world.data.derived("map_colors")?);
        let pulse = config.profile.then(profile::Pulse::watched);
        let fail = |e: std::io::Error| format!("{}: {e}", config.address);
        let listener = TcpListener::bind(&config.address).map_err(fail)?;
        let address = listener.local_addr().map_err(fail)?;
        let (events, queue) = mpsc::sync_channel(EVENT_QUEUE);
        let host = address.ip();
        if let Some((port, password)) = &config.rcon {
            if password.is_empty() {
                eprintln!("rcon.password пуст, RCON не включен");
            } else {
                let listener = TcpListener::bind((host, *port))
                    .map_err(|e| format!("RCON на порту {port}: {e}"))?;
                remote::serve_rcon(listener, password.clone(), events.clone());
            }
        }
        let (prepare, to_prepare) = mpsc::channel();
        let idle_minutes = AtomicI32::new(config.idle_timeout);
        let keys = config.online_mode.then(auth::Keys::generate).transpose();
        let keys = keys.map_err(|e| format!("ключи шифрования: {e}"))?;
        Ok(Self {
            saved,
            level,
            listener,
            address,
            shared: Arc::new(Shared {
                difficulty: AtomicU8::new(if config.hardcore { 3 } else { config.difficulty }),
                default_mode: AtomicU8::new(config.game_mode),
                autosave: AtomicBool::new(true),
                rules,
                config,
                keys,
                profiles: Mutex::default(),
                world,
                registries,
                encoder,
                items,
                pick_items,
                commands,
                command_packets,
                ops,
                access,
                timelines,
                language,
                player_type,
                falling_type,
                item_type,
                orb_type,
                tnt_type,
                blast,
                item_table,
                loot,
                mining,
                recipes,
                trials,
                advancements,
                effects,
                enchants,
                damage_types,
                idle_minutes,
                stopwatches: Mutex::default(),
                scoreboard: Mutex::new(scoreboard.unwrap_or_default()),
                bossbars: Mutex::new(bossbars.unwrap_or_default()),
                storage: Mutex::default(),
                maps: Mutex::default(),
                map_colors,
                goods,
                kinds,
                paintings,
                online: AtomicUsize::new(0),
                pulse,
                connections: AtomicUsize::new(0),
                prepare,
                entities: AtomicI32::new(1),
                teleports: AtomicI32::new(1),
            }),
            events,
            queue,
            to_prepare,
            stopping: Arc::default(),
        })
    }

    pub fn address(&self) -> SocketAddr {
        self.address
    }

    pub fn seed(&self) -> i64 {
        self.level.seed
    }

    /// Принимает команды с консоли.
    pub fn console(&self) -> Console {
        Console {
            events: self.events.clone(),
        }
    }

    pub fn stopper(&self) -> Stopper {
        Stopper {
            address: self.address,
            events: self.events.clone(),
            stopping: Arc::clone(&self.stopping),
        }
    }

    /// Работает до [`Stopper::stop`], затем дописывает мир на диск.
    pub fn run(self) -> Result<()> {
        if let Some(port) = self.shared.config.query {
            let socket = std::net::UdpSocket::bind((self.address.ip(), port))
                .map_err(|e| format!("query на порту {port}: {e}"))?;
            let config = &self.shared.config;
            let map = config.world_dir.as_deref().and_then(|d| d.file_name());
            let about = remote::About {
                motd: config.motd.clone(),
                map: map.map_or_else(|| "world".into(), |n| n.to_string_lossy().into_owned()),
                host: self.address,
                max_players: config.max_players,
            };
            remote::serve_query(socket, about, self.events.clone(), self.stopping.clone());
        }
        let stopper = self.stopper();
        let listener = self.listener;
        let shared = Arc::clone(&self.shared);
        let events = self.events;
        let stopping = self.stopping;
        let accept = std::thread::Builder::new()
            .name("net-accept".into())
            .spawn(move || accept_loop(&listener, &shared, &events, &stopping))
            .map_err(|e| format!("поток приема соединений: {e}"))?;
        spawn_encoders(&self.shared, self.to_prepare)?;
        let level = game::run(&self.shared, &self.queue, self.saved.as_ref(), self.level);
        // Очередь закрывается, чтобы потоки соединений не ждали тика, которого не будет.
        drop(self.queue);
        for _ in 0..ENCODERS {
            let _ = self.shared.prepare.send(None);
        }
        stopper.stop();
        let _ = accept.join();
        if let Some(saved) = &self.saved {
            saved.dir.save_level(&level)?;
            saved.dir.save_game_rules(self.shared.rules.saved())?;
            let lost: usize = saved.stores.iter().map(WorldStore::close).sum();
            if lost > 0 {
                return Err(format!("не записано чанков: {lost}"));
            }
        }
        Ok(())
    }
}

/// Сколько потоков собирают кадры чанков до того, как их пора отправить.
const ENCODERS: usize = 2;

/// Сжатие чанка дольше всей остальной отдачи, поэтому кадр готовится, как только чанк достроен:
/// потоку записи остается его переслать. Не успел, так поток записи соберет кадр сам.
fn spawn_encoders(
    shared: &Arc<Shared>,
    queue: Receiver<Option<Arc<chunk::CachedChunk>>>,
) -> Result<()> {
    let queue = Arc::new(Mutex::new(queue));
    for i in 0..ENCODERS {
        let (queue, shared) = (Arc::clone(&queue), Arc::clone(shared));
        std::thread::Builder::new()
            .name(format!("encode-{i}"))
            .spawn(move || {
                loop {
                    let next = queue.lock().unwrap_or_else(PoisonError::into_inner).recv();
                    let Ok(Some(chunk)) = next else {
                        break;
                    };
                    let threshold = shared.config.compression;
                    chunk.frame(&shared.encoder, &shared.world.blocks, threshold);
                }
            })
            .map_err(|e| format!("поток сборки чанков: {e}"))?;
    }
    Ok(())
}

fn random_seed() -> i64 {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let hash = column_worldgen::md5(format!("{now}:{}", std::process::id()).as_bytes());
    i64::from_le_bytes(hash[..8].try_into().expect("8 байт"))
}

/// Уменьшает счетчик соединений, когда соединение закончено.
struct Connection(Arc<Shared>);

impl Drop for Connection {
    fn drop(&mut self) {
        self.0.connections.fetch_sub(1, Ordering::Relaxed);
    }
}

fn accept_loop(
    listener: &TcpListener,
    shared: &Arc<Shared>,
    events: &SyncSender<Event>,
    stopping: &AtomicBool,
) {
    let limit = shared.config.max_players as usize + SPARE_CONNECTIONS;
    for (id, stream) in (1u64..).zip(listener.incoming()) {
        if stopping.load(Ordering::Acquire) {
            break;
        }
        let Ok(stream) = stream else {
            continue;
        };
        if shared.connections.load(Ordering::Relaxed) >= limit {
            continue;
        }
        shared.connections.fetch_add(1, Ordering::Relaxed);
        let connection = Connection(Arc::clone(shared));
        let events = events.clone();
        let spawned = std::thread::Builder::new()
            .name(format!("net-in-{id}"))
            .spawn(move || {
                if let Err(e) = connection::serve(stream, id, &connection.0, &events)
                    && e.kind() == std::io::ErrorKind::InvalidData
                {
                    eprintln!("соединение {id}: {e}");
                }
            });
        if let Err(e) = spawned {
            eprintln!("соединение {id}: {e}");
        }
    }
}
