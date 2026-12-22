//! Сервер Column: принимает клиентов Java Edition в режиме без проверки учетных записей, строит
//! мир, отдает его вокруг игроков и хранит на диске.

mod chunk;
mod connection;
mod game;
mod placement;
mod registries;
mod tracking;
mod world;

use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::time::{SystemTime, UNIX_EPOCH};

use column_storage::{LevelInfo, WorldDir, WorldStore};
use column_worldgen::data::DataDir;
use column_worldgen::dimension::Dimension;
use column_worldgen::fxhash::FxHashMap;

use crate::chunk::ChunkEncoder;
use crate::connection::Event;
use crate::placement::BlockItem;
use crate::registries::Registries;
use crate::world::World;

pub use column_protocol::GAME_VERSION;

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
    /// Дальность симуляции: случайные тики идут в чанках не дальше нее от игрока, запланированные
    /// еще на чанк дальше.
    pub simulation_distance: i32,
    /// Случайных тиков на секцию чанка за тик (правило `randomTickSpeed`).
    pub random_tick_speed: u32,
    pub max_players: u32,
    pub motd: String,
    /// Потоки генерации.
    pub threads: usize,
    /// Пакеты не короче этого сжимаются.
    pub compression: usize,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            address: "127.0.0.1:25565".into(),
            data_dir: "reference/vanilla-data".into(),
            world_dir: None,
            seed: None,
            view_distance: 10,
            simulation_distance: 10,
            random_tick_speed: 3,
            max_players: 20,
            motd: "Column".into(),
            threads: std::thread::available_parallelism().map_or(1, usize::from),
            compression: 256,
        }
    }
}

/// Общее для всех потоков.
struct Shared {
    config: Config,
    world: World,
    registries: Registries,
    encoder: ChunkEncoder,
    /// Предметы, ставящие блоки, по номерам.
    items: FxHashMap<i32, BlockItem>,
    /// Номер типа сущности игрока.
    player_type: i32,
    falling_type: i32,
    online: AtomicUsize,
    connections: AtomicUsize,
    /// Номера сущностей и перемещений общие на все измерения.
    entities: AtomicI32,
    teleports: AtomicI32,
}

impl Shared {
    fn entity_id(&self) -> i32 {
        self.entities.fetch_add(1, Ordering::Relaxed)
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
    stopping: Arc<AtomicBool>,
}

/// Останавливает работающий сервер из другого потока.
#[derive(Clone)]
pub struct Stopper {
    address: SocketAddr,
    events: SyncSender<Event>,
    stopping: Arc<AtomicBool>,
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
            game_time: 0,
            day_time: 1000,
            weather: Default::default(),
        });
        if let Some(given) = config.seed.filter(|&s| s != level.seed) {
            eprintln!("зерно {given} не применяется: у мира свое {}", level.seed);
        }
        let world = World::load(data, level.seed)?;
        let registries = Registries::load(&world.data)?;
        let saved = match dir {
            Some(dir) => {
                // Зерно нового мира записывается сразу, чтобы пережить и аварийную остановку.
                if known.is_none() {
                    dir.save_level(&level)?;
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
        let player_type = registries.id("entity_type", "minecraft:player")?;
        let falling_type = registries.id("entity_type", "minecraft:falling_block")?;
        let fail = |e: std::io::Error| format!("{}: {e}", config.address);
        let listener = TcpListener::bind(&config.address).map_err(fail)?;
        let address = listener.local_addr().map_err(fail)?;
        let (events, queue) = mpsc::sync_channel(EVENT_QUEUE);
        Ok(Self {
            saved,
            level,
            listener,
            address,
            shared: Arc::new(Shared {
                config,
                world,
                registries,
                encoder,
                items,
                player_type,
                falling_type,
                online: AtomicUsize::new(0),
                connections: AtomicUsize::new(0),
                entities: AtomicI32::new(1),
                teleports: AtomicI32::new(1),
            }),
            events,
            queue,
            stopping: Arc::default(),
        })
    }

    pub fn address(&self) -> SocketAddr {
        self.address
    }

    pub fn seed(&self) -> i64 {
        self.level.seed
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
        let stopper = self.stopper();
        let listener = self.listener;
        let shared = Arc::clone(&self.shared);
        let events = self.events;
        let stopping = self.stopping;
        let accept = std::thread::Builder::new()
            .name("net-accept".into())
            .spawn(move || accept_loop(&listener, &shared, &events, &stopping))
            .map_err(|e| format!("поток приема соединений: {e}"))?;
        let level = game::run(&self.shared, &self.queue, self.saved.as_ref(), self.level);
        // Очередь закрывается, чтобы потоки соединений не ждали тика, которого не будет.
        drop(self.queue);
        stopper.stop();
        let _ = accept.join();
        if let Some(saved) = &self.saved {
            saved.dir.save_level(&level)?;
            let lost: usize = saved.stores.iter().map(WorldStore::close).sum();
            if lost > 0 {
                return Err(format!("не записано чанков: {lost}"));
            }
        }
        Ok(())
    }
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
