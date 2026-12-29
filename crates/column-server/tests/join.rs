//! Клиент-бот проходит весь путь настоящего клиента по сети: статус, вход, настройка, чанки,
//! движение, чат, постройка и копание на глазах у второго игрока, кактус без песка рассыпается
//! тиками. После перезапуска сервер отдает тот же мир с диска, вместе с изменениями. Отдельный бот
//! ходит через портал в Нижний мир и обратно.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{BufReader, Write};
use std::net::{SocketAddr, TcpStream};
use std::time::{Duration, Instant};

use column_nbt::Tag;
use column_protocol::wire::{Reader, Writer, unpack_position};
use column_protocol::{PROTOCOL_VERSION, frame, ids};
use column_server::{Config, GAME_VERSION, Server};

const VIEW: i32 = 3;

struct Bot {
    input: BufReader<TcpStream>,
    output: TcpStream,
    threshold: Option<usize>,
    /// Стадия протокола.
    phase: &'static str,
    /// Файл из `PACKET_DUMP` и принятые пакеты строками `стадия hex` для проверки кодеками ванили.
    dump: Option<(String, String)>,
}

/// Пакеты одного соединения дописываются в файл одним куском: тесты идут параллельно, а проверке
/// нужен порядок реестров внутри соединения.
impl Drop for Bot {
    fn drop(&mut self) {
        let Some((path, lines)) = &self.dump else {
            return;
        };
        static FILE: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _guard = FILE.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let written = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .and_then(|mut file| file.write_all(lines.as_bytes()));
        // паника в `drop` во время другой паники оборвала бы весь прогон
        if let Err(error) = written {
            eprintln!("файл пакетов {path}: {error}");
        }
    }
}

impl Bot {
    fn connect(address: SocketAddr, next: i32) -> Self {
        let output = TcpStream::connect(address).expect("соединение");
        output
            .set_read_timeout(Some(Duration::from_secs(120)))
            .unwrap();
        let input = BufReader::new(output.try_clone().unwrap());
        let mut bot = Self {
            input,
            output,
            threshold: None,
            phase: if next == 1 { "status" } else { "login" },
            dump: std::env::var("PACKET_DUMP")
                .ok()
                .map(|path| (path, String::new())),
        };
        let mut w = Writer::packet(ids::handshake_sb::INTENTION);
        w.varint(PROTOCOL_VERSION);
        w.string("localhost");
        w.u16(address.port());
        w.varint(next);
        bot.send(w);
        bot
    }

    fn send(&mut self, packet: Writer) {
        let bytes = frame::encode(&packet.into_vec(), self.threshold);
        self.output.write_all(&bytes).expect("отправка");
    }

    fn recv(&mut self) -> (i32, Vec<u8>) {
        let packet = frame::read(&mut self.input, self.threshold).expect("прием");
        if let Some((_, lines)) = &mut self.dump {
            let hex: String = packet.iter().map(|b| format!("{b:02x}")).collect();
            lines.push_str(&format!("{} {hex}\n", self.phase));
        }
        let mut r = Reader::new(&packet);
        let id = r.varint().unwrap();
        let body = r.take(r.remaining()).unwrap().to_vec();
        (id, body)
    }

    fn expect(&mut self, id: i32) -> Vec<u8> {
        let (got, body) = self.recv();
        assert_eq!(got, id, "пришел другой пакет");
        body
    }

    /// Вход и настройка до начала игры.
    fn join(address: SocketAddr, name: &str) -> Self {
        let mut bot = Self::connect(address, 2);
        let mut w = Writer::packet(ids::login_sb::HELLO);
        w.string(name);
        w.uuid(0);
        bot.send(w);
        let body = bot.expect(ids::login_cb::LOGIN_COMPRESSION);
        bot.threshold = Some(Reader::new(&body).varint().unwrap() as usize);
        let body = bot.expect(ids::login_cb::LOGIN_FINISHED);
        let mut r = Reader::new(&body);
        r.uuid().unwrap();
        assert_eq!(r.string(16).unwrap(), name);
        bot.send(Writer::packet(ids::login_sb::LOGIN_ACKNOWLEDGED));
        bot.phase = "configuration";

        let mut registries = 0;
        let mut tags = false;
        loop {
            let (id, _) = bot.recv();
            match id {
                ids::configuration_cb::SELECT_KNOWN_PACKS => {
                    let mut w = Writer::packet(ids::configuration_sb::CLIENT_INFORMATION);
                    w.string("ru_ru");
                    w.i8(VIEW as i8);
                    w.varint(0);
                    w.bool(true);
                    w.u8(0x7F);
                    w.varint(1);
                    w.bool(false);
                    w.bool(true);
                    w.varint(0);
                    bot.send(w);
                    let mut w = Writer::packet(ids::configuration_sb::SELECT_KNOWN_PACKS);
                    w.varint(1);
                    w.string("minecraft");
                    w.string("core");
                    w.string(GAME_VERSION);
                    bot.send(w);
                }
                ids::configuration_cb::REGISTRY_DATA => registries += 1,
                ids::configuration_cb::UPDATE_TAGS => tags = true,
                ids::configuration_cb::FINISH_CONFIGURATION => break,
                _ => {}
            }
        }
        assert_eq!(registries, 29);
        assert!(tags);
        bot.send(Writer::packet(ids::configuration_sb::FINISH_CONFIGURATION));
        bot.phase = "play";
        bot
    }
}

/// Чанки, видимые из `center` при дальности [`VIEW`].
/// Чанк, в котором стоит игрок.
fn chunk_of(position: [f64; 3]) -> (i32, i32) {
    (
        (position[0].floor() as i32) >> 4,
        (position[2].floor() as i32) >> 4,
    )
}

fn visible(center: (i32, i32)) -> BTreeSet<(i32, i32)> {
    let gap = |a: i32, b: i32| i64::from(a.abs_diff(b).saturating_sub(1));
    let r = VIEW + 1;
    (-r..=r)
        .flat_map(|dz| (-r..=r).map(move |dx| (center.0 + dx, center.1 + dz)))
        .filter(|&(x, z)| {
            let (dx, dz) = (gap(center.0, x), gap(center.1, z));
            dx * dx + dz * dz < i64::from(VIEW * VIEW)
        })
        .collect()
}

/// Разбирает пакет чанка целиком: в нем не должно остаться лишних или недостающих байт.
fn parse_chunk(body: &[u8], dense: bool) -> (i32, i32) {
    fn longs(r: &mut Reader) -> usize {
        let n = r.varint().unwrap() as usize;
        r.take(n * 8).unwrap();
        n
    }
    // Возвращает номера из палитры; для прямой записи палитры нет.
    fn container(r: &mut Reader, entries: usize, indirect_up_to: u8) -> Vec<i32> {
        let bits = r.u8().unwrap();
        if bits == 0 {
            return vec![r.varint().unwrap()];
        }
        let mut palette = Vec::new();
        if bits <= indirect_up_to {
            for _ in 0..r.varint().unwrap() {
                palette.push(r.varint().unwrap());
            }
        }
        r.take(entries.div_ceil(64 / usize::from(bits)) * 8)
            .unwrap();
        palette
    }
    let mut r = Reader::new(body);
    let pos = (r.i32().unwrap(), r.i32().unwrap());
    let maps = r.varint().unwrap();
    assert_eq!(maps, 3);
    for _ in 0..maps {
        r.varint().unwrap();
        assert_eq!(longs(&mut r), 37);
    }
    let len = r.varint().unwrap() as usize;
    let mut sections = Reader::new(r.take(len).unwrap());
    let mut blocks = 0;
    let mut biomes = Vec::new();
    // 24 секции в Верхнем мире, 16 в Нижнем
    while sections.remaining() > 0 {
        blocks += i32::from(sections.i16().unwrap());
        sections.i16().unwrap();
        container(&mut sections, 4096, 8);
        biomes.extend(container(&mut sections, 64, 3));
    }
    // Номер 0 это badlands: в мире с этим зерном у точки входа их нет.
    assert!(
        biomes.iter().any(|&b| b != 0),
        "биомы чанка {pos:?} потерялись"
    );
    // в Крае остров кончается уже у точки прибытия
    assert!(!dense || blocks > 4096, "в чанке {pos:?} почти нет блоков");
    for _ in 0..r.varint().unwrap() {
        r.u8().unwrap();
        r.i16().unwrap();
        r.varint().unwrap();
        if r.u8().unwrap() != 0 {
            // данные есть у костров и табличек: длину дает повторная запись разобранного
            let rest = &body[body.len() - r.remaining()..];
            let tag = column_nbt::parse(&[&[10, 0, 0][..], rest].concat()).unwrap();
            let mut written = Vec::new();
            column_nbt::write_network(&tag, &mut written);
            r.take(written.len() - 1).unwrap();
        }
    }
    for _ in 0..4 {
        longs(&mut r);
    }
    for _ in 0..2 {
        for _ in 0..r.varint().unwrap() {
            assert_eq!(r.varint().unwrap(), 2048);
            r.take(2048).unwrap();
        }
    }
    assert_eq!(r.remaining(), 0);
    pos
}

/// Карта у клиента: пиксели и значки (вид и место).
#[derive(Default)]
struct Sheet {
    scale: u8,
    colors: Vec<u8>,
    icons: Vec<(i32, i8, i8)>,
}

#[derive(Debug, Clone, PartialEq)]
struct Mark {
    style: String,
    color: Option<[u8; 3]>,
    /// 1 клетка, 2 чанк, 3 направление.
    kind: i32,
    at: Vec<i32>,
}

struct World {
    /// Плоский мир: блоков в чанке мало.
    flat: bool,
    maps: BTreeMap<i32, Sheet>,
    loaded: BTreeSet<(i32, i32)>,
    center: (i32, i32),
    spawn: [f64; 3],
    chat: Vec<String>,
    info_updates: usize,
    /// Открытое окно текста таблички: место и лицевая ли сторона.
    editor: Option<((i32, i32, i32), bool)>,
    /// Чанков в незавершенном пакете.
    in_batch: i32,
    /// Последний присланный пакет каждого чанка.
    packets: BTreeMap<(i32, i32), Vec<u8>>,
    /// Последнее присланное состояние изменявшихся клеток.
    blocks: BTreeMap<(i32, i32, i32), i32>,
    /// Подтвержденные номера действий.
    acks: Vec<i32>,
    /// Чанки, для которых приходило обновление света.
    relit: BTreeSet<(i32, i32)>,
    /// События мира: номер, место, данные.
    events: Vec<(i32, (i32, i32, i32), i32)>,
    /// Игроки в поле зрения: номер сущности и место.
    entities: BTreeMap<i32, [f64; 3]>,
    /// Кто в ком сидит: номер транспорта и номера седоков.
    passengers: BTreeMap<i32, Vec<i32>>,
    /// Кто за кого держится поводком.
    links: BTreeMap<i32, i32>,
    heads: BTreeMap<i32, u8>,
    /// Сделки открытого торговца: плата, товар и сколько раз брали; ступень и опыт.
    offers: Vec<((i32, i32), (i32, i32), i32)>,
    merchant: (i32, i32),
    /// Поля данных сущностей: (номер сущности, номер поля) и значение.
    data: BTreeMap<(i32, u8), i32>,
    /// Вещи в руках: (номер сущности, ячейка) и предмет.
    gear: BTreeMap<(i32, u8), Option<i32>>,
    swings: Vec<(i32, u8)>,
    /// Присланные повороты своего игрока, номер камеры и адреса переходов.
    turns: Vec<(f32, f32)>,
    camera: Option<i32>,
    transfers: Vec<(String, i32)>,
    /// Темп тиков и присланные изменения границы мира.
    pace: Vec<(f32, bool)>,
    border: Vec<String>,
    /// Чанки, которым прислали новые биомы.
    rebiomed: BTreeSet<(i32, i32)>,
    /// Кому прислали скорость и наклон камеры от удара.
    pushed: Vec<i32>,
    tilted: Vec<i32>,
    /// Перезарядки предметов: группа и тики.
    cooldowns: Vec<(String, i32)>,
    /// Измерение после последней смены мира.
    dimension: String,
    /// Появившиеся падающие блоки: номер сущности, состояние блока и клетка, где начал падать.
    falling: Vec<(i32, i32, (i32, i32, i32))>,
    /// Число узлов в присланных деревьях команд.
    trees: Vec<i32>,
    /// События своей и чужих сущностей: номер и событие.
    statuses: Vec<(i32, u8)>,
    /// Последние присланные часы: номер и всего тиков.
    clocks: Vec<(i32, i64)>,
    /// События игры: номер и значение.
    game_events: Vec<(u8, f32)>,
    /// Здоровье и сытость из последней сводки.
    health: f32,
    food: i32,
    /// Сообщения о собственной смерти и удары: сущность и вид урона.
    deaths: Vec<String>,
    damaged: Vec<(i32, i32)>,
    respawned: usize,
    /// Значения правил из окна их настройки и последняя присланная сложность.
    rules: BTreeMap<String, String>,
    difficulty: i32,
    /// Уровень и весь набранный опыт.
    level: i32,
    total: i32,
    /// Трещины на чужих блоках: место и стадия.
    cracks: Vec<((i32, i32, i32), u8)>,
    /// Открытое окно хранилища: номер и вид из реестра `menu`.
    screen: Option<(i32, i32)>,
    /// Номер состояния окна и его слоты.
    window_state: i32,
    /// Номер состояния своего инвентаря.
    own_state: i32,
    window: Vec<Option<(i32, i32)>>,
    cursor: Option<(i32, i32)>,
    /// Числа полосок открытого окна.
    bars: [i16; 10],
    /// Первый слот открытого окна, как пришел последним.
    first_slot: Vec<u8>,
    /// Время мира в тиках из последней сводки.
    time: i64,
    /// Закрытые сервером окна.
    closed: Vec<i32>,
    /// Руки, книги в которых сервер велел открыть.
    books: Vec<i32>,
    /// Метки на полоске локатора по UUID: стиль, цвет, вид и числа.
    marks: BTreeMap<u128, Mark>,
    /// Последние подсказки: номер запроса, что заменить (начало и длина) и слова.
    suggested: Option<(i32, i32, i32, Vec<String>)>,
    /// Тела пакетов достижений и открывшихся рецептов.
    advances: Vec<Vec<u8>>,
    unlocked: Vec<Vec<u8>>,
    /// Призраки рецептов и переключения вкладки достижений.
    ghosts: usize,
    tabs: usize,
    /// События блоков: место, действие и значение.
    block_events: Vec<((i32, i32, i32), u8, u8)>,
    /// Номера услышанных звуков.
    sounds: Vec<i32>,
    /// Заголовки, остановки звука и звуки вне реестра, строками.
    shown: Vec<String>,
    /// Полосы боссов по uuid и их заполнение.
    bosses: BTreeMap<u128, f32>,
    /// Счета табло по паре владельца и цели.
    scores: BTreeMap<(String, String), i32>,
    /// Присланная статистика: вид и запись в значение.
    stats: BTreeMap<(i32, i32), i32>,
    /// Кто в какой команде, по пакетам о командах.
    teams: BTreeMap<String, String>,
    /// Показанные цели по номеру места.
    displayed: BTreeMap<i32, String>,
    /// Предметы на земле: номер сущности и стопка.
    items: BTreeMap<i32, (i32, i32)>,
    /// Присланные данные блок-сущностей: тип и содержимое.
    block_entities: BTreeMap<(i32, i32, i32), (i32, Tag)>,
    /// Подобранные предметы: номер сущности и сколько взято.
    taken: Vec<(i32, i32)>,
    /// Свой инвентарь из последнего полного обновления.
    inventory: Vec<Option<(i32, i32)>>,
    /// Типы появлявшихся сущностей по номерам.
    kinds: BTreeMap<i32, i32>,
    /// Взрывы: радиус, число задетых клеток и есть ли толчок.
    blasts: Vec<(f32, i32, bool)>,
    /// Износ вещей в тех же ячейках.
    worn: Vec<i32>,
    /// Ячейка пояса, которую выбрал сервер.
    held: Option<i32>,
    /// Эффекты: (сущность, эффект) и усиление, длительность, флаги.
    effects: BTreeMap<(i32, i32), (i32, i32, u8)>,
    /// Атрибуты со всеми добавками: (сущность, атрибут) и значение.
    attributes: BTreeMap<(i32, i32), f64>,
}

/// Читает пакеты игры, отвечая на них как клиент, пока `done` не станет истинным.
#[track_caller]
fn play_until(bot: &mut Bot, world: &mut World, done: impl Fn(&World) -> bool) {
    let started = Instant::now();
    while !done(world) {
        assert!(
            started.elapsed() < Duration::from_secs(60),
            "не дождались: чат {:?}, сущности {:?}, головы {:?}, данные {:?}, вещи {:?}, взмахи {:?}, \
             окно {:?} {:?}, полоски {:?}, события {:?}, закрыты {:?}, сделок {}",
            world.chat,
            world.entities,
            world.heads,
            world.data,
            world.gear,
            world.swings,
            world.screen,
            world.window,
            world.bars,
            world.events,
            world.closed,
            world.offers.len()
        );
        let (id, body) = bot.recv();
        let mut r = Reader::new(&body);
        use ids::play_cb as cb;
        match id {
            cb::PLAYER_POSITION => {
                let teleport = r.varint().unwrap();
                world.spawn = [r.f64().unwrap(), r.f64().unwrap(), r.f64().unwrap()];
                let mut w = Writer::packet(ids::play_sb::ACCEPT_TELEPORTATION);
                w.varint(teleport);
                bot.send(w);
            }
            cb::RESPAWN => {
                world.respawned += 1;
                // клиент забывает весь прежний мир
                r.varint().unwrap();
                world.dimension = r.string(64).unwrap().to_string();
                world.loaded.clear();
                world.packets.clear();
                world.blocks.clear();
                world.entities.clear();
            }
            cb::CHUNK_BATCH_START => world.in_batch = 0,
            cb::LEVEL_CHUNK_WITH_LIGHT => {
                let dense = !world.flat && world.dimension != "minecraft:the_end";
                let pos = parse_chunk(&body, dense);
                assert!(world.loaded.insert(pos), "чанк {pos:?} прислан дважды");
                world.in_batch += 1;
                world.packets.insert(pos, body.clone());
            }
            cb::CHUNK_BATCH_FINISHED => {
                assert_eq!(r.varint().unwrap(), world.in_batch);
                let mut w = Writer::packet(ids::play_sb::CHUNK_BATCH_RECEIVED);
                w.f32(64.0);
                bot.send(w);
            }
            cb::FORGET_LEVEL_CHUNK => {
                let packed = r.i64().unwrap();
                let pos = (packed as i32, (packed >> 32) as i32);
                assert!(
                    world.loaded.remove(&pos),
                    "забыт незагруженный чанк {pos:?}"
                );
            }
            cb::SET_CHUNK_CACHE_CENTER => {
                world.center = (r.varint().unwrap(), r.varint().unwrap());
            }
            cb::KEEP_ALIVE => {
                let mut w = Writer::packet(ids::play_sb::KEEP_ALIVE);
                w.i64(r.i64().unwrap());
                bot.send(w);
            }
            cb::SYSTEM_CHAT => {
                world
                    .chat
                    .push(component(&body[body.len() - r.remaining()..]));
            }
            cb::PLAYER_INFO_UPDATE => world.info_updates += 1,
            cb::OPEN_SIGN_EDITOR => {
                let pos = unpack_position(r.i64().unwrap());
                world.editor = Some((pos, r.u8().unwrap() != 0));
            }
            cb::BLOCK_ENTITY_DATA => {
                let pos = unpack_position(r.i64().unwrap());
                let kind = r.varint().unwrap();
                // сетевой корень без имени, разборщику нужно пустое
                let data = r.take(r.remaining()).unwrap();
                let named = [&[data[0], 0, 0][..], &data[1..]].concat();
                let tag = column_nbt::parse(&named).unwrap();
                world.block_entities.insert(pos, (kind, tag));
            }
            cb::BLOCK_UPDATE => {
                let pos = unpack_position(r.i64().unwrap());
                world.blocks.insert(pos, r.varint().unwrap());
            }
            cb::SECTION_BLOCKS_UPDATE => {
                let section = r.i64().unwrap();
                // x в старших 22 битах, z следом, y в младших 20, все со знаком
                let (x, y, z) = (section >> 42, section << 44 >> 44, section << 22 >> 42);
                let [x, y, z] = [x, y, z].map(|v| v as i32 * 16);
                for _ in 0..r.varint().unwrap() {
                    // VarLong: младшие 12 бит это место в секции, выше состояние
                    let (mut change, mut shift) = (0u64, 0);
                    loop {
                        let byte = r.u8().unwrap();
                        change |= u64::from(byte & 0x7F) << shift;
                        shift += 7;
                        if byte < 0x80 {
                            break;
                        }
                    }
                    let at = (change & 0xFFF) as i32;
                    let pos = (x + (at >> 8), y + (at & 15), z + (at >> 4 & 15));
                    world.blocks.insert(pos, (change >> 12) as i32);
                }
            }
            cb::BLOCK_CHANGED_ACK => world.acks.push(r.varint().unwrap()),
            cb::COMMANDS => world.trees.push(r.varint().unwrap()),
            cb::ENTITY_EVENT => world.statuses.push((r.i32().unwrap(), r.u8().unwrap())),
            cb::SET_TIME => {
                world.time = r.i64().unwrap();
                let count = r.varint().unwrap();
                let clocks: Vec<(i32, i64)> = (0..count)
                    .map(|_| {
                        let clock = r.varint().unwrap();
                        let total = varlong(&mut r);
                        r.f32().unwrap();
                        r.f32().unwrap();
                        (clock, total)
                    })
                    .collect();
                if !clocks.is_empty() {
                    world.clocks = clocks;
                }
            }
            cb::GAME_EVENT => world.game_events.push((r.u8().unwrap(), r.f32().unwrap())),
            cb::CHANGE_DIFFICULTY => world.difficulty = r.varint().unwrap(),
            cb::SET_EXPERIENCE => {
                r.f32().unwrap();
                world.level = r.varint().unwrap();
                world.total = r.varint().unwrap();
            }
            cb::GAME_RULE_VALUES => {
                world.rules = (0..r.varint().unwrap())
                    .map(|_| (r.string(256).unwrap(), r.string(256).unwrap()))
                    .collect();
            }
            cb::SET_HEALTH => {
                world.health = r.f32().unwrap();
                world.food = r.varint().unwrap();
            }
            cb::PLAYER_COMBAT_KILL => {
                r.varint().unwrap();
                world
                    .deaths
                    .push(component(&body[body.len() - r.remaining()..]));
            }
            cb::SET_ENTITY_MOTION => world.pushed.push(r.varint().unwrap()),
            cb::HURT_ANIMATION => world.tilted.push(r.varint().unwrap()),
            cb::COOLDOWN => {
                let group = r.string(256).unwrap();
                world.cooldowns.push((group, r.varint().unwrap()));
            }
            cb::DAMAGE_EVENT => {
                let id = r.varint().unwrap();
                world.damaged.push((id, r.varint().unwrap()));
            }
            cb::BLOCK_DESTRUCTION => {
                r.varint().unwrap();
                let pos = unpack_position(r.i64().unwrap());
                world.cracks.push((pos, r.u8().unwrap()));
            }
            cb::LIGHT_UPDATE => {
                world.relit.insert(parse_light(&body));
            }
            cb::LEVEL_EVENT => {
                let event = r.i32().unwrap();
                let pos = unpack_position(r.i64().unwrap());
                // только стройка бота: вдали природный песок осыпается под растениями, а лава из
                // генератора дотекает до воды и шипит
                let home = chunk_of(world.spawn);
                let build = (home.0 * 16 + 10, home.1 * 16 + 8);
                // открытие портала Края слышно всему миру
                let near = pos.0.abs_diff(build.0) < 8 && pos.2.abs_diff(build.1) < 8;
                if event == 1038 || event == 1032 || event != 1501 && near {
                    world.events.push((event, pos, r.i32().unwrap()));
                }
            }
            cb::ADD_ENTITY => {
                let id = r.varint().unwrap();
                r.uuid().unwrap();
                world.kinds.insert(id, r.varint().unwrap());
                let position = [r.f64().unwrap(), r.f64().unwrap(), r.f64().unwrap()];
                // скорость (`LpVec3`): ноль занимает один байт, дальше три угла и поле данных
                let low = r.u8().unwrap();
                if low != 0 {
                    r.u8().unwrap();
                    r.i32().unwrap();
                    if low & 4 != 0 {
                        r.varint().unwrap();
                    }
                }
                for _ in 0..3 {
                    r.u8().unwrap();
                }
                let data = r.varint().unwrap();
                if data != 0 {
                    world.falling.push((id, data, (0, 0, 0)));
                }
                assert!(
                    world.entities.insert(id, position).is_none(),
                    "сущность {id} прислана дважды"
                );
            }
            cb::MOVE_ENTITY_POS | cb::MOVE_ENTITY_POS_ROT => {
                let id = r.varint().unwrap();
                let position = world.entities.get_mut(&id).expect("движение невидимого");
                for v in position {
                    *v += f64::from(r.i16().unwrap()) / 4096.0;
                }
            }
            cb::SET_ENTITY_LINK => {
                let mob = r.i32().unwrap();
                world.links.insert(mob, r.i32().unwrap());
            }
            cb::SET_PASSENGERS => {
                let vehicle = r.varint().unwrap();
                let count = r.varint().unwrap();
                let riders = (0..count).map(|_| r.varint().unwrap()).collect();
                world.passengers.insert(vehicle, riders);
            }
            cb::ENTITY_POSITION_SYNC => {
                let id = r.varint().unwrap();
                let position = [r.f64().unwrap(), r.f64().unwrap(), r.f64().unwrap()];
                *world.entities.get_mut(&id).expect("место невидимого") = position;
            }
            cb::SET_ENTITY_DATA => {
                let id = r.varint().unwrap();
                loop {
                    let field = r.u8().unwrap();
                    if field == 0xFF {
                        break;
                    }
                    let value = match r.varint().unwrap() {
                        0 => i32::from(r.u8().unwrap()),
                        1 => r.varint().unwrap(),
                        3 => r.f32().unwrap() as i32,
                        // до какого тика волк злится
                        2 => {
                            while r.u8().unwrap() & 0x80 != 0 {}
                            0
                        }
                        // хозяин питомца
                        13 => {
                            let some = r.u8().unwrap() != 0;
                            if some {
                                r.take(16).unwrap();
                            }
                            i32::from(some)
                        }
                        // окрасы животных
                        21 | 23 | 25 | 27 | 28 | 30 => r.varint().unwrap(),
                        // имя существа: строкой
                        6 => {
                            let some = r.u8().unwrap() != 0;
                            if some {
                                assert_eq!(r.u8().unwrap(), 8, "имя не строка");
                                let length = usize::from(r.u16().unwrap());
                                r.take(length).unwrap();
                            }
                            i32::from(some)
                        }
                        // пустой бывает только у рамки
                        7 => match read_stack(&mut r) {
                            Some(stack) => {
                                world.items.insert(id, stack);
                                stack.1
                            }
                            None => {
                                world.items.remove(&id);
                                0
                            }
                        },
                        9 => {
                            for _ in 0..3 {
                                r.f32().unwrap();
                            }
                            0
                        }
                        12 | 34 => r.varint().unwrap(),
                        10 => {
                            let start = unpack_position(r.i64().unwrap());
                            let thrown = world.falling.iter_mut().find(|t| t.0 == id);
                            thrown.expect("начало падения у не падающего").2 = start;
                            0
                        }
                        11 => {
                            let some = r.u8().unwrap() != 0;
                            if some {
                                r.i64().unwrap();
                            }
                            i32::from(some)
                        }
                        8 => i32::from(r.u8().unwrap()),
                        // частицы эффектов: у цветной за видом идет цвет
                        17 => {
                            let count = r.varint().unwrap();
                            for _ in 0..count {
                                let tinted =
                                    report_id("minecraft:particle_type", "minecraft:entity_effect");
                                if r.varint().unwrap() == tinted {
                                    r.i32().unwrap();
                                }
                            }
                            count
                        }
                        // одна частица облака: у цветной цвет, у дыхания сила
                        16 => {
                            let kind = r.varint().unwrap();
                            let tinted =
                                report_id("minecraft:particle_type", "minecraft:entity_effect");
                            let breath =
                                report_id("minecraft:particle_type", "minecraft:dragon_breath");
                            if kind == tinted {
                                r.i32().unwrap();
                            } else if kind == breath {
                                r.f32().unwrap();
                            }
                            kind
                        }
                        15 | 19 | 20 | 42 => r.varint().unwrap(),
                        // житель: край, ремесло и ступень
                        18 => {
                            r.varint().unwrap();
                            let profession = r.varint().unwrap();
                            profession * 10 + r.varint().unwrap()
                        }
                        other => panic!("неизвестный тип данных {other}"),
                    };
                    world.data.insert((id, field), value);
                }
            }
            cb::UPDATE_MOB_EFFECT => {
                let key = (r.varint().unwrap(), r.varint().unwrap());
                let amplifier = r.varint().unwrap();
                let duration = r.varint().unwrap();
                world
                    .effects
                    .insert(key, (amplifier, duration, r.u8().unwrap()));
            }
            cb::REMOVE_MOB_EFFECT => {
                let key = (r.varint().unwrap(), r.varint().unwrap());
                world.effects.remove(&key);
            }
            cb::UPDATE_ATTRIBUTES => {
                let id = r.varint().unwrap();
                for _ in 0..r.varint().unwrap() {
                    let attribute = r.varint().unwrap();
                    let base = r.f64().unwrap();
                    let mut by_operation = [Vec::new(), Vec::new(), Vec::new()];
                    for _ in 0..r.varint().unwrap() {
                        r.string(256).unwrap();
                        let amount = r.f64().unwrap();
                        by_operation[r.varint().unwrap() as usize].push(amount);
                    }
                    let [added, scaled, multiplied] = by_operation;
                    let start = base + added.iter().sum::<f64>();
                    let value = start + start * scaled.iter().sum::<f64>();
                    let value = multiplied.iter().fold(value, |v, a| v * (1.0 + a));
                    world.attributes.insert((id, attribute), value);
                }
            }
            cb::OPEN_BOOK => world.books.push(r.varint().unwrap()),
            cb::WAYPOINT => {
                let operation = r.varint().unwrap();
                assert!(r.bool().unwrap(), "метка названа по UUID");
                let uuid = r.uuid().unwrap();
                let style = r.string(32767).unwrap().to_string();
                let color = r.bool().unwrap().then(|| [(); 3].map(|()| r.u8().unwrap()));
                let kind = r.varint().unwrap();
                let numbers = [0, 3, 2, 1][kind as usize];
                let at = (0..numbers)
                    .map(|_| match kind {
                        3 => r.f32().unwrap().to_bits() as i32,
                        _ => r.varint().unwrap(),
                    })
                    .collect();
                if operation == 1 {
                    world.marks.remove(&uuid);
                } else {
                    let mark = Mark {
                        style,
                        color,
                        kind,
                        at,
                    };
                    world.marks.insert(uuid, mark);
                }
            }
            cb::COMMAND_SUGGESTIONS => {
                let [transaction, start, length] = [(); 3].map(|()| r.varint().unwrap());
                let words = (0..r.varint().unwrap())
                    .map(|_| {
                        let word = r.string(32767).unwrap().to_string();
                        if r.bool().unwrap() {
                            let rest = &body[body.len() - r.remaining()..];
                            let skipped = column_nbt::network_len(rest).unwrap();
                            r.take(skipped).unwrap();
                        }
                        word
                    })
                    .collect();
                world.suggested = Some((transaction, start, length, words));
            }
            cb::UPDATE_ADVANCEMENTS => world.advances.push(body.clone()),
            cb::RECIPE_BOOK_ADD => world.unlocked.push(body.clone()),
            cb::PLACE_GHOST_RECIPE => world.ghosts += 1,
            cb::SELECT_ADVANCEMENTS_TAB => world.tabs += 1,
            cb::AWARD_STATS => {
                for _ in 0..r.varint().unwrap() {
                    let key = (r.varint().unwrap(), r.varint().unwrap());
                    world.stats.insert(key, r.varint().unwrap());
                }
            }
            // окно лошади: вместо вида меню число столбцов сундука
            cb::MOUNT_SCREEN_OPEN => {
                let id = r.varint().unwrap();
                world.screen = Some((id, r.varint().unwrap()));
                world.window.clear();
                r.i32().unwrap();
            }
            cb::OPEN_SCREEN => {
                let id = r.varint().unwrap();
                world.screen = Some((id, r.varint().unwrap()));
                world.window.clear();
            }
            cb::CONTAINER_SET_CONTENT => {
                // окно 0 это свой инвентарь
                let own = r.varint().unwrap() == 0;
                let state = r.varint().unwrap();
                let (slots, worn): (Vec<_>, Vec<_>) =
                    (0..r.varint().unwrap()).map(|_| read_worn(&mut r)).unzip();
                if own {
                    world.inventory = slots;
                    world.worn = worn;
                    world.own_state = state;
                    world.cursor = read_stack(&mut r);
                } else {
                    world.window_state = state;
                    world.window = slots;
                    world.cursor = read_stack(&mut r);
                }
            }
            cb::CONTAINER_SET_DATA => {
                r.varint().unwrap();
                let bar = r.i16().unwrap() as usize;
                world.bars[bar] = r.i16().unwrap();
            }
            cb::CONTAINER_SET_SLOT => {
                let own = r.varint().unwrap() == 0;
                let state = r.varint().unwrap();
                let slot = r.i16().unwrap() as usize;
                if own {
                    world.own_state = state;
                    world.inventory[slot] = read_stack(&mut r);
                } else {
                    world.window_state = state;
                    if slot == 0 {
                        let rest = r.take(r.remaining()).unwrap();
                        world.first_slot = rest.to_vec();
                        r = Reader::new(rest);
                    }
                    world.window[slot] = read_stack(&mut r);
                }
            }
            cb::MERCHANT_OFFERS => {
                r.varint().unwrap();
                world.offers.clear();
                for _ in 0..r.varint().unwrap() {
                    let cost = |r: &mut Reader| {
                        let cost = (r.varint().unwrap(), r.varint().unwrap());
                        assert_eq!(r.varint().unwrap(), 0, "плата с компонентами");
                        cost
                    };
                    let buy = cost(&mut r);
                    let sell = read_stack(&mut r).expect("пустой товар");
                    if r.u8().unwrap() != 0 {
                        cost(&mut r);
                    }
                    r.u8().unwrap();
                    let uses = r.i32().unwrap();
                    for _ in 0..3 {
                        r.i32().unwrap();
                    }
                    r.f32().unwrap();
                    r.i32().unwrap();
                    world.offers.push((buy, sell, uses));
                }
                world.merchant = (r.varint().unwrap(), r.varint().unwrap());
            }
            cb::SET_CURSOR_ITEM => world.cursor = read_stack(&mut r),
            cb::SET_HELD_SLOT => world.held = Some(r.varint().unwrap()),
            cb::MAP_ITEM_DATA => read_map(&mut r, &mut world.maps),
            cb::CONTAINER_CLOSE => {
                world.closed.push(r.varint().unwrap());
                world.screen = None;
            }
            cb::BOSS_EVENT => {
                let uuid = r.uuid().unwrap();
                match r.varint().unwrap() {
                    // имя стоит первым и переменной длины, заполнение берется с конца
                    0 => {
                        let rest = r.take(r.remaining()).unwrap();
                        let (name, tail) = rest.split_at(rest.len() - 7);
                        let progress = f32::from_be_bytes(tail[..4].try_into().unwrap());
                        // у дракона полоса розовая, без делений, с музыкой и туманом
                        if component(name) == "entity.minecraft.ender_dragon" {
                            assert_eq!(&tail[4..], &[0, 0, 6]);
                        }
                        world.bosses.insert(uuid, progress);
                    }
                    1 => {
                        world.bosses.remove(&uuid);
                    }
                    2 => {
                        let progress = r.f32().unwrap();
                        *world.bosses.get_mut(&uuid).expect("полоса не показана") = progress;
                    }
                    // имя, цвет с делениями и флаги тесту не нужны
                    3..=5 => {}
                    other => panic!("неизвестное действие полосы {other}"),
                }
            }
            cb::BLOCK_EVENT => {
                let pos = unpack_position(r.i64().unwrap());
                let event = (r.u8().unwrap(), r.u8().unwrap());
                world.block_events.push((pos, event.0, event.1));
            }
            cb::SOUND => {
                let sound = r.varint().unwrap() - 1;
                if sound < 0 {
                    let name = r.string(32767).unwrap();
                    world.shown.push(format!("sound {name}"));
                }
                world.sounds.push(sound);
            }
            cb::STOP_SOUND => {
                let flags = r.u8().unwrap();
                let source = (flags & 1 != 0).then(|| r.varint().unwrap());
                let name = (flags & 2 != 0).then(|| r.string(32767).unwrap());
                world.shown.push(format!("stop {source:?} {name:?}"));
            }
            cb::SET_TITLE_TEXT | cb::SET_SUBTITLE_TEXT | cb::SET_ACTION_BAR_TEXT => {
                let part = match id {
                    cb::SET_TITLE_TEXT => "title",
                    cb::SET_SUBTITLE_TEXT => "subtitle",
                    _ => "actionbar",
                };
                let text = component(&body[body.len() - r.remaining()..]);
                world.shown.push(format!("{part} {text}"));
            }
            cb::SET_TITLES_ANIMATION => {
                let times = [(); 3].map(|()| r.i32().unwrap());
                world.shown.push(format!("times {times:?}"));
            }
            cb::CLEAR_TITLES => {
                let reset = r.u8().unwrap() != 0;
                world.shown.push(format!("clear {reset}"));
            }
            cb::EXPLODE => {
                for _ in 0..3 {
                    r.f64().unwrap();
                }
                let radius = r.f32().unwrap();
                let blocks = r.i32().unwrap();
                let pushed = r.u8().unwrap() != 0;
                if pushed {
                    for _ in 0..3 {
                        r.f64().unwrap();
                    }
                }
                world.blasts.push((radius, blocks, pushed));
            }
            cb::SET_EQUIPMENT => {
                let id = r.varint().unwrap();
                loop {
                    let slot = r.u8().unwrap();
                    let item = read_stack(&mut r).map(|(item, _)| item);
                    world.gear.insert((id, slot & 0x7F), item);
                    if slot & 0x80 == 0 {
                        break;
                    }
                }
            }
            cb::ANIMATE => {
                let id = r.varint().unwrap();
                world.swings.push((id, r.u8().unwrap()));
            }
            cb::PLAYER_ROTATION => {
                let yaw = r.f32().unwrap();
                r.bool().unwrap();
                world.turns.push((yaw, r.f32().unwrap()));
            }
            cb::SET_CAMERA => world.camera = Some(r.varint().unwrap()),
            cb::CHUNKS_BIOMES => {
                for _ in 0..r.varint().unwrap() {
                    let packed = r.i64().unwrap();
                    world.rebiomed.insert((packed as i32, (packed >> 32) as i32));
                    let size = r.varint().unwrap();
                    r.take(size as usize).unwrap();
                }
            }
            cb::TICKING_STATE => {
                let rate = r.f32().unwrap();
                world.pace.push((rate, r.bool().unwrap()));
            }
            cb::SET_BORDER_SIZE => {
                world.border.push(format!("size {}", r.f64().unwrap()));
            }
            cb::SET_BORDER_CENTER => {
                let (x, z) = (r.f64().unwrap(), r.f64().unwrap());
                world.border.push(format!("center {x} {z}"));
            }
            cb::SET_BORDER_LERP_SIZE => {
                let (from, to) = (r.f64().unwrap(), r.f64().unwrap());
                world.border.push(format!("lerp {from} {to}"));
            }
            cb::TRANSFER => {
                let host = r.string(255).unwrap().to_string();
                world.transfers.push((host, r.varint().unwrap()));
            }
            cb::ROTATE_HEAD => {
                let id = r.varint().unwrap();
                world.heads.insert(id, r.u8().unwrap());
            }
            cb::SET_SCORE => {
                let owner = r.string(256).unwrap().to_string();
                let objective = r.string(256).unwrap().to_string();
                world.scores.insert((owner, objective), r.varint().unwrap());
            }
            cb::RESET_SCORE => {
                let owner = r.string(256).unwrap().to_string();
                let objective = (r.u8().unwrap() != 0).then(|| r.string(256).unwrap().to_string());
                world.scores.retain(|(who, what), _| {
                    *who != owner || objective.as_ref().is_some_and(|o| o != what)
                });
            }
            cb::SET_DISPLAY_OBJECTIVE => {
                let slot = r.varint().unwrap();
                world.displayed.insert(slot, r.string(256).unwrap().to_string());
            }
            cb::SET_PLAYER_TEAM => {
                let team = r.string(256).unwrap().to_string();
                // у появления команды список участников пуст, у изменения его нет
                let method = r.u8().unwrap();
                if method == 1 {
                    world.teams.retain(|_, own| *own != team);
                }
                if method == 3 || method == 4 {
                    for _ in 0..r.varint().unwrap() {
                        let member = r.string(256).unwrap().to_string();
                        if method == 3 {
                            world.teams.insert(member, team.clone());
                        } else {
                            world.teams.remove(&member);
                        }
                    }
                }
            }
            cb::REMOVE_ENTITIES => {
                for _ in 0..r.varint().unwrap() {
                    let id = r.varint().unwrap();
                    assert!(
                        world.entities.remove(&id).is_some(),
                        "убрана неизвестная сущность {id}"
                    );
                    world.data.retain(|&(entity, _), _| entity != id);
                    world.items.remove(&id);
                    world.passengers.remove(&id);
                    world.gear.retain(|&(entity, _), _| entity != id);
                }
            }
            cb::TAKE_ITEM_ENTITY => {
                let item = r.varint().unwrap();
                r.varint().unwrap();
                world.taken.push((item, r.varint().unwrap()));
            }
            cb::DISCONNECT => panic!("сервер отключил"),
            _ => {}
        }
    }
}

/// Компонент чата из сетевого NBT строкой: перевод пишется как `ключ(доводы)`.
fn component(data: &[u8]) -> String {
    fn flatten(tag: &Tag) -> String {
        let mut out = match tag {
            Tag::String(text) => return text.clone(),
            Tag::Int(value) => return value.to_string(),
            Tag::List(parts) => return parts.iter().map(flatten).collect(),
            // элемент разнородного списка обернут в тег с пустым именем
            Tag::Compound(fields) if fields.len() == 1 && fields[0].0.is_empty() => {
                return flatten(&fields[0].1);
            }
            _ => match (tag.get("translate"), tag.get("text")) {
                (Some(Tag::String(key)), _) => match tag.get("with") {
                    Some(Tag::List(args)) => {
                        let args: Vec<String> = args.iter().map(flatten).collect();
                        format!("{key}({})", args.join(", "))
                    }
                    _ => key.clone(),
                },
                (_, Some(Tag::String(text))) => text.clone(),
                _ => panic!("не компонент: {tag:?}"),
            },
        };
        if let Some(Tag::List(extra)) = tag.get("extra") {
            extra.iter().for_each(|part| out.push_str(&flatten(part)));
        }
        out
    }
    match data[0] {
        // строка: тип, длина, байты
        8 => {
            let len = usize::from(u16::from_be_bytes([data[1], data[2]]));
            String::from_utf8(data[3..3 + len].to_vec()).unwrap()
        }
        // составной корень без имени; после него в пакете могут идти другие поля, их разборщик
        // не читает
        10 => flatten(&column_nbt::parse(&[&[10, 0, 0][..], &data[1..]].concat()).unwrap()),
        // прочие корни (список) разборщику подаются внутри составного
        kind => {
            let named = [&[10, 0, 0, kind, 0, 1, b'x'][..], &data[1..], &[0]].concat();
            let root = column_nbt::parse(&named).unwrap();
            flatten(root.get("x").unwrap())
        }
    }
}

fn read_map(r: &mut Reader, maps: &mut BTreeMap<i32, Sheet>) {
    let sheet = maps.entry(r.varint().unwrap()).or_default();
    sheet.colors.resize(128 * 128, 0);
    sheet.scale = r.u8().unwrap();
    // заперта ли
    r.bool().unwrap();
    if r.bool().unwrap() {
        let count = r.varint().unwrap();
        sheet.icons = (0..count)
            .map(|_| {
                let kind = r.varint().unwrap();
                let (x, z) = (r.u8().unwrap() as i8, r.u8().unwrap() as i8);
                r.u8().unwrap();
                assert!(!r.bool().unwrap(), "подписей тут нет");
                (kind, x, z)
            })
            .collect();
    }
    let width = usize::from(r.u8().unwrap());
    if width > 0 {
        let height = usize::from(r.u8().unwrap());
        let (left, top) = (usize::from(r.u8().unwrap()), usize::from(r.u8().unwrap()));
        assert_eq!(r.varint().unwrap() as usize, width * height);
        for y in 0..height {
            for x in 0..width {
                sheet.colors[left + x + (top + y) * 128] = r.u8().unwrap();
            }
        }
    }
    assert_eq!(r.remaining(), 0);
}

fn new_world() -> World {
    World {
        flat: false,
        suggested: None,
        marks: BTreeMap::new(),
        offers: Vec::new(),
        merchant: (0, 0),
        kinds: BTreeMap::new(),
        blasts: Vec::new(),
        loaded: BTreeSet::new(),
        center: (i32::MAX, i32::MAX),
        spawn: [0.0; 3],
        chat: Vec::new(),
        info_updates: 0,
        editor: None,
        in_batch: 0,
        packets: BTreeMap::new(),
        blocks: BTreeMap::new(),
        acks: Vec::new(),
        relit: BTreeSet::new(),
        events: Vec::new(),
        entities: BTreeMap::new(),
        passengers: BTreeMap::new(),
        links: BTreeMap::new(),
        heads: BTreeMap::new(),
        data: BTreeMap::new(),
        gear: BTreeMap::new(),
        swings: Vec::new(),
        turns: Vec::new(),
        camera: None,
        transfers: Vec::new(),
        pace: Vec::new(),
        border: Vec::new(),
        rebiomed: BTreeSet::new(),
        maps: BTreeMap::new(),
        pushed: Vec::new(),
        tilted: Vec::new(),
        cooldowns: Vec::new(),
        dimension: "minecraft:overworld".into(),
        falling: Vec::new(),
        trees: Vec::new(),
        statuses: Vec::new(),
        clocks: Vec::new(),
        game_events: Vec::new(),
        health: 0.0,
        food: 0,
        deaths: Vec::new(),
        damaged: Vec::new(),
        respawned: 0,
        rules: BTreeMap::new(),
        difficulty: -1,
        level: -1,
        total: -1,
        cracks: Vec::new(),
        screen: None,
        window_state: 0,
        own_state: 0,
        window: Vec::new(),
        cursor: None,
        bars: [0; 10],
        first_slot: Vec::new(),
        time: 0,
        closed: Vec::new(),
        books: Vec::new(),
        advances: Vec::new(),
        unlocked: Vec::new(),
        ghosts: 0,
        tabs: 0,
        block_events: Vec::new(),
        sounds: Vec::new(),
        shown: Vec::new(),
        bosses: BTreeMap::new(),
        scores: BTreeMap::new(),
        stats: BTreeMap::new(),
        teams: BTreeMap::new(),
        displayed: BTreeMap::new(),
        items: BTreeMap::new(),
        block_entities: BTreeMap::new(),
        taken: Vec::new(),
        inventory: Vec::new(),
        worn: Vec::new(),
        held: None,
        effects: BTreeMap::new(),
        attributes: BTreeMap::new(),
    }
}

/// Номер записи реестра из отчета генератора данных.
fn report_id(registry: &str, name: &str) -> i32 {
    static REPORT: std::sync::OnceLock<serde_json::Value> = std::sync::OnceLock::new();
    let report = REPORT.get_or_init(|| {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../reference/vanilla-data/reports/registries.json"
        );
        serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
    });
    let entry = &report[registry]["entries"][name]["protocol_id"];
    entry.as_i64().unwrap() as i32
}

/// Номер предмета и количество; из компонентов ждут разве что износ.
fn read_stack(r: &mut Reader) -> Option<(i32, i32)> {
    read_worn(r).0
}

/// То же и износ, если он есть.
fn read_worn(r: &mut Reader) -> (Option<(i32, i32)>, i32) {
    let count = r.varint().unwrap();
    if count == 0 {
        return (None, 0);
    }
    let item = r.varint().unwrap();
    let (added, removed) = (r.varint().unwrap(), r.varint().unwrap());
    let mut damage = 0;
    for _ in 0..added {
        match r.varint().unwrap() {
            // свое имя: строка NBT
            6 => {
                assert_eq!(r.u8().unwrap(), 8);
                let len = r.u16().unwrap();
                r.take(usize::from(len)).unwrap();
            }
            // чары и узоры знамени: пары чисел
            13 | 42 | 72 => {
                for _ in 0..r.varint().unwrap() * 2 {
                    r.varint().unwrap();
                }
            }
            // содержимое ящика: ячейки до последней занятой, предметы без своих компонентов
            75 => {
                for _ in 0..r.varint().unwrap() {
                    if r.bool().unwrap() {
                        let stack: [i32; 4] = std::array::from_fn(|_| r.varint().unwrap());
                        assert_eq!(stack[2..], [0, 0]);
                    }
                }
            }
            // зелье без своего цвета, эффектов и имени
            51 => {
                if r.bool().unwrap() {
                    r.varint().unwrap();
                }
                assert!(!r.bool().unwrap());
                assert_eq!(r.varint().unwrap(), 0);
                assert!(!r.bool().unwrap());
            }
            // заряд арбалета: предметы без своих компонентов или с пометкой даровой
            49 => {
                for _ in 0..r.varint().unwrap() {
                    let stack: [i32; 4] = std::array::from_fn(|_| r.varint().unwrap());
                    assert_eq!(stack[3], 0);
                    for _ in 0..stack[2] {
                        assert_eq!(r.varint().unwrap(), 22, "у заряда только пометка даровой");
                        // пустой объект NBT
                        assert_eq!([r.u8().unwrap(), r.u8().unwrap()], [10, 0]);
                    }
                }
            }
            // износ
            3 => damage = r.varint().unwrap(),
            // надбавка за прежние починки
            19 => {
                r.varint().unwrap();
            }
            // название предмета и метки карты: значения NBT
            9 | 47 => {
                let mut rest = r.take(r.remaining()).unwrap();
                let len = column_nbt::network_len(rest).unwrap();
                rest = &rest[len..];
                *r = Reader::new(rest);
            }
            // цвет карты
            45 => {
                r.i32().unwrap();
            }
            // что сделать с картой при взятии: увеличить или запереть
            48 => {
                r.varint().unwrap();
            }
            // номер карты
            46 => {
                r.varint().unwrap();
            }
            // страницы книги с пером
            54 => {
                for _ in 0..r.varint().unwrap() {
                    r.string(1024).unwrap();
                    assert!(!r.bool().unwrap());
                }
            }
            // подписанная книга: название, автор, поколение, страницы, признак разбора
            55 => {
                r.string(32).unwrap();
                assert!(!r.bool().unwrap());
                r.string(64).unwrap();
                r.varint().unwrap();
                for _ in 0..r.varint().unwrap() {
                    let mut rest = r.take(r.remaining()).unwrap();
                    let len = column_nbt::network_len(rest).unwrap();
                    rest = &rest[len..];
                    *r = Reader::new(rest);
                    assert!(!r.bool().unwrap());
                }
                r.bool().unwrap();
            }
            // компас с магнетита: цель, если есть, и признак слежения
            67 => {
                if r.bool().unwrap() {
                    r.string(256).unwrap();
                    r.position().unwrap();
                }
                r.bool().unwrap();
            }
            // отладочная палка с выбранными свойствами и книга знаний: NBT
            57 | 58 => {
                let rest = r.take(r.remaining()).unwrap();
                let len = column_nbt::network_len(rest).unwrap();
                *r = Reader::new(&rest[len..]);
            }
            // усиление зловещей бутыли
            63 => {
                r.varint().unwrap();
            }
            // наибольшая стопка
            1 => {
                r.varint().unwrap();
            }
            // неразрушимость: значения нет
            4 => {}
            // данные плагинов и карт: значение NBT
            0 => {
                let rest = r.take(r.remaining()).unwrap();
                let len = column_nbt::network_len(rest).unwrap();
                *r = Reader::new(&rest[len..]);
            }
            // модель и редкость
            10 => {
                r.string(256).unwrap();
            }
            12 => {
                r.varint().unwrap();
            }
            // числа, признаки, строки и цвета своей модели
            17 => {
                for _ in 0..r.varint().unwrap() {
                    r.i32().unwrap();
                }
                for _ in 0..r.varint().unwrap() {
                    r.bool().unwrap();
                }
                for _ in 0..r.varint().unwrap() {
                    r.string(256).unwrap();
                }
                for _ in 0..r.varint().unwrap() {
                    r.i32().unwrap();
                }
            }
            // блеск чар
            21 => {
                r.bool().unwrap();
            }
            // цвет кожаной брони
            44 => {
                r.i32().unwrap();
            }
            // подписи под названием: значения NBT
            11 => {
                for _ in 0..r.varint().unwrap() {
                    let rest = r.take(r.remaining()).unwrap();
                    let len = column_nbt::network_len(rest).unwrap();
                    *r = Reader::new(&rest[len..]);
                }
            }
            // незнакомое молча не пропускается: за ним съехали бы все следующие ячейки
            kind => panic!("бот не разбирает компонент {kind}"),
        }
    }
    // за добавленными идут номера убранных
    for _ in 0..removed {
        r.varint().unwrap();
    }
    (Some((item, count)), damage)
}

/// Разбирает обновление света целиком и возвращает чанк.
fn parse_light(body: &[u8]) -> (i32, i32) {
    let mut r = Reader::new(body);
    let pos = (r.varint().unwrap(), r.varint().unwrap());
    let mut layers = 0;
    for i in 0..4 {
        let n = r.varint().unwrap() as usize;
        for _ in 0..n {
            let mask = r.i64().unwrap();
            if i < 2 {
                layers += mask.count_ones();
            }
        }
    }
    let mut sent = 0;
    for _ in 0..2 {
        for _ in 0..r.varint().unwrap() {
            assert_eq!(r.varint().unwrap(), 2048);
            r.take(2048).unwrap();
            sent += 1;
        }
    }
    assert_eq!(sent, layers, "слоев света не столько, сколько в масках");
    assert_eq!(r.remaining(), 0);
    pos
}

/// Состояния всех блоков пакета чанка: 24 секции снизу вверх, внутри y, z, x.
fn chunk_blocks(body: &[u8]) -> Vec<i32> {
    let mut r = Reader::new(body);
    r.i32().unwrap();
    r.i32().unwrap();
    for _ in 0..r.varint().unwrap() {
        r.varint().unwrap();
        let n = r.varint().unwrap() as usize;
        r.take(n * 8).unwrap();
    }
    let len = r.varint().unwrap() as usize;
    let mut sections = Reader::new(r.take(len).unwrap());
    let container = |r: &mut Reader, entries: usize, indirect_up_to: u8| -> Vec<i32> {
        let bits = r.u8().unwrap();
        if bits == 0 {
            return vec![r.varint().unwrap(); entries];
        }
        let mut palette = Vec::new();
        if bits <= indirect_up_to {
            for _ in 0..r.varint().unwrap() {
                palette.push(r.varint().unwrap());
            }
        }
        let per_long = 64 / usize::from(bits);
        let longs: Vec<u64> = (0..entries.div_ceil(per_long))
            .map(|_| r.i64().unwrap() as u64)
            .collect();
        (0..entries)
            .map(|at| {
                let shift = (at % per_long) * usize::from(bits);
                let value = (longs[at / per_long] >> shift) & ((1 << bits) - 1);
                palette.get(value as usize).copied().unwrap_or(value as i32)
            })
            .collect()
    };
    let mut blocks = Vec::with_capacity(24 * 4096);
    while sections.remaining() > 0 {
        sections.i16().unwrap();
        sections.i16().unwrap();
        blocks.extend(container(&mut sections, 4096, 8));
        container(&mut sections, 64, 3);
    }
    blocks
}

fn block_in_chunk(body: &[u8], x: usize, y: i32, z: usize) -> i32 {
    chunk_blocks(body)[((y + 64) as usize) << 8 | z << 4 | x]
}

/// Первая свободная клетка над колонкой по карте `MOTION_BLOCKING` из пакета чанка.
fn free_above(body: &[u8], x: usize, z: usize) -> i32 {
    let mut r = Reader::new(body);
    r.i32().unwrap();
    r.i32().unwrap();
    for _ in 0..r.varint().unwrap() {
        let kind = r.varint().unwrap();
        let longs: Vec<u64> = (0..r.varint().unwrap())
            .map(|_| r.i64().unwrap() as u64)
            .collect();
        if kind == 4 {
            let at = z * 16 + x;
            let value = (longs[at / 7] >> ((at % 7) * 9)) & 511;
            return value as i32 - 64;
        }
    }
    panic!("нет карты MOTION_BLOCKING");
}

/// Номера состояний блока и номер предмета из отчетов ванили.
struct Ids {
    stone: i32,
    stone_item: i32,
    door: std::ops::RangeInclusive<i32>,
    door_item: i32,
    helmet_item: i32,
    sand: i32,
    sand_item: i32,
    cactus: i32,
    cactus_item: i32,
    dirt: i32,
    farmland_item: i32,
    sapling_item: i32,
    /// Ствол березы стоймя.
    log: i32,
    /// Все уровни воды.
    water: std::ops::RangeInclusive<i32>,
    bucket: i32,
    water_bucket: i32,
    dirt_item: i32,
    short_grass_item: i32,
    bone_meal: i32,
    tall_grass: std::ops::RangeInclusive<i32>,
    fire: std::ops::RangeInclusive<i32>,
    flint: i32,
    ender_eye: i32,
    diamond_pickaxe: i32,
    oak_sign: i32,
    red_dye: i32,
    glow_ink_sac: i32,
    honeycomb: i32,
    oak_planks: i32,
    /// Звуки: камень ставят, дверь открывают, ведро льют и набирают.
    heard: [i32; 4],
}

fn ids_from_reports(data_dir: &str) -> Ids {
    let report = |name: &str| -> serde_json::Value {
        let path = std::path::Path::new(data_dir).join("reports").join(name);
        serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
    };
    let blocks = report("blocks.json");
    let states = |name: &str| -> Vec<i32> {
        blocks[name]["states"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s["id"].as_i64().unwrap() as i32)
            .collect()
    };
    let registries = report("registries.json");
    let item = |name: &str| {
        registries["minecraft:item"]["entries"][name]["protocol_id"]
            .as_i64()
            .unwrap() as i32
    };
    let door = states("minecraft:oak_door");
    let water = states("minecraft:water");
    let tall_grass = states("minecraft:tall_grass");
    let fire = states("minecraft:fire");
    Ids {
        stone: states("minecraft:stone")[0],
        stone_item: item("minecraft:stone"),
        diamond_pickaxe: item("minecraft:diamond_pickaxe"),
        oak_sign: item("minecraft:oak_sign"),
        red_dye: item("minecraft:red_dye"),
        glow_ink_sac: item("minecraft:glow_ink_sac"),
        honeycomb: item("minecraft:honeycomb"),
        oak_planks: item("minecraft:oak_planks"),
        door: door[0]..=door[door.len() - 1],
        door_item: item("minecraft:oak_door"),
        helmet_item: item("minecraft:iron_helmet"),
        sand: states("minecraft:sand")[0],
        sand_item: item("minecraft:sand"),
        cactus: states("minecraft:cactus")[0],
        cactus_item: item("minecraft:cactus"),
        dirt: states("minecraft:dirt")[0],
        farmland_item: item("minecraft:farmland"),
        sapling_item: item("minecraft:birch_sapling"),
        log: states("minecraft:birch_log")[1],
        water: water[0]..=water[water.len() - 1],
        bucket: item("minecraft:bucket"),
        water_bucket: item("minecraft:water_bucket"),
        dirt_item: item("minecraft:dirt"),
        short_grass_item: item("minecraft:short_grass"),
        bone_meal: item("minecraft:bone_meal"),
        tall_grass: tall_grass[0]..=tall_grass[tall_grass.len() - 1],
        fire: fire[0]..=fire[fire.len() - 1],
        flint: item("minecraft:flint_and_steel"),
        ender_eye: item("minecraft:ender_eye"),
        heard: [
            "block.stone.place",
            "block.wooden_door.open",
            "item.bucket.empty",
            "item.bucket.fill",
        ]
        .map(|name| {
            let name = format!("minecraft:{name}");
            registries["minecraft:sound_event"]["entries"][name]["protocol_id"]
                .as_i64()
                .unwrap() as i32
        }),
    }
}

/// Кладет предмет в выбранную ячейку пояса.
fn hold(bot: &mut Bot, item: i32) {
    put(bot, 36, item);
}

/// Кладет предмет в ячейку окна инвентаря.
fn put(bot: &mut Bot, slot: i16, item: i32) {
    let mut w = Writer::packet(ids::play_sb::SET_CREATIVE_MODE_SLOT);
    w.i16(slot);
    w.varint(1);
    w.varint(item);
    w.varint(0);
    w.varint(0);
    bot.send(w);
}

/// Щелчок правой кнопкой по верхней грани блока.
fn click_top(bot: &mut Bot, (x, y, z): (i32, i32, i32), sequence: i32) {
    let mut w = Writer::packet(ids::play_sb::USE_ITEM_ON);
    w.varint(0);
    w.position(x, y, z);
    w.varint(1);
    w.f32(0.5);
    w.f32(1.0);
    w.f32(0.5);
    w.bool(false);
    w.bool(false);
    w.varint(sequence);
    bot.send(w);
}

/// Щелчок предметом из руки, глядя из `eye` на `target`.
fn use_at(bot: &mut Bot, eye: [f64; 3], target: [f64; 3], sequence: i32) {
    let d: [f64; 3] = std::array::from_fn(|i| target[i] - eye[i]);
    let yaw = (-d[0]).atan2(d[2]).to_degrees() as f32;
    let pitch = -d[1].atan2(d[0].hypot(d[2])).to_degrees() as f32;
    let mut w = Writer::packet(ids::play_sb::USE_ITEM);
    w.varint(0);
    w.varint(sequence);
    w.f32(yaw);
    w.f32(pitch);
    bot.send(w);
}

/// Ломает блок: в творческом режиме сразу.
fn dig(bot: &mut Bot, (x, y, z): (i32, i32, i32), sequence: i32) {
    let mut w = Writer::packet(ids::play_sb::PLAYER_ACTION);
    w.varint(0);
    w.position(x, y, z);
    w.u8(1);
    w.varint(sequence);
    bot.send(w);
}

fn move_to(bot: &mut Bot, position: [f64; 3]) {
    let mut w = Writer::packet(ids::play_sb::MOVE_PLAYER_POS);
    for v in position {
        w.f64(v);
    }
    w.u8(0);
    bot.send(w);
}

/// Первый шагает, крутит головой, приседает, бежит и машет рукой, а второй это видит.
fn watch(first: &mut Bot, second: &mut Bot, seen: &mut World, id: i32, from: [f64; 3]) {
    let to = [from[0] + 0.5, from[1], from[2]];
    let mut w = Writer::packet(ids::play_sb::MOVE_PLAYER_POS_ROT);
    for v in to {
        w.f64(v);
    }
    w.f32(90.0);
    w.f32(0.0);
    w.u8(0);
    first.send(w);
    play_until(second, seen, |w| {
        w.heads.get(&id) == Some(&64) && (w.entities[&id][0] - to[0]).abs() < 1e-3
    });

    let input = |bot: &mut Bot, keys: u8| {
        let mut w = Writer::packet(ids::play_sb::PLAYER_INPUT);
        w.u8(keys);
        bot.send(w);
    };
    // 32: клавиша приседания; поле 0 это общие флаги, поле 6 поза
    input(first, 32);
    play_until(second, seen, |w| {
        w.data.get(&(id, 0)) == Some(&2) && w.data.get(&(id, 6)) == Some(&5)
    });
    input(first, 0);
    play_until(second, seen, |w| {
        w.data.get(&(id, 0)) == Some(&0) && w.data.get(&(id, 6)) == Some(&0)
    });
    let mut w = Writer::packet(ids::play_sb::PLAYER_COMMAND);
    w.varint(id);
    w.varint(1);
    w.varint(0);
    first.send(w);
    play_until(second, seen, |w| w.data.get(&(id, 0)) == Some(&8));
    let mut w = Writer::packet(ids::play_sb::SWING);
    w.varint(0);
    first.send(w);
    play_until(second, seen, |w| w.swings == [(id, 0)]);
}

#[test]
fn client_joins_loads_chunks_moves_and_chats() {
    let data_dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../reference/vanilla-data");
    if !std::path::Path::new(data_dir).join("data").is_dir() {
        eprintln!("reference/vanilla-data не найден, тест пропущен");
        return;
    }
    let world_dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("join-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&world_dir);
    let config = Config {
        address: "127.0.0.1:0".into(),
        data_dir: data_dir.into(),
        world_dir: Some(world_dir.clone()),
        seed: Some(12345),
        view_distance: 8,
        // чанки сравниваются после перезапуска, случайные тики меняли бы их по дороге
        random_tick_speed: Some(0),
        motd: "проверка".into(),
        ..Config::default()
    };
    let server = Server::bind(config.clone()).unwrap();
    let address = server.address();
    let stopper = server.stopper();
    let console = server.console();
    let running = std::thread::spawn(move || server.run());

    let mut ping = Bot::connect(address, 1);
    ping.send(Writer::packet(ids::status_sb::STATUS_REQUEST));
    let body = ping.expect(ids::status_cb::STATUS_RESPONSE);
    let json = Reader::new(&body).string(32767).unwrap();
    assert!(json.contains("\"protocol\":776"), "{json}");
    assert!(json.contains("проверка"), "{json}");
    let mut w = Writer::packet(ids::status_sb::PING_REQUEST);
    w.i64(42);
    ping.send(w);
    let body = ping.expect(ids::status_cb::PONG_RESPONSE);
    assert_eq!(Reader::new(&body).i64().unwrap(), 42);

    let mut first = Bot::join(address, "Bot");
    let login = first.expect(ids::play_cb::LOGIN);
    // метка переживает перезапуск вместе с игроком
    assert!(console.run("tag Bot add keeper"));
    let mut world = new_world();
    let count = visible((0, 0)).len();
    play_until(&mut first, &mut world, |w| w.loaded.len() == count);
    let home = world.center;
    let spawn_view = visible(home);
    assert_eq!(chunk_of(world.spawn), home);
    assert_eq!(world.loaded, spawn_view);
    assert!(world.spawn[1] > -64.0 && world.spawn[1] < 320.0);
    let spawn = world.spawn;
    let seen = world.packets.clone();

    // переход на три чанка на восток: дальние чанки забываются, новые приходят
    let mut w = Writer::packet(ids::play_sb::MOVE_PLAYER_POS);
    w.f64(world.spawn[0] + 48.0);
    w.f64(world.spawn[1]);
    w.f64(world.spawn[2]);
    w.u8(0);
    first.send(w);
    let moved = visible((home.0 + 3, home.1));
    play_until(&mut first, &mut world, |w| w.loaded == moved);
    assert_eq!(world.center, (home.0 + 3, home.1));

    // второй игрок видит тот же мир, а первый узнает о нем
    let mut second = Bot::join(address, "Friend");
    let second_login = second.expect(ids::play_cb::LOGIN);
    let mut other = new_world();
    play_until(&mut second, &mut other, |w| {
        w.loaded.len() == spawn_view.len()
    });
    assert_eq!(other.loaded, spawn_view);
    let mut w = Writer::packet(ids::play_sb::CHAT);
    w.string("привет");
    second.send(w);
    play_until(&mut first, &mut world, |w| {
        w.chat
            .iter()
            .any(|line| line == "chat.type.text(Friend, привет)")
    });
    assert!(
        world
            .chat
            .iter()
            .any(|line| line == "multiplayer.player.joined(Friend)")
    );
    assert!(world.info_updates >= 2);

    // игроки появляются друг у друга там, где стоят
    let first_id = Reader::new(&login).i32().unwrap();
    let second_id = Reader::new(&second_login).i32().unwrap();
    play_until(&mut second, &mut other, |w| {
        w.entities.contains_key(&first_id)
    });
    play_until(&mut first, &mut world, |w| {
        w.entities.contains_key(&second_id)
    });
    let there = [spawn[0] + 48.0, spawn[1], spawn[2]];
    assert_eq!(other.entities[&first_id], there);
    assert_eq!(world.entities[&second_id], spawn);
    let ids_ = ids_from_reports(data_dir);
    let stone = Some(&Some(ids_.stone_item));
    hold(&mut first, ids_.stone_item);
    // ячейка 5 в окне это голова, в пакете вещей голова идет пятой
    put(&mut first, 5, ids_.helmet_item);
    let helmet = Some(&Some(ids_.helmet_item));
    play_until(&mut second, &mut other, |w| {
        w.gear.get(&(first_id, 0)) == stone && w.gear.get(&(first_id, 5)) == helmet
    });

    // дальность клиента бота 3, то есть 48 блоков: на границе игрок виден, в полушаге за ней нет,
    // а вернувшись появляется заново со всем, что на нем
    move_to(&mut first, [spawn[0] + 48.5, spawn[1], spawn[2]]);
    play_until(&mut second, &mut other, |w| {
        !w.entities.contains_key(&first_id)
    });
    play_until(&mut first, &mut world, |w| {
        !w.entities.contains_key(&second_id)
    });
    move_to(&mut first, spawn);
    play_until(&mut second, &mut other, |w| {
        w.entities.get(&first_id) == Some(&spawn)
            && w.gear.get(&(first_id, 0)) == stone
            && w.gear.get(&(first_id, 5)) == helmet
    });
    watch(&mut first, &mut second, &mut other, first_id, spawn);
    move_to(&mut first, spawn);

    // постройка: первый игрок снова рядом со вторым и строит у него на глазах
    play_until(&mut first, &mut world, |w| w.loaded == spawn_view);
    let corner = (home.0 * 16, home.1 * 16);
    let floor = free_above(&seen[&home], 8, 8);
    let spot = [
        f64::from(corner.0) + 8.5,
        f64::from(floor),
        f64::from(corner.1) + 8.5,
    ];
    move_to(&mut first, spot);
    move_to(&mut second, spot);
    // звук слышат только рядом, поэтому щелкать можно, когда сервер уже переставил второго
    play_until(&mut first, &mut world, |w| {
        let near = |p: &[f64; 3]| (p[0] - spot[0]).abs() + (p[2] - spot[2]).abs() < 0.1;
        w.entities.values().any(near)
    });
    let free = free_above(&seen[&home], 10, 8);
    let (bx, bz) = (corner.0 + 10, corner.1 + 8);
    let base = (bx, free + 2, bz);
    let above = (bx, free + 3, bz);
    click_top(&mut first, base, 1);
    play_until(&mut first, &mut world, |w| w.acks.contains(&1));
    assert_eq!(world.blocks[&base], ids_.stone);
    assert!(world.relit.contains(&home), "тень под блоком не пришла");
    click_top(&mut first, base, 2);
    play_until(&mut first, &mut world, |w| w.acks.contains(&2));
    assert_eq!(world.blocks[&above], ids_.stone);
    play_until(&mut second, &mut other, |w| {
        w.blocks.get(&above) == Some(&ids_.stone)
    });
    assert_eq!(other.blocks[&base], ids_.stone);
    assert!(other.relit.contains(&home));
    // чужую постановку слышно, свою клиент озвучивает сам
    let [put_stone, opening, poured, filled] = ids_.heard;
    let count = |w: &World, sound| w.sounds.iter().filter(|&&s| s == sound).count();
    play_until(&mut second, &mut other, |w| count(w, put_stone) == 2);

    dig(&mut first, above, 3);
    play_until(&mut first, &mut world, |w| w.acks.contains(&3));
    assert_eq!(world.blocks[&above], 0);
    // событие идет раньше изменения блока, поэтому ждем само изменение
    play_until(&mut second, &mut other, |w| {
        w.blocks.get(&above) == Some(&0)
    });
    assert_eq!(other.events, [(2001, above, ids_.stone)]);
    assert!(world.events.is_empty(), "копавшему событие не нужно");

    // дверь: две половины, щелчок открывает, без нижней пропадает верхняя
    let top = (bx, free + 4, bz);
    hold(&mut first, ids_.door_item);
    click_top(&mut first, base, 4);
    play_until(&mut first, &mut world, |w| w.acks.contains(&4));
    let (lower, upper) = (world.blocks[&above], world.blocks[&top]);
    assert!(ids_.door.contains(&lower) && ids_.door.contains(&upper) && lower != upper);
    click_top(&mut first, above, 5);
    play_until(&mut first, &mut world, |w| w.acks.contains(&5));
    assert!(ids_.door.contains(&world.blocks[&above]) && world.blocks[&above] != lower);
    assert!(ids_.door.contains(&world.blocks[&top]) && world.blocks[&top] != upper);
    play_until(&mut second, &mut other, |w| count(w, opening) == 1);
    let opened = [
        (2001, above, world.blocks[&above]),
        (2001, top, world.blocks[&top]),
    ];
    dig(&mut first, above, 6);
    play_until(&mut first, &mut world, |w| w.acks.contains(&6));
    assert_eq!((world.blocks[&above], world.blocks[&top]), (0, 0));
    // верхнюю половину разрушил уже сам мир, поэтому о ней слышит и копавший
    assert_eq!(world.events, opened[1..]);

    play_until(&mut second, &mut other, |w| {
        w.gear.get(&(first_id, 0)) == Some(&Some(ids_.door_item))
    });

    // кактус на песке в два блока: без песка он рассыпается тиками, по блоку за тик
    let tall = (bx, free + 5, bz);
    hold(&mut first, ids_.sand_item);
    click_top(&mut first, above, 7);
    hold(&mut first, ids_.cactus_item);
    click_top(&mut first, above, 8);
    click_top(&mut first, top, 9);
    play_until(&mut first, &mut world, |w| w.acks.contains(&9));
    assert_eq!(world.blocks[&above], ids_.sand);
    assert_eq!(world.blocks[&top], ids_.cactus);
    assert_eq!(world.blocks[&tall], ids_.cactus);
    dig(&mut first, above, 10);
    let broken = [(2001, top, ids_.cactus), (2001, tall, ids_.cactus)];
    play_until(&mut first, &mut world, |w| {
        w.events.len() == 3 && w.blocks[&tall] == 0
    });
    assert_eq!(world.events[1..], broken);
    assert_eq!(world.blocks[&top], 0);
    play_until(&mut second, &mut other, |w| {
        w.events.len() == 6 && w.blocks[&tall] == 0
    });
    assert_eq!(other.events[1..3], opened);
    assert_eq!(other.events[3], (2001, above, ids_.sand));
    assert_eq!(other.events[4..], broken);

    // ведро: вылитую воду видят оба, пустое ведро ее забирает, и растекшееся пересыхает
    let eye = [spot[0], spot[1] + 1.62, spot[2]];
    let side = [
        f64::from(bx) + 0.5,
        f64::from(base.1) + 0.5,
        f64::from(bz) + 0.5,
    ];
    // считаются только новые клетки воды у постройки: природная вода есть и растекается сама
    let water = |w: &World| {
        let near = |p: &(i32, i32, i32)| {
            p.0.abs_diff(base.0) < 8 && p.1.abs_diff(base.1) < 8 && p.2.abs_diff(base.2) < 8
        };
        let cells = w.blocks.iter().filter(|(_, s)| ids_.water.contains(s));
        cells
            .map(|(&p, _)| p)
            .filter(near)
            .collect::<std::collections::HashSet<_>>()
    };
    let natural = water(&world);
    let wet = |w: &World| !water(w).is_subset(&natural);
    hold(&mut first, ids_.water_bucket);
    use_at(&mut first, eye, side, 11);
    play_until(&mut first, &mut world, wet);
    play_until(&mut second, &mut other, wet);
    hold(&mut first, ids_.bucket);
    use_at(&mut first, eye, side, 12);
    play_until(&mut first, &mut world, |w| w.acks.contains(&12) && !wet(w));
    play_until(&mut second, &mut other, |w| {
        count(w, poured) == 1 && count(w, filled) == 1
    });
    let own = [put_stone, opening, poured, filled];
    assert_eq!(own.map(|sound| count(&world, sound)), [0; 4]);

    // костная мука: трава на земле вырастает в высокую, частицы видит и тот, кто удобрял
    hold(&mut first, ids_.dirt_item);
    click_top(&mut first, base, 13);
    hold(&mut first, ids_.short_grass_item);
    click_top(&mut first, above, 14);
    hold(&mut first, ids_.bone_meal);
    click_top(&mut first, top, 15);
    play_until(&mut first, &mut world, |w| {
        w.acks.contains(&15) && ids_.tall_grass.contains(&w.blocks[&tall])
    });
    assert!(ids_.tall_grass.contains(&world.blocks[&top]));
    assert_eq!(world.events.last(), Some(&(1505, top, 15)));
    dig(&mut first, top, 16);
    dig(&mut first, above, 17);
    play_until(&mut first, &mut world, |w| {
        w.acks.contains(&17) && w.blocks[&above] == 0
    });
    // песок без опоры летит сущностью и встает блоком ниже, это видят оба
    hold(&mut first, ids_.stone_item);
    click_top(&mut first, base, 18);
    click_top(&mut first, above, 19);
    hold(&mut first, ids_.sand_item);
    click_top(&mut first, top, 20);
    play_until(&mut first, &mut world, |w| w.acks.contains(&20));
    assert_eq!(world.blocks[&tall], ids_.sand);
    dig(&mut first, top, 21);
    let ours = |w: &World| w.falling.iter().find(|t| t.2 == tall).copied();
    let landed = |w: &World| {
        let thrown = ours(w);
        thrown.is_some_and(|t| !w.entities.contains_key(&t.0)) && w.blocks[&top] == ids_.sand
    };
    for (bot, seen) in [(&mut first, &mut world), (&mut second, &mut other)] {
        play_until(bot, seen, landed);
        assert_eq!(ours(seen).unwrap().1, ids_.sand);
        assert_eq!(seen.blocks[&tall], 0);
    }
    dig(&mut first, top, 22);
    dig(&mut first, above, 23);
    play_until(&mut first, &mut world, |w| w.acks.contains(&23));

    // огниво зажигает огонь над блоком, а потушенный рукой огонь шипит для всех, и для тушившего
    hold(&mut first, ids_.flint);
    click_top(&mut first, base, 24);
    let lit = |w: &World| ids_.fire.contains(&w.blocks[&above]);
    play_until(&mut first, &mut world, lit);
    play_until(&mut second, &mut other, lit);
    dig(&mut first, above, 25);
    for (bot, seen) in [(&mut first, &mut world), (&mut second, &mut other)] {
        play_until(bot, seen, |w| {
            w.blocks[&above] == 0 && w.events.last() == Some(&(1009, above, 0))
        });
    }
    drop(first);
    play_until(&mut second, &mut other, |w| {
        w.chat
            .iter()
            .any(|line| line == "multiplayer.player.left(Bot)")
            && !w.entities.contains_key(&first_id)
    });
    stopper.stop();
    running.join().unwrap().unwrap();
    assert!(world_dir.join("level.dat").is_file());
    assert!(
        world_dir
            .join("dimensions/minecraft/overworld/region/r.0.0.mca")
            .is_file()
    );

    // Перезапуск без зерна: мир, точка входа и чанки берутся с диска.
    let server = Server::bind(Config {
        seed: None,
        ..config
    })
    .unwrap();
    assert_eq!(server.seed(), 12345);
    let address = server.address();
    let stopper = server.stopper();
    let console = server.console();
    let running = std::thread::spawn(move || server.run());
    let mut again = Bot::join(address, "Bot");
    assert_eq!(again.expect(ids::play_cb::LOGIN), login);
    let mut reloaded = new_world();
    play_until(&mut again, &mut reloaded, |w| {
        w.loaded.len() == spawn_view.len()
    });
    // игрок входит там же, где вышел
    assert_eq!(reloaded.spawn, spot);
    assert!(console.run("say @a[tag=keeper]"));
    play_until(&mut again, &mut reloaded, |w| {
        w.chat
            .iter()
            .any(|line| line == "chat.type.announcement(Server, Bot)")
    });
    // мир живет: вода и лава из генератора дотекают, смытые растения меняют соседей. Прочитанный с
    // диска чанк отличается от отправленного лишь такими клетками, их мало против потерянной секции
    for (pos, packet) in &reloaded.packets {
        if *pos == home || seen[pos] == *packet {
            continue;
        }
        let changed = chunk_blocks(&seen[pos])
            .into_iter()
            .zip(chunk_blocks(packet))
            .filter(|(a, b)| a != b)
            .count();
        assert!(
            changed <= 1024,
            "чанк {pos:?} изменился после перезапуска: клеток {changed}"
        );
    }
    let built = &reloaded.packets[&home];
    assert_eq!(block_in_chunk(built, 10, base.1, 8), ids_.stone);
    assert_eq!(block_in_chunk(built, 10, above.1, 8), 0);
    drop(again);
    stopper.stop();
    running.join().unwrap().unwrap();
    std::fs::remove_dir_all(&world_dir).unwrap();
}

/// Случайные тики идут на сервере: грядка без воды становится землей, а саженец на ней деревом.
#[test]
fn random_ticks_run_on_the_server() {
    let data_dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../reference/vanilla-data");
    if !std::path::Path::new(data_dir).join("data").is_dir() {
        eprintln!("reference/vanilla-data не найден, тест пропущен");
        return;
    }
    let server = Server::bind(Config {
        address: "127.0.0.1:0".into(),
        data_dir: data_dir.into(),
        seed: Some(12345),
        view_distance: VIEW,
        simulation_distance: 2,
        // намного чаще ванильных трех, чтобы не ждать минуту
        random_tick_speed: Some(400),
        ..Config::default()
    })
    .unwrap();
    let address = server.address();
    let stopper = server.stopper();
    let running = std::thread::spawn(move || server.run());

    let mut bot = Bot::join(address, "Farmer");
    bot.expect(ids::play_cb::LOGIN);
    let mut world = new_world();
    play_until(&mut bot, &mut world, |w| {
        w.loaded.len() == visible((0, 0)).len()
    });
    let ids_ = ids_from_reports(data_dir);
    let home = world.center;
    let floor = free_above(&world.packets[&home], 8, 8);
    let spot = [
        f64::from(home.0 * 16) + 8.5,
        f64::from(floor),
        f64::from(home.1 * 16) + 8.5,
    ];
    move_to(&mut bot, spot);
    let free = free_above(&world.packets[&home], 10, 8);
    let bed = (home.0 * 16 + 10, free + 2, home.1 * 16 + 8);
    hold(&mut bot, ids_.farmland_item);
    click_top(&mut bot, bed, 1);
    play_until(&mut bot, &mut world, |w| {
        w.blocks.get(&bed) == Some(&ids_.dirt)
    });
    let trunk = (bed.0, bed.1 + 1, bed.2);
    hold(&mut bot, ids_.sapling_item);
    click_top(&mut bot, bed, 2);
    play_until(&mut bot, &mut world, |w| {
        w.blocks.get(&trunk) == Some(&ids_.log)
    });
    stopper.stop();
    running.join().unwrap().unwrap();
}

/// Щелчок по грани блока: 1 верхняя, 5 восточная.
fn click_face(bot: &mut Bot, (x, y, z): (i32, i32, i32), face: i32, sequence: i32) {
    let mut w = Writer::packet(ids::play_sb::USE_ITEM_ON);
    w.varint(0);
    w.position(x, y, z);
    w.varint(face);
    w.f32(if face == 5 { 1.0 } else { 0.5 });
    w.f32(if face == 1 { 1.0 } else { 0.5 });
    w.f32(0.5);
    w.bool(false);
    w.bool(false);
    w.varint(sequence);
    bot.send(w);
}

/// Состояние блока под точкой в присланном чанке; `min_y` это низ измерения.
fn block_at(world: &World, position: [f64; 3], min_y: i32) -> i32 {
    let [x, y, z] = position.map(|v| v.floor() as i32);
    let body = &world.packets[&(x >> 4, z >> 4)];
    let at = ((y - min_y) as usize) << 8 | ((z & 15) as usize) << 4 | (x & 15) as usize;
    chunk_blocks(body)[at]
}

/// Портал: рамка из обсидиана, огниво, переход в Нижний мир и обратно к той же рамке.
#[test]
fn portals_lead_to_the_nether_and_back() {
    let data_dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../reference/vanilla-data");
    if !std::path::Path::new(data_dir).join("data").is_dir() {
        eprintln!("reference/vanilla-data не найден, тест пропущен");
        return;
    }
    let world_dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("portal-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&world_dir);
    let server = Server::bind(Config {
        address: "127.0.0.1:0".into(),
        data_dir: data_dir.into(),
        world_dir: Some(world_dir.clone()),
        seed: Some(12345),
        view_distance: VIEW,
        random_tick_speed: Some(0),
        ..Config::default()
    })
    .unwrap();
    let address = server.address();
    let stopper = server.stopper();
    let running = std::thread::spawn(move || server.run());

    let mut bot = Bot::join(address, "Traveller");
    bot.expect(ids::play_cb::LOGIN);
    let mut world = new_world();
    play_until(&mut bot, &mut world, |w| {
        w.loaded.len() == visible((0, 0)).len()
    });
    let ids_ = ids_from_reports(data_dir);
    let report = std::path::Path::new(data_dir).join("reports");
    let read = |name: &str| -> serde_json::Value {
        serde_json::from_str(&std::fs::read_to_string(report.join(name)).unwrap()).unwrap()
    };
    let obsidian =
        read("registries.json")["minecraft:item"]["entries"]["minecraft:obsidian"]["protocol_id"]
            .as_i64()
            .unwrap() as i32;
    let portal: Vec<i32> = read("blocks.json")["minecraft:nether_portal"]["states"]
        .as_array()
        .unwrap()
        .iter()
        .map(|state| state["id"].as_i64().unwrap() as i32)
        .collect();

    // рамка стоит над землей: столбик, нижняя перекладина, стенки и верх
    let home = world.center;
    let chunk = world.packets[&home].clone();
    let bottom = (9..=12).map(|x| free_above(&chunk, x, 8)).max().unwrap() + 1;
    let (x, z) = (home.0 * 16 + 9, home.1 * 16 + 8);
    let front = [f64::from(x) + 2.0, f64::from(bottom), f64::from(z) + 2.5];
    move_to(&mut bot, front);
    let mut sequence = 0;
    let mut next = || {
        sequence += 1;
        sequence
    };
    for up in 0..5 {
        for across in 0..4 {
            dig(&mut bot, (x + across, bottom + up, z), next());
        }
    }
    hold(&mut bot, obsidian);
    for y in free_above(&chunk, 9, 8)..=bottom {
        click_face(&mut bot, (x, y - 1, z), 1, next());
    }
    for across in 0..3 {
        click_face(&mut bot, (x + across, bottom, z), 5, next());
    }
    for up in 0..4 {
        click_face(&mut bot, (x, bottom + up, z), 1, next());
        click_face(&mut bot, (x + 3, bottom + up, z), 1, next());
    }
    for across in 0..2 {
        click_face(&mut bot, (x + across, bottom + 4, z), 5, next());
    }
    hold(&mut bot, ids_.flint);
    click_face(&mut bot, (x + 1, bottom, z), 1, next());
    let inside: Vec<(i32, i32, i32)> = (1..4)
        .flat_map(|up| [(x + 1, bottom + up, z), (x + 2, bottom + up, z)])
        .collect();
    play_until(&mut bot, &mut world, |w| {
        inside
            .iter()
            .all(|p| w.blocks.get(p).is_some_and(|s| portal.contains(s)))
    });

    // шаг в портал переносит в Нижний мир, в новый портал
    let in_portal = [
        f64::from(x) + 2.0,
        f64::from(bottom + 1),
        f64::from(z) + 0.5,
    ];
    move_to(&mut bot, in_portal);
    let arrived = |name: &'static str| {
        move |w: &World| {
            w.dimension == name
                && w.loaded == visible(chunk_of(w.spawn))
                && w.center == chunk_of(w.spawn)
        }
    };
    play_until(&mut bot, &mut world, arrived("minecraft:the_nether"));
    let there = world.spawn;
    assert!((there[0] * 8.0 - in_portal[0]).abs() < 160.0, "{there:?}");
    assert!((there[2] * 8.0 - in_portal[2]).abs() < 160.0, "{there:?}");
    assert!(there[1] > 0.0 && there[1] < 128.0, "{there:?}");
    assert!(portal.contains(&block_at(&world, there, 0)), "{there:?}");

    // стоя в портале обратно не уйти: сначала из него выходят
    move_to(&mut bot, [there[0], there[1], there[2] + 2.0]);
    std::thread::sleep(Duration::from_secs(1));
    move_to(&mut bot, there);
    play_until(&mut bot, &mut world, arrived("minecraft:overworld"));
    let back = world.spawn;
    assert!(portal.contains(&block_at(&world, back, -64)), "{back:?}");
    assert!(
        inside.contains(&(
            back[0].floor() as i32,
            back[1].floor() as i32,
            back[2].floor() as i32
        )),
        "вернулись не в тот портал: {back:?}"
    );

    stopper.stop();
    running.join().unwrap().unwrap();
    let saved = |dimension: &str| {
        let dir = world_dir.join(format!("dimensions/minecraft/{dimension}/poi"));
        column_storage::load_points(&dir, column_storage::NETHER_PORTAL)
            .unwrap()
            .len()
    };
    assert_eq!((saved("overworld"), saved("the_nether")), (6, 6));
    std::fs::remove_dir_all(&world_dir).unwrap();
}

fn varlong(r: &mut Reader) -> i64 {
    let mut v = 0u64;
    for i in 0..10 {
        let b = r.u8().unwrap();
        v |= u64::from(b & 0x7F) << (7 * i);
        if b < 0x80 {
            break;
        }
    }
    v as i64
}

fn command(bot: &mut Bot, line: &str) {
    let mut w = Writer::packet(ids::play_sb::CHAT_COMMAND);
    w.string(line);
    bot.send(w);
}

/// Ждет строку чата с таким началом и забывает все прежние.
#[track_caller]
fn answer(bot: &mut Bot, world: &mut World, start: &str) -> String {
    play_until(bot, world, |w| w.chat.iter().any(|l| l.starts_with(start)));
    let found = world.chat.iter().find(|l| l.starts_with(start)).unwrap();
    let found = found.clone();
    world.chat.clear();
    found
}

#[test]
fn commands_run_from_chat_and_console() {
    let data_dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../reference/vanilla-data");
    if !std::path::Path::new(data_dir).join("data").is_dir() {
        eprintln!("reference/vanilla-data не найден, тест пропущен");
        return;
    }
    let server = Server::bind(Config {
        address: "127.0.0.1:0".into(),
        data_dir: data_dir.into(),
        seed: Some(12345),
        view_distance: VIEW,
        simulation_distance: 2,
        random_tick_speed: Some(0),
        ..Config::default()
    })
    .unwrap();
    let address = server.address();
    let console = server.console();
    let running = std::thread::spawn(move || server.run());

    let mut bot = Bot::join(address, "Admin");
    bot.expect(ids::play_cb::LOGIN);
    let mut world = new_world();
    play_until(&mut bot, &mut world, |w| {
        w.loaded.len() == visible((0, 0)).len() && !w.trees.is_empty()
    });
    // дерево без прав: help, list, me, msg, teammsg и подобные
    let plain = world.trees[0];
    command(&mut bot, "seed");
    answer(&mut bot, &mut world, "command.unknown.command");

    assert!(console.run("/op Admin"));
    answer(
        &mut bot,
        &mut world,
        "chat.type.admin(Server, commands.op.success(Admin))",
    );
    play_until(&mut bot, &mut world, |w| w.trees.len() == 2);
    assert!(world.trees[1] > plain);
    assert_eq!(world.statuses.last().map(|s| s.1), Some(28));

    command(&mut bot, "seed");
    let seed = answer(&mut bot, &mut world, "commands.seed.success");
    assert_eq!(seed, "commands.seed.success(chat.square_brackets(12345))");

    let was = world.spawn;
    command(&mut bot, "tp ~ ~3 ~");
    let moved = answer(&mut bot, &mut world, "commands.teleport.success");
    assert!(moved.starts_with("commands.teleport.success.location.single(Admin, "));
    play_until(&mut bot, &mut world, |w| w.spawn[1] == was[1] + 3.0);

    let ids_ = ids_from_reports(data_dir);
    let [x, y, z] = world.spawn.map(|v| v.floor() as i32);
    let block = (x, y + 3, z);
    command(&mut bot, "setblock ~ ~3 ~ stone");
    let said = answer(&mut bot, &mut world, "commands.setblock.success");
    assert_eq!(
        said,
        format!("commands.setblock.success({x}, {}, {z})", y + 3)
    );
    play_until(&mut bot, &mut world, |w| {
        w.blocks.get(&block) == Some(&ids_.stone)
    });
    command(&mut bot, "setblock ~ ~3 ~ stone");
    answer(&mut bot, &mut world, "commands.setblock.failed");

    command(&mut bot, "fill ~-1 ~5 ~-1 ~1 ~7 ~1 stone hollow");
    let said = answer(&mut bot, &mut world, "commands.fill.success");
    assert_eq!(said, "commands.fill.success(26)");
    command(&mut bot, "fill ~-1 ~5 ~-1 ~1 ~7 ~1 air replace stone");
    let said = answer(&mut bot, &mut world, "commands.fill.success");
    assert_eq!(said, "commands.fill.success(26)");
    command(&mut bot, "fill ~ ~ ~ ~40 ~40 ~40 stone");
    answer(&mut bot, &mut world, "commands.fill.toobig(32768, 68921)");
    command(&mut bot, "setblock ~ 1000 ~ stone");
    answer(&mut bot, &mut world, "argument.pos.outofworld");

    command(&mut bot, "time set noon");
    answer(&mut bot, &mut world, "commands.time.set.time_marker");
    play_until(&mut bot, &mut world, |w| {
        w.clocks.iter().any(|c| (6000..6100).contains(&c.1))
    });
    command(&mut bot, "time of the_end set 500");
    answer(&mut bot, &mut world, "commands.time.set.absolute");
    command(&mut bot, "weather rain");
    answer(&mut bot, &mut world, "commands.weather.set.rain");
    play_until(&mut bot, &mut world, |w| {
        w.game_events.iter().any(|&(e, v)| e == 7 && v > 0.0)
    });

    command(&mut bot, "say здравствуйте");
    answer(
        &mut bot,
        &mut world,
        "chat.type.announcement(Admin, здравствуйте)",
    );
    command(&mut bot, "msg @s тсс");
    answer(
        &mut bot,
        &mut world,
        "commands.message.display.incoming(Admin, тсс)",
    );
    command(&mut bot, "list");
    answer(&mut bot, &mut world, "commands.list.players(1, 20, Admin)");
    command(&mut bot, "setworldspawn ~ ~ ~ 450 100");
    let said = answer(&mut bot, &mut world, "commands.setworldspawn.success");
    assert!(
        said.ends_with(", 90.0, 90.0, minecraft:overworld)"),
        "{said}"
    );
    command(&mut bot, "help weather");
    answer(&mut bot, &mut world, "/weather clear [<duration>]");
    command(&mut bot, "tp Nobody");
    answer(&mut bot, &mut world, "argument.entity.notfound.entity");

    assert!(console.run("deop Admin"));
    play_until(&mut bot, &mut world, |w| w.trees.len() == 3);
    assert_eq!(world.trees[2], plain);
    assert_eq!(world.statuses.last().map(|s| s.1), Some(24));

    assert!(console.run("kick Admin пока"));
    loop {
        let (id, body) = bot.recv();
        if id == ids::play_cb::DISCONNECT {
            assert_eq!(component(&body), "пока");
            break;
        }
    }
    assert!(console.run("stop"));
    running.join().unwrap().unwrap();
}

/// Команда с ожиданием ответа.
#[track_caller]
fn done(bot: &mut Bot, world: &mut World, line: &str, reply: &str) {
    command(bot, line);
    answer(bot, world, reply);
}

/// Спрашивает `execute if`, пока условие не станет верным. Бот должен быть оператором.
fn comes_true(bot: &mut Bot, world: &mut World, condition: &str) {
    let mut last = Vec::new();
    for _ in 0..300 {
        world.chat.clear();
        command(bot, &format!("execute if {condition}"));
        play_until(bot, world, |w| {
            w.chat
                .iter()
                .any(|l| l.starts_with("commands.execute.conditional") || l.starts_with("argument."))
        });
        let passed = world
            .chat
            .iter()
            .any(|l| l.starts_with("commands.execute.conditional.pass"));
        last = std::mem::take(&mut world.chat);
        if passed {
            return;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    panic!("так и не стало верным: {condition}, ответ {last:?}");
}

/// `tellraw`, `title`, звуки, метки, точка возрождения, режим по умолчанию и сохранение.
#[test]
fn message_tag_and_setting_commands() {
    let Some(mut duel) = Duel::start() else {
        return;
    };
    let Duel {
        bot,
        world,
        foe,
        seen,
        console,
        ..
    } = &mut duel;
    assert!(console.run("op Striker"));
    answer(bot, world, "chat.type.admin");

    command(
        bot,
        r#"tellraw Victim {"text":"привет ","color":"gold","extra":[{"selector":"@s"}]}"#,
    );
    play_until(foe, seen, |w| w.chat.iter().any(|l| l == "привет Victim"));
    command(
        bot,
        r#"tellraw @a ["раз ",{translate:"key",with:["два",3]}]"#,
    );
    play_until(foe, seen, |w| {
        w.chat.iter().any(|l| l.starts_with("раз key(два"))
    });
    // чужой тип поля клиент не простил бы, такое не уходит вовсе
    command(bot, "tellraw Victim {text:5}");
    answer(bot, world, "argument.component.invalid");
    command(bot, r#"tellraw Victim {selector:"@q"}"#);
    answer(bot, world, "argument.component.invalid");

    let title = |bot: &mut Bot, world: &mut World, what: &str, reply: &str| {
        done(bot, world, &format!("title Victim {what}"), reply);
    };
    title(
        bot,
        world,
        "times 1s 2s 10",
        "commands.title.times.single(Victim)",
    );
    title(
        bot,
        world,
        "subtitle \"мелко\"",
        "commands.title.show.subtitle.single(Victim)",
    );
    title(
        bot,
        world,
        "title {text:\"крупно\"}",
        "commands.title.show.title.single(Victim)",
    );
    title(
        bot,
        world,
        "actionbar \"снизу\"",
        "commands.title.show.actionbar.single(Victim)",
    );
    title(bot, world, "clear", "commands.title.cleared.single(Victim)");
    title(bot, world, "reset", "commands.title.reset.single(Victim)");
    play_until(foe, seen, |w| w.shown.len() == 6);
    assert_eq!(
        seen.shown,
        [
            "times [20, 40, 10]",
            "subtitle мелко",
            "title крупно",
            "actionbar снизу",
            "clear false",
            "clear true",
        ]
    );

    seen.shown.clear();
    let sounds = seen.sounds.len();
    done(
        bot,
        world,
        "playsound entity.experience_orb.pickup master Victim",
        "commands.playsound.success.single(minecraft:entity.experience_orb.pickup, Victim)",
    );
    done(
        bot,
        world,
        "playsound column:nothing.here ambient Victim",
        "commands.playsound.success.single(column:nothing.here, Victim)",
    );
    play_until(foe, seen, |w| w.shown == ["sound column:nothing.here"]);
    assert!(seen.sounds[sounds..].iter().any(|&s| s >= 0));
    let far = "playsound entity.experience_orb.pickup master Victim ~1000 ~ ~";
    done(bot, world, far, "commands.playsound.failed");
    // с наименьшей громкостью звук слышен и издалека
    done(
        bot,
        world,
        &format!("{far} 1 1 0.5"),
        "commands.playsound.success.single",
    );
    seen.shown.clear();
    done(
        bot,
        world,
        "stopsound Victim master",
        "commands.stopsound.success.source.any(master)",
    );
    done(
        bot,
        world,
        "stopsound Victim * entity.experience_orb.pickup",
        "commands.stopsound.success.sourceless.sound(minecraft:entity.experience_orb.pickup)",
    );
    play_until(foe, seen, |w| w.shown.len() == 2);
    assert_eq!(
        seen.shown,
        [
            "stop Some(0) None",
            "stop None Some(\"minecraft:entity.experience_orb.pickup\")",
        ]
    );

    done(
        bot,
        world,
        "tag Victim add red",
        "commands.tag.add.success.single(red, Victim)",
    );
    done(bot, world, "tag Victim add red", "commands.tag.add.failed");
    done(
        bot,
        world,
        "tag @e[tag=red] list",
        "commands.tag.list.single.success(Victim, 1, red)",
    );
    done(
        bot,
        world,
        "tag @a[tag=!red] list",
        "commands.tag.list.single.empty(Striker)",
    );
    done(
        bot,
        world,
        "tag @a[tag=] add bare",
        "commands.tag.add.success.single(bare, Striker)",
    );
    command(bot, "summon pig ~ ~ ~");
    answer(bot, world, "commands.summon.success");
    done(
        bot,
        world,
        "tag @e[type=pig] add oink",
        "commands.tag.add.success.single(oink, ",
    );
    done(
        bot,
        world,
        "tag @e[tag=oink] list",
        "commands.tag.list.single.success(entity.minecraft.pig, 1, oink)",
    );
    done(
        bot,
        world,
        "tag Victim remove red",
        "commands.tag.remove.success.single(red, Victim)",
    );
    done(
        bot,
        world,
        "tag Victim remove red",
        "commands.tag.remove.failed",
    );

    command(bot, "spawnpoint Victim 3 70 -2 90 10");
    answer(
        bot,
        world,
        "commands.spawnpoint.success.single(3, 70, -2, 90.0, 10.0, minecraft:overworld, Victim)",
    );

    done(bot, world, "save-off", "commands.save.disabled");
    done(bot, world, "save-off", "commands.save.alreadyOff");
    done(bot, world, "save-on", "commands.save.enabled");
    done(bot, world, "save-on", "commands.save.alreadyOn");
    done(
        bot,
        world,
        "defaultgamemode adventure",
        "commands.defaultgamemode.success(gameMode.adventure)",
    );
    duel.finish();
}

#[test]
fn end_portals_lead_to_the_end_and_back() {
    let data_dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../reference/vanilla-data");
    if !std::path::Path::new(data_dir).join("data").is_dir() {
        eprintln!("reference/vanilla-data не найден, тест пропущен");
        return;
    }
    let server = Server::bind(Config {
        address: "127.0.0.1:0".into(),
        data_dir: data_dir.into(),
        seed: Some(12345),
        view_distance: VIEW,
        simulation_distance: 2,
        random_tick_speed: Some(0),
        ..Config::default()
    })
    .unwrap();
    let address = server.address();
    let stopper = server.stopper();
    let console = server.console();
    let running = std::thread::spawn(move || server.run());

    let mut bot = Bot::join(address, "Pilgrim");
    bot.expect(ids::play_cb::LOGIN);
    let mut world = new_world();
    play_until(&mut bot, &mut world, |w| {
        w.loaded.len() == visible((0, 0)).len()
    });
    assert!(console.run("op Pilgrim"));
    answer(&mut bot, &mut world, "chat.type.admin");
    let spawn = world.spawn;
    let ids_ = ids_from_reports(data_dir);
    let [x, y, z] = spawn.map(|v| v.floor() as i32);

    // кольцо рамок в трех шагах к востоку, в одной из рамок глаза еще нет
    let frame = |bot: &mut Bot, world: &mut World, dx: i32, dz: i32, facing: &str, eye: bool| {
        let line = format!(
            "setblock {} {y} {} end_portal_frame[facing={facing},eye={eye}]",
            x + dx,
            z + dz
        );
        done(bot, world, &line, "commands.setblock.success");
    };
    for step in -1..=1 {
        frame(&mut bot, &mut world, 3 + step, -2, "south", true);
        frame(&mut bot, &mut world, 3 + step, 2, "north", true);
        frame(&mut bot, &mut world, 5, step, "west", true);
        frame(&mut bot, &mut world, 1, step, "east", step != 0);
    }
    hold(&mut bot, ids_.ender_eye);
    click_top(&mut bot, (x + 1, y, z), 1);
    let middle = (x + 3, y, z);
    play_until(&mut bot, &mut world, |w| {
        w.blocks.contains_key(&middle) && w.events.iter().any(|e| e.0 == 1038)
    });
    let portal = world.blocks[&middle];
    for dx in 2..=4 {
        for dz in -1..=1 {
            assert_eq!(world.blocks[&(x + dx, y, z + dz)], portal, "{dx} {dz}");
        }
    }

    command(&mut bot, &format!("tp {} {y} {z}", x + 3));
    play_until(&mut bot, &mut world, |w| {
        w.dimension == "minecraft:the_end" && w.loaded.contains(&(6, 0))
    });
    assert_eq!(world.spawn, [100.5, 49.0, 0.5]);
    play_until(&mut bot, &mut world, |w| {
        w.events.iter().any(|e| e.0 == 1032)
    });
    // площадка под ногами: обсидиан и воздух над ним, высота Края начинается с нуля
    let column = chunk_blocks(&world.packets[&(6, 0)]);
    assert_ne!(column[48 << 8 | 4], 0);
    assert_eq!(column[49 << 8 | 4], 0);

    // на вершинах обсидиановых шипов стоят кристаллы с подставками
    let spike = column_worldgen::features::end::spikes_for_seed(12345)[0];
    command(
        &mut bot,
        &format!(
            "tp {} {} {}",
            spike.center_x,
            spike.height + 6,
            spike.center_z
        ),
    );
    let crystal = appeared(&mut bot, &mut world, "end_crystal");
    play_until(&mut bot, &mut world, |w| {
        w.data.get(&(crystal, 9)) == Some(&1)
    });
    command(&mut bot, "tp 100 49 0");
    play_until(&mut bot, &mut world, |w| w.loaded.contains(&(6, 0)));

    // из Края выход через титры, пока их не видели
    done(
        &mut bot,
        &mut world,
        "setblock 100 49 3 end_portal",
        "commands.setblock.success",
    );
    command(&mut bot, "tp 100 49 3");
    play_until(&mut bot, &mut world, |w| {
        w.game_events.iter().any(|&(event, _)| event == 4)
    });
    assert_eq!(world.dimension, "minecraft:the_end");
    let mut w = Writer::packet(ids::play_sb::CLIENT_COMMAND);
    w.varint(0);
    bot.send(w);
    play_until(&mut bot, &mut world, |w| {
        w.dimension == "minecraft:overworld" && !w.loaded.is_empty()
    });
    assert_eq!(world.spawn, spawn);

    // второй раз титров нет; задержка портала после прибытия должна выйти
    std::thread::sleep(Duration::from_secs(1));
    world.game_events.clear();
    command(&mut bot, &format!("tp {} {y} {z}", x + 3));
    play_until(&mut bot, &mut world, |w| {
        w.dimension == "minecraft:the_end" && w.loaded.contains(&(6, 0))
    });
    // портал за краем площадки остался с прошлого раза
    std::thread::sleep(Duration::from_secs(1));
    command(&mut bot, "tp 100 49 3");
    play_until(&mut bot, &mut world, |w| {
        w.dimension == "minecraft:overworld" && !w.loaded.is_empty()
    });
    assert_eq!(world.spawn, spawn);
    assert!(!world.game_events.iter().any(|&(event, _)| event == 4));

    drop(bot);
    stopper.stop();
    running.join().unwrap().unwrap();
}

/// Клик по слоту окна, без своих предположений о результате.
fn click_slot(bot: &mut Bot, world: &World, slot: i16, button: u8, input: i32) {
    let window = world.screen.expect("окно открыто").0;
    send_click(bot, (window, world.window_state), slot, button, input);
}

/// Щелчок по своему инвентарю (окно 0).
fn click_own(bot: &mut Bot, world: &World, slot: i16, button: u8, input: i32) {
    send_click(bot, (0, world.own_state), slot, button, input);
}

fn send_click(bot: &mut Bot, (window, state): (i32, i32), slot: i16, button: u8, input: i32) {
    let mut w = Writer::packet(ids::play_sb::CONTAINER_CLICK);
    w.varint(window);
    w.varint(state);
    w.i16(slot);
    w.u8(button);
    w.varint(input);
    w.varint(0);
    w.bool(false);
    bot.send(w);
}

fn close_screen(bot: &mut Bot, world: &mut World) {
    let mut w = Writer::packet(ids::play_sb::CONTAINER_CLOSE);
    w.varint(world.screen.take().expect("окно открыто").0);
    bot.send(w);
}

#[test]
fn wheel_picks_blocks_and_switcher_changes_mode() {
    let data_dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../reference/vanilla-data");
    if !std::path::Path::new(data_dir).join("data").is_dir() {
        eprintln!("reference/vanilla-data не найден, тест пропущен");
        return;
    }
    let server = Server::bind(Config {
        address: "127.0.0.1:0".into(),
        data_dir: data_dir.into(),
        seed: Some(12345),
        view_distance: VIEW,
        simulation_distance: 2,
        random_tick_speed: Some(0),
        ..Config::default()
    })
    .unwrap();
    let address = server.address();
    let stopper = server.stopper();
    let console = server.console();
    let running = std::thread::spawn(move || server.run());
    let ids_ = ids_from_reports(data_dir);

    let mut bot = Bot::join(address, "Picker");
    bot.expect(ids::play_cb::LOGIN);
    let mut world = new_world();
    play_until(&mut bot, &mut world, |w| {
        w.loaded.len() == visible((0, 0)).len()
    });
    assert!(console.run("op Picker"));
    answer(&mut bot, &mut world, "chat.type.admin");
    let [x, y, z] = world.spawn.map(|v| v.floor() as i32);
    let (dirt, stone) = ((x + 2, y, z), (x + 2, y, z - 1));
    let line = format!("setblock {} {y} {z} dirt", dirt.0);
    done(&mut bot, &mut world, &line, "commands.setblock.success");
    let line = format!("setblock {} {y} {} stone", stone.0, stone.2);
    done(&mut bot, &mut world, &line, "commands.setblock.success");

    let pick = |bot: &mut Bot, (x, y, z): (i32, i32, i32)| {
        let mut w = Writer::packet(ids::play_sb::PICK_ITEM_FROM_BLOCK);
        w.position(x, y, z);
        w.u8(0);
        bot.send(w);
    };
    put(&mut bot, 36, ids_.stone_item);
    // земли у игрока нет: в творческом она появляется в следующей пустой ячейке пояса
    pick(&mut bot, dirt);
    play_until(&mut bot, &mut world, |w| {
        w.held == Some(1) && w.inventory.get(37) == Some(&Some((ids_.dirt_item, 1)))
    });
    // камень уже в поясе: сервер только переключает на него
    pick(&mut bot, stone);
    play_until(&mut bot, &mut world, |w| w.held == Some(0));

    // переключатель F3+F4 работает как команда gamemode
    let switch = |bot: &mut Bot, mode: i32| {
        let mut w = Writer::packet(ids::play_sb::CHANGE_GAME_MODE);
        w.varint(mode);
        bot.send(w);
    };
    switch(&mut bot, 3);
    answer(&mut bot, &mut world, "commands.gamemode.success.self");
    assert!(world.game_events.contains(&(3, 3.0)));
    switch(&mut bot, 0);
    answer(&mut bot, &mut world, "commands.gamemode.success.self");

    // в выживании берется только то, что уже есть
    pick(&mut bot, dirt);
    play_until(&mut bot, &mut world, |w| w.held == Some(1));

    drop(bot);
    stopper.stop();
    running.join().unwrap().unwrap();
}

#[test]
fn dropped_items_go_through_hoppers_into_pots_and_jukeboxes() {
    let data_dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../reference/vanilla-data");
    if !std::path::Path::new(data_dir).join("data").is_dir() {
        eprintln!("reference/vanilla-data не найден, тест пропущен");
        return;
    }
    let server = Server::bind(Config {
        address: "127.0.0.1:0".into(),
        data_dir: data_dir.into(),
        seed: Some(12345),
        view_distance: VIEW,
        simulation_distance: 2,
        random_tick_speed: Some(0),
        ..Config::default()
    })
    .unwrap();
    let address = server.address();
    let stopper = server.stopper();
    let console = server.console();
    let running = std::thread::spawn(move || server.run());
    let report = |name: &str| -> serde_json::Value {
        let path = std::path::Path::new(data_dir).join("reports").join(name);
        serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
    };
    let blocks = report("blocks.json");
    let states_with = |block: &str, property: &str, value: &str| -> Vec<i32> {
        let states = blocks[block]["states"].as_array().unwrap();
        states
            .iter()
            .filter(|s| s["properties"][property] == value)
            .map(|s| s["id"].as_i64().unwrap() as i32)
            .collect()
    };
    let powered = states_with("minecraft:comparator", "powered", "true");
    let held = states_with("minecraft:hopper", "enabled", "false");
    let registries = report("registries.json");
    let item = |name: &str| {
        let entry = &registries["minecraft:item"]["entries"][name];
        entry["protocol_id"].as_i64().unwrap() as i32
    };

    let mut bot = Bot::join(address, "Sorter");
    bot.expect(ids::play_cb::LOGIN);
    let mut world = new_world();
    play_until(&mut bot, &mut world, |w| {
        w.loaded.len() == visible((0, 0)).len()
    });
    assert!(console.run("op Sorter"));
    answer(&mut bot, &mut world, "chat.type.admin");
    let [x, y, z] = world.spawn.map(|v| v.floor() as i32);
    let set = |bot: &mut Bot, world: &mut World, (x, y, z): (i32, i32, i32), block: &str| {
        let line = format!("setblock {x} {y} {z} {block}");
        done(bot, world, &line, "commands.setblock.success");
        world.chat.clear();
    };
    // ваза с компаратором сбоку и проигрыватель поодаль, над каждым воронка
    let pot = (x + 2, y + 1, z);
    let comparator = (pot.0 + 1, pot.1, pot.2);
    let jukebox = (pot.0, pot.1, pot.2 + 3);
    // у точки появления растет дерево: листва над воронкой не дала бы ей подобрать брошенное
    let clear = format!(
        "fill {} {} {} {} {} {} air",
        pot.0 - 1,
        pot.1,
        pot.2 - 1,
        comparator.0 + 1,
        pot.1 + 5,
        jukebox.2 + 1
    );
    done(&mut bot, &mut world, &clear, "commands.fill.success");
    world.chat.clear();
    set(&mut bot, &mut world, pot, "decorated_pot");
    set(
        &mut bot,
        &mut world,
        (pot.0, pot.1 + 1, pot.2),
        "hopper[facing=down]",
    );
    set(
        &mut bot,
        &mut world,
        (comparator.0, comparator.1 - 1, comparator.2),
        "stone",
    );
    set(&mut bot, &mut world, comparator, "comparator[facing=west]");
    set(&mut bot, &mut world, jukebox, "jukebox");
    set(
        &mut bot,
        &mut world,
        (jukebox.0, jukebox.1 + 1, jukebox.2),
        "hopper[facing=down]",
    );

    // бросает предмет из руки в воронку под ногами
    let throw_in = |bot: &mut Bot, (x, y, z): (i32, i32, i32), item: i32| {
        put(bot, 36, item);
        move_to(
            bot,
            [f64::from(x) + 0.5, f64::from(y) + 3.0, f64::from(z) + 0.5],
        );
        let mut w = Writer::packet(ids::play_sb::MOVE_PLAYER_ROT);
        w.f32(0.0);
        w.f32(90.0);
        w.u8(0);
        bot.send(w);
        let mut w = Writer::packet(ids::play_sb::PLAYER_ACTION);
        w.varint(4);
        w.position(0, 0, 0);
        w.u8(0);
        w.varint(0);
        bot.send(w);
    };
    throw_in(&mut bot, pot, item("minecraft:stone"));
    play_until(&mut bot, &mut world, |w| {
        w.blocks
            .get(&comparator)
            .is_some_and(|s| powered.contains(s))
    });
    // пластинка заиграла, и сигнал проигрывателя выключил воронку
    let above = (jukebox.0, jukebox.1 + 1, jukebox.2);
    throw_in(&mut bot, jukebox, item("minecraft:music_disc_13"));
    play_until(&mut bot, &mut world, |w| {
        w.blocks.get(&above).is_some_and(|s| held.contains(s))
    });

    drop(bot);
    stopper.stop();
    running.join().unwrap().unwrap();
}

#[test]
fn containers_keep_items_and_show_them_to_everyone() {
    let data_dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../reference/vanilla-data");
    if !std::path::Path::new(data_dir).join("data").is_dir() {
        eprintln!("reference/vanilla-data не найден, тест пропущен");
        return;
    }
    let dir = std::env::temp_dir().join(format!("column-chest-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let config = || Config {
        address: "127.0.0.1:0".into(),
        data_dir: data_dir.into(),
        world_dir: Some(dir.clone()),
        seed: Some(12345),
        view_distance: VIEW,
        simulation_distance: 2,
        random_tick_speed: Some(0),
        // Keeper тут оператор, а Friend открывает его сундук у точки появления
        spawn_protection: 0,
        ..Config::default()
    };
    let registry = |name: &str, entry: &str| {
        let report = std::fs::read_to_string(format!("{data_dir}/reports/registries.json"));
        let report: serde_json::Value = serde_json::from_str(&report.unwrap()).unwrap();
        report[name]["entries"][entry]["protocol_id"]
            .as_i64()
            .unwrap() as i32
    };
    let ids_ = ids_from_reports(data_dir);
    let generic = registry("minecraft:menu", "minecraft:generic_9x3");
    let double = registry("minecraft:menu", "minecraft:generic_9x6");
    let open = registry("minecraft:sound_event", "minecraft:block.chest.open");
    let close = registry("minecraft:sound_event", "minecraft:block.chest.close");

    let server = Server::bind(config()).unwrap();
    let address = server.address();
    let stopper = server.stopper();
    let console = server.console();
    let running = std::thread::spawn(move || server.run());

    let join = |name: &str| {
        let mut bot = Bot::join(address, name);
        bot.expect(ids::play_cb::LOGIN);
        let mut world = new_world();
        play_until(&mut bot, &mut world, |w| {
            w.loaded.len() == visible((0, 0)).len()
        });
        (bot, world)
    };
    let (mut bot, mut world) = join("Keeper");
    assert!(console.run("op Keeper"));
    answer(&mut bot, &mut world, "chat.type.admin");
    let [x, y, z] = world.spawn.map(|v| v.floor() as i32);
    let chest = (x + 2, y, z);
    let line = format!("setblock {} {y} {z} chest[facing=west]", x + 2);
    done(&mut bot, &mut world, &line, "commands.setblock.success");

    // камень в первой ячейке пояса, щелчок по сундуку открывает его
    put(&mut bot, 36, ids_.stone_item);
    click_top(&mut bot, chest, 1);
    play_until(&mut bot, &mut world, |w| w.window.len() == 63);
    assert_eq!(world.screen.unwrap().1, generic);
    assert_eq!(world.window[54], Some((ids_.stone_item, 1)));
    play_until(&mut bot, &mut world, |w| {
        w.sounds.contains(&open) && w.block_events.contains(&(chest, 1, 1))
    });

    let (mut friend, mut other) = join("Friend");
    click_top(&mut friend, chest, 1);
    play_until(&mut friend, &mut other, |w| w.window.len() == 63);
    play_until(&mut bot, &mut world, |w| {
        w.block_events.contains(&(chest, 1, 2))
    });

    // перенос с шифтом: камень в сундуке видят оба
    click_slot(&mut bot, &world, 54, 0, 1);
    play_until(&mut bot, &mut world, |w| {
        w.window[0] == Some((ids_.stone_item, 1)) && w.window[54].is_none()
    });
    play_until(&mut friend, &mut other, |w| {
        w.window[0] == Some((ids_.stone_item, 1))
    });
    // второй берет его в руку и кладет в соседний слот
    click_slot(&mut friend, &other, 0, 0, 0);
    play_until(&mut friend, &mut other, |w| {
        w.cursor == Some((ids_.stone_item, 1)) && w.window[0].is_none()
    });
    play_until(&mut bot, &mut world, |w| w.window[0].is_none());
    click_slot(&mut friend, &other, 4, 0, 0);
    play_until(&mut bot, &mut world, |w| {
        w.window[4] == Some((ids_.stone_item, 1))
    });
    close_screen(&mut friend, &mut other);
    close_screen(&mut bot, &mut world);
    play_until(&mut bot, &mut world, |w| {
        w.sounds.contains(&close) && w.block_events.contains(&(chest, 1, 0))
    });
    drop(friend);

    // сосед делает сундук большим: правая половина идет первой
    let right = (x + 2, y, z - 1);
    let line = format!(
        "setblock {} {y} {} chest[facing=west,type=right]",
        x + 2,
        z - 1
    );
    done(&mut bot, &mut world, &line, "commands.setblock.success");
    click_top(&mut bot, chest, 2);
    play_until(&mut bot, &mut world, |w| w.window.len() == 90);
    assert_eq!(world.screen.unwrap().1, double);
    assert_eq!(world.window[31], Some((ids_.stone_item, 1)));
    // камень переезжает в правую половину, левую ломают, окно закрывается
    click_slot(&mut bot, &world, 31, 0, 0);
    play_until(&mut bot, &mut world, |w| w.cursor.is_some());
    click_slot(&mut bot, &world, 0, 0, 0);
    // курсор клиент предсказывает сам: сервер шлет только слот
    play_until(&mut bot, &mut world, |w| w.window[0].is_some());
    let line = format!("setblock {} {y} {z} stone", x + 2);
    command(&mut bot, &line);
    play_until(&mut bot, &mut world, |w| !w.closed.is_empty());

    drop(bot);
    stopper.stop();
    running.join().unwrap().unwrap();

    // мир сохранен: в уцелевшей половине после перезапуска лежит то же
    let server = Server::bind(config()).unwrap();
    let address = server.address();
    let stopper = server.stopper();
    let running = std::thread::spawn(move || server.run());
    let mut bot = Bot::join(address, "Keeper");
    bot.expect(ids::play_cb::LOGIN);
    let mut world = new_world();
    play_until(&mut bot, &mut world, |w| {
        w.loaded.len() == visible((0, 0)).len()
    });
    click_top(&mut bot, right, 1);
    play_until(&mut bot, &mut world, |w| w.window.len() == 63);
    assert_eq!(world.window[0], Some((ids_.stone_item, 1)));
    drop(bot);
    stopper.stop();
    running.join().unwrap().unwrap();

    // сундуку постройки достается таблица добычи, как при генерации
    let (table, seed, expected) = plain_loot_case();
    give_loot(data_dir, &dir, right, &table, seed);
    let server = Server::bind(config()).unwrap();
    let address = server.address();
    let stopper = server.stopper();
    let running = std::thread::spawn(move || server.run());
    let mut bot = Bot::join(address, "Keeper");
    bot.expect(ids::play_cb::LOGIN);
    let mut world = new_world();
    play_until(&mut bot, &mut world, |w| {
        w.loaded.len() == visible((0, 0)).len()
    });
    click_top(&mut bot, right, 1);
    play_until(&mut bot, &mut world, |w| w.window.len() == 63);
    let registry = |name: &str| registry("minecraft:item", name);
    for (slot, shown) in world.window[..27].iter().enumerate() {
        let want = expected.iter().find(|e| e.0 == slot);
        let want = want.map(|(_, item, count)| (registry(item), *count));
        assert_eq!(*shown, want, "слот {slot}");
    }
    drop(bot);
    stopper.stop();
    running.join().unwrap().unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
}

/// Случай эталона добычи без компонентов и занятых слотов: таблица, зерно и что где лежит.
fn plain_loot_case() -> (String, i64, Vec<(usize, String, i32)>) {
    let golden = include_str!("golden/loot.txt");
    for line in golden.lines() {
        let parts: Vec<&str> = line.split(' ').collect();
        if parts[2] != "27" || parts[3] != "-" || parts.len() < 8 {
            continue;
        }
        let stacks: Vec<Vec<&str>> = parts[4..].iter().map(|p| p.split(':').collect()).collect();
        if stacks.iter().any(|s| s[4] != "0000") {
            continue;
        }
        let expected = stacks
            .iter()
            .map(|s| {
                let name = format!("{}:{}", s[1], s[2]);
                (s[0].parse().unwrap(), name, s[3].parse().unwrap())
            })
            .collect();
        return (parts[0].to_string(), parts[1].parse().unwrap(), expected);
    }
    panic!("в эталоне нет подходящего случая");
}

/// Записывает в сохраненный чанк таблицу добычи для сундука.
fn give_loot(
    data_dir: &str,
    world: &std::path::Path,
    pos: (i32, i32, i32),
    table: &str,
    seed: i64,
) {
    use column_worldgen::dimension::Dimension;
    use column_worldgen::service::ChunkStore;
    let data = column_worldgen::data::DataDir::new(data_dir);
    let blocks = column_worldgen::features::level::BlockData::load(&data).unwrap();
    let format = column_storage::ChunkFormat::new(
        std::sync::Arc::new(blocks),
        &data,
        &Dimension::OVERWORLD,
        every_biome(data_dir),
    )
    .unwrap();
    let dir = column_storage::WorldDir::open(world).unwrap();
    let region = dir.region_dir(&Dimension::OVERWORLD);
    let store = column_storage::WorldStore::new(region, format).unwrap();
    let mut chunk = store.load((pos.0 >> 4, pos.2 >> 4)).expect("чанк сохранен");
    // сундук снова пуст, как только что построенный
    chunk.chunk.block_entity_nbt.remove(&pos);
    chunk.chunk.loot.insert(pos, (table.to_string(), seed));
    store.save(chunk);
    assert_eq!(store.close(), 0);
}

/// Имена всех биомов без пространства: формат чанков держит их всю программу.
fn every_biome(data_dir: &str) -> Vec<&'static str> {
    let dir = format!("{data_dir}/data/minecraft/worldgen/biome");
    std::fs::read_dir(dir)
        .unwrap()
        .map(|e| {
            let name = e.unwrap().file_name().into_string().unwrap();
            &*name.trim_end_matches(".json").to_string().leak()
        })
        .collect()
}

/// Выброс из руки: вся стопка или одна вещь.
fn throw(bot: &mut Bot, all: bool) {
    let mut w = Writer::packet(ids::play_sb::PLAYER_ACTION);
    w.varint(if all { 3 } else { 4 });
    w.position(0, 0, 0);
    w.u8(0);
    w.varint(0);
    bot.send(w);
}

#[test]
fn thrown_and_spilled_items_lie_on_the_ground_until_picked_up() {
    let data_dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../reference/vanilla-data");
    if !std::path::Path::new(data_dir).join("data").is_dir() {
        eprintln!("reference/vanilla-data не найден, тест пропущен");
        return;
    }
    let server = Server::bind(Config {
        address: "127.0.0.1:0".into(),
        data_dir: data_dir.into(),
        seed: Some(12345),
        view_distance: VIEW,
        simulation_distance: 2,
        random_tick_speed: Some(0),
        ..Config::default()
    })
    .unwrap();
    let address = server.address();
    let stopper = server.stopper();
    let console = server.console();
    let running = std::thread::spawn(move || server.run());

    let mut bot = Bot::join(address, "Thrower");
    bot.expect(ids::play_cb::LOGIN);
    let mut world = new_world();
    play_until(&mut bot, &mut world, |w| {
        w.loaded.len() == visible((0, 0)).len()
    });
    assert!(console.run("op Thrower"));
    answer(&mut bot, &mut world, "chat.type.admin");
    let stone = ids_from_reports(data_dir).stone_item;
    let [x, y, z] = world.spawn.map(|v| v.floor() as i32);
    // ровный пол и пустота над ним
    let floor = format!(
        "fill {} {} {} {} {} {} stone",
        x - 3,
        y - 1,
        z - 3,
        x + 3,
        y - 1,
        z + 3
    );
    done(&mut bot, &mut world, &floor, "commands.fill.success");
    let air = format!(
        "fill {} {y} {} {} {} {} air",
        x - 3,
        z - 3,
        x + 3,
        y + 3,
        z + 3
    );
    command(&mut bot, &air);
    move_to(
        &mut bot,
        [f64::from(x) + 0.5, f64::from(y), f64::from(z) + 0.5],
    );
    // взгляд в пол: выброшенное падает под ноги
    let mut w = Writer::packet(ids::play_sb::MOVE_PLAYER_ROT);
    w.f32(0.0);
    w.f32(90.0);
    w.u8(0);
    bot.send(w);

    // две вещи по одной сливаются в стопку и через две секунды возвращаются в руку
    let mut pile = Writer::packet(ids::play_sb::SET_CREATIVE_MODE_SLOT);
    pile.i16(36);
    pile.varint(2);
    pile.varint(stone);
    pile.varint(0);
    pile.varint(0);
    bot.send(pile);
    let thrown = Instant::now();
    throw(&mut bot, false);
    throw(&mut bot, false);
    play_until(&mut bot, &mut world, |w| {
        w.items.len() == 1 && w.items.values().all(|&s| s == (stone, 2))
    });
    play_until(&mut bot, &mut world, |w| !w.taken.is_empty());
    assert!(
        thrown.elapsed() >= Duration::from_millis(1800),
        "подобрано сразу"
    );
    assert_eq!(world.taken[0].1, 2);
    play_until(&mut bot, &mut world, |w| {
        w.items.is_empty() && w.inventory.get(36) == Some(&Some((stone, 2)))
    });

    // содержимое сломанного сундука высыпается
    let chest = (x + 2, y, z);
    let place = format!("setblock {} {y} {z} chest", x + 2);
    done(&mut bot, &mut world, &place, "commands.setblock.success");
    click_top(&mut bot, chest, 1);
    play_until(&mut bot, &mut world, |w| w.window.len() == 63);
    click_slot(&mut bot, &world, 54, 0, 1);
    play_until(&mut bot, &mut world, |w| w.window[0] == Some((stone, 2)));
    close_screen(&mut bot, &mut world);
    dig(&mut bot, chest, 2);
    play_until(&mut bot, &mut world, |w| {
        w.items.values().any(|&s| s == (stone, 2))
    });
    let spilled = *world.items.keys().next().unwrap();
    let at = world.entities[&spilled];
    assert!((at[0] - f64::from(x + 2) - 0.5).abs() < 2.0, "{at:?}");

    // стопка из окна, выброшенная щелчком мимо него, тоже падает в мир
    let place = format!("setblock {} {y} {z} chest", x - 2);
    done(&mut bot, &mut world, &place, "commands.setblock.success");
    let mut pile = Writer::packet(ids::play_sb::SET_CREATIVE_MODE_SLOT);
    pile.i16(36);
    pile.varint(3);
    pile.varint(stone);
    pile.varint(0);
    pile.varint(0);
    bot.send(pile);
    click_top(&mut bot, (x - 2, y, z), 3);
    play_until(&mut bot, &mut world, |w| {
        w.window.len() == 63 && w.window[54] == Some((stone, 3))
    });
    click_slot(&mut bot, &world, 54, 0, 0);
    click_slot(&mut bot, &world, -999, 0, 0);
    play_until(&mut bot, &mut world, |w| {
        w.items.values().any(|&s| s == (stone, 3))
    });
    close_screen(&mut bot, &mut world);

    // песок, упавший на факел, остается предметом
    let report = std::fs::read_to_string(format!("{data_dir}/reports/registries.json"));
    let report: serde_json::Value = serde_json::from_str(&report.unwrap()).unwrap();
    let item = |name: &str| {
        let entry = &report["minecraft:item"]["entries"][name]["protocol_id"];
        entry.as_i64().unwrap() as i32
    };
    let (sand, torch, cobblestone) = (
        item("minecraft:sand"),
        item("minecraft:torch"),
        item("minecraft:cobblestone"),
    );
    let place = format!("setblock {x} {y} {} torch", z + 2);
    done(&mut bot, &mut world, &place, "commands.setblock.success");
    command(&mut bot, &format!("setblock {x} {} {} sand", y + 2, z + 2));
    play_until(&mut bot, &mut world, |w| {
        w.items.values().any(|&s| s == (sand, 1))
    });

    // факел без опоры осыпается сам, а камень под ним в творческом ничего не оставляет
    let place = format!("setblock {} {y} {} torch", x - 2, z + 2);
    done(&mut bot, &mut world, &place, "commands.setblock.success");
    dig(&mut bot, (x - 2, y - 1, z + 2), 4);
    play_until(&mut bot, &mut world, |w| {
        w.items.values().any(|&s| s == (torch, 1))
    });
    assert!(!world.items.values().any(|s| s.0 == cobblestone));

    // разрушенный командой камень оставляет булыжник
    let destroy = format!("setblock {} {} {} air destroy", x + 2, y - 1, z + 2);
    done(&mut bot, &mut world, &destroy, "commands.setblock.success");
    play_until(&mut bot, &mut world, |w| {
        w.items.values().any(|&s| s == (cobblestone, 1))
    });

    drop(bot);
    stopper.stop();
    running.join().unwrap().unwrap();
}

/// Переставляет бота и говорит, что он стоит на земле: в воздухе копают впятеро дольше.
fn stand_at(bot: &mut Bot, position: [f64; 3]) {
    let mut w = Writer::packet(ids::play_sb::MOVE_PLAYER_POS);
    for v in position {
        w.f64(v);
    }
    w.u8(1);
    bot.send(w);
}

/// Действие копания: 0 начал, 1 бросил, 2 закончил.
fn mine(bot: &mut Bot, action: i32, (x, y, z): (i32, i32, i32), sequence: i32) {
    let mut w = Writer::packet(ids::play_sb::PLAYER_ACTION);
    w.varint(action);
    w.position(x, y, z);
    w.u8(1);
    w.varint(sequence);
    bot.send(w);
}

fn creative_slot(bot: &mut Bot, slot: i16, item: i32, count: i32) {
    let mut w = Writer::packet(ids::play_sb::SET_CREATIVE_MODE_SLOT);
    w.i16(slot);
    w.varint(count);
    w.varint(item);
    w.varint(0);
    w.varint(0);
    bot.send(w);
}

/// Предмет из творческого набора с компонентами: номер типа и данные.
fn creative_made(bot: &mut Bot, slot: i16, item: i32, count: i32, components: &[(i32, &[u8])]) {
    let mut w = Writer::packet(ids::play_sb::SET_CREATIVE_MODE_SLOT);
    w.i16(slot);
    w.varint(count);
    w.varint(item);
    w.varint(components.len() as i32);
    w.varint(0);
    for &(kind, data) in components {
        w.varint(kind);
        w.varint(data.len() as i32);
        w.bytes(data);
    }
    bot.send(w);
}

fn hold_slot(bot: &mut Bot, slot: i16) {
    let mut w = Writer::packet(ids::play_sb::SET_CARRIED_ITEM);
    w.i16(slot);
    bot.send(w);
}

/// Ждет предмет на земле, подходит к нему и подбирает. Возвращает, когда он появился.
fn fetch(bot: &mut Bot, world: &mut World, item: i32) -> Instant {
    play_until(bot, world, |w| w.items.values().any(|&s| s == (item, 1)));
    let appeared = Instant::now();
    let (&id, _) = world.items.iter().find(|i| *i.1 == (item, 1)).unwrap();
    move_to(bot, world.entities[&id]);
    play_until(bot, world, |w| {
        w.inventory.iter().flatten().any(|&s| s == (item, 1))
    });
    appeared
}

#[test]
fn survival_players_mine_with_tools_and_spend_what_they_place() {
    let data_dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../reference/vanilla-data");
    if !std::path::Path::new(data_dir).join("data").is_dir() {
        eprintln!("reference/vanilla-data не найден, тест пропущен");
        return;
    }
    let server = Server::bind(Config {
        address: "127.0.0.1:0".into(),
        data_dir: data_dir.into(),
        seed: Some(12345),
        view_distance: VIEW,
        simulation_distance: 2,
        random_tick_speed: Some(0),
        ..Config::default()
    })
    .unwrap();
    let address = server.address();
    let stopper = server.stopper();
    let console = server.console();
    let running = std::thread::spawn(move || server.run());

    let mut bot = Bot::join(address, "Miner");
    bot.expect(ids::play_cb::LOGIN);
    let mut world = new_world();
    play_until(&mut bot, &mut world, |w| {
        w.loaded.len() == visible((0, 0)).len()
    });
    assert!(console.run("op Miner"));
    answer(&mut bot, &mut world, "chat.type.admin");
    let report = std::fs::read_to_string(format!("{data_dir}/reports/registries.json"));
    let report: serde_json::Value = serde_json::from_str(&report.unwrap()).unwrap();
    let item = |name: &str| {
        let entry = &report["minecraft:item"]["entries"][name]["protocol_id"];
        entry.as_i64().unwrap() as i32
    };
    let (pickaxe, stone, cobblestone, dirt, torch) = (
        item("minecraft:diamond_pickaxe"),
        item("minecraft:stone"),
        item("minecraft:cobblestone"),
        item("minecraft:dirt"),
        item("minecraft:torch"),
    );
    let [x, y, z] = world.spawn.map(|v| v.floor() as i32);
    let floor = format!(
        "fill {} {} {} {} {} {} stone",
        x - 3,
        y - 1,
        z - 3,
        x + 3,
        y - 1,
        z + 3
    );
    done(&mut bot, &mut world, &floor, "commands.fill.success");
    let air = format!(
        "fill {} {y} {} {} {} {} air",
        x - 3,
        z - 3,
        x + 3,
        y + 3,
        z + 3
    );
    command(&mut bot, &air);
    let home = [f64::from(x) + 0.5, f64::from(y), f64::from(z) + 0.5];
    stand_at(&mut bot, home);
    creative_slot(&mut bot, 36, pickaxe, 1);
    creative_slot(&mut bot, 37, stone, 5);
    done(
        &mut bot,
        &mut world,
        "gamemode survival",
        "commands.gamemode.success.self",
    );
    play_until(&mut bot, &mut world, |w| w.game_events.contains(&(3, 0.0)));
    // предметы из ниоткуда в выживании не берутся
    creative_slot(&mut bot, 38, stone, 64);
    // второй игрок в стороне видит трещины, а подбирать ему оттуда нечего
    let mut watcher = Bot::join(address, "Watcher");
    watcher.expect(ids::play_cb::LOGIN);
    let mut seen = new_world();
    play_until(&mut watcher, &mut seen, |w| {
        w.loaded.len() == visible((0, 0)).len()
    });
    move_to(
        &mut watcher,
        [f64::from(x) + 0.5, f64::from(y) + 10.0, f64::from(z) + 0.5],
    );

    // камень киркой ломается за несколько тиков и отдает булыжник
    let ore = (x + 1, y, z);
    let place = format!("setblock {} {y} {z} stone", x + 1);
    done(&mut bot, &mut world, &place, "commands.setblock.success");
    mine(&mut bot, 0, ore, 1);
    std::thread::sleep(Duration::from_millis(500));
    mine(&mut bot, 2, ore, 2);
    fetch(&mut bot, &mut world, cobblestone);
    stand_at(&mut bot, home);
    assert_eq!(world.blocks[&ore], 0);
    assert_eq!(world.inventory[36], Some((pickaxe, 1)));
    assert_eq!(world.worn[36], 1);
    assert_eq!(world.inventory[38], Some((cobblestone, 1)));
    play_until(&mut watcher, &mut seen, |w| w.cracks.contains(&(ore, 255)));
    assert!(
        seen.cracks
            .iter()
            .any(|&(pos, stage)| pos == ore && stage < 10)
    );
    assert!(world.cracks.is_empty());

    // поставленный блок уходит из стопки
    hold_slot(&mut bot, 1);
    click_top(&mut bot, (x + 2, y - 1, z), 3);
    play_until(&mut bot, &mut world, |w| {
        w.inventory.get(37) == Some(&Some((stone, 4)))
    });

    // клиент мог закончить раньше: сервер доламывает блок сам, но не сразу
    hold_slot(&mut bot, 3);
    let soil = (x - 1, y, z);
    let place = format!("setblock {} {y} {z} dirt", x - 1);
    done(&mut bot, &mut world, &place, "commands.setblock.success");
    let started = Instant::now();
    mine(&mut bot, 0, soil, 4);
    mine(&mut bot, 2, soil, 5);
    let broken = fetch(&mut bot, &mut world, dirt);
    assert!(
        broken - started >= Duration::from_millis(600),
        "сломано сразу"
    );
    stand_at(&mut bot, home);

    // факел ломается мгновенно и инструмент не тратит
    hold_slot(&mut bot, 0);
    let place = format!("setblock {x} {y} {} torch", z - 1);
    done(&mut bot, &mut world, &place, "commands.setblock.success");
    mine(&mut bot, 0, (x, y, z - 1), 6);
    fetch(&mut bot, &mut world, torch);
    assert_eq!(world.worn[36], 1);

    drop((bot, watcher));
    stopper.stop();
    running.join().unwrap().unwrap();
}

#[test]
fn players_get_hurt_eat_die_and_come_back() {
    let data_dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../reference/vanilla-data");
    if !std::path::Path::new(data_dir).join("data").is_dir() {
        eprintln!("reference/vanilla-data не найден, тест пропущен");
        return;
    }
    let server = Server::bind(Config {
        address: "127.0.0.1:0".into(),
        data_dir: data_dir.into(),
        seed: Some(12345),
        view_distance: VIEW,
        simulation_distance: 2,
        random_tick_speed: Some(0),
        ..Config::default()
    })
    .unwrap();
    let address = server.address();
    let stopper = server.stopper();
    let console = server.console();
    let running = std::thread::spawn(move || server.run());

    let mut bot = Bot::join(address, "Faller");
    bot.expect(ids::play_cb::LOGIN);
    let mut world = new_world();
    play_until(&mut bot, &mut world, |w| {
        w.loaded.len() == visible((0, 0)).len()
    });
    bot.send(Writer::packet(ids::play_sb::PLAYER_LOADED));
    assert!(console.run("op Faller"));
    answer(&mut bot, &mut world, "chat.type.admin");
    let report = std::fs::read_to_string(format!("{data_dir}/reports/registries.json"));
    let report: serde_json::Value = serde_json::from_str(&report.unwrap()).unwrap();
    let bread = &report["minecraft:item"]["entries"]["minecraft:bread"]["protocol_id"];
    let bread = bread.as_i64().unwrap() as i32;
    let [x, y, z] = world.spawn.map(|v| v.floor() as i32);
    let home = [f64::from(x) + 0.5, f64::from(y), f64::from(z) + 0.5];
    let floor = format!(
        "fill {} {} {} {} {} {} stone",
        x - 3,
        y - 1,
        z - 3,
        x + 3,
        y - 1,
        z + 3
    );
    done(&mut bot, &mut world, &floor, "commands.fill.success");
    let air = format!(
        "fill {} {y} {} {} {} {} air",
        x - 3,
        z - 3,
        x + 3,
        y + 3,
        z + 3
    );
    command(&mut bot, &air);
    stand_at(&mut bot, home);
    creative_slot(&mut bot, 36, bread, 2);
    done(
        &mut bot,
        &mut world,
        "gamemode survival",
        "commands.gamemode.success.self",
    );
    play_until(&mut bot, &mut world, |w| w.health == 20.0 && w.food == 20);

    // падение с восьми блоков отнимает пять единиц здоровья
    move_to(&mut bot, [home[0], home[1] + 8.0, home[2]]);
    stand_at(&mut bot, home);
    play_until(&mut bot, &mut world, |w| w.health == 15.0);
    assert!(!world.damaged.is_empty());

    // лечение тратит сытость, после чего хлеб можно есть
    play_until(&mut bot, &mut world, |w| w.food < 20);
    let hungry = world.food;
    let mut w = Writer::packet(ids::play_sb::USE_ITEM);
    w.varint(0);
    w.varint(1);
    w.f32(0.0);
    w.f32(0.0);
    bot.send(w);
    play_until(&mut bot, &mut world, |w| {
        w.food > hungry && w.inventory.get(36) == Some(&Some((bread, 1)))
    });

    // камень на уровне глаз душит
    let kinds = std::fs::read_dir(format!("{data_dir}/data/minecraft/damage_type")).unwrap();
    let mut kinds: Vec<String> = kinds
        .map(|e| {
            e.unwrap()
                .path()
                .file_stem()
                .unwrap()
                .to_string_lossy()
                .into()
        })
        .collect();
    kinds.sort();
    let in_wall = kinds.iter().position(|k| k == "in_wall").unwrap() as i32;
    command(&mut bot, &format!("setblock {x} {} {z} stone", y + 1));
    play_until(&mut bot, &mut world, |w| {
        w.damaged.iter().any(|&(_, kind)| kind == in_wall)
    });
    command(&mut bot, &format!("setblock {x} {} {z} air", y + 1));

    command(&mut bot, "kill");
    play_until(&mut bot, &mut world, |w| {
        !w.deaths.is_empty() && w.health == 0.0
    });
    assert_eq!(world.deaths, ["death.attack.genericKill(Faller)"]);
    // вещи остаются на земле
    play_until(&mut bot, &mut world, |w| {
        w.items.values().any(|&s| s == (bread, 1))
    });
    assert_eq!(world.inventory.get(36), Some(&None));

    let mut w = Writer::packet(ids::play_sb::CLIENT_COMMAND);
    w.varint(0);
    bot.send(w);
    play_until(&mut bot, &mut world, |w| {
        w.respawned == 1 && w.health == 20.0 && w.food == 20
    });

    drop(bot);
    stopper.stop();
    running.join().unwrap().unwrap();
}

#[test]
fn players_craft_in_their_inventory_and_at_a_table() {
    let data_dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../reference/vanilla-data");
    if !std::path::Path::new(data_dir).join("data").is_dir() {
        eprintln!("reference/vanilla-data не найден, тест пропущен");
        return;
    }
    let server = Server::bind(Config {
        address: "127.0.0.1:0".into(),
        data_dir: data_dir.into(),
        seed: Some(12345),
        view_distance: VIEW,
        simulation_distance: 2,
        random_tick_speed: Some(0),
        ..Config::default()
    })
    .unwrap();
    let address = server.address();
    let stopper = server.stopper();
    let console = server.console();
    let running = std::thread::spawn(move || server.run());

    let mut bot = Bot::join(address, "Crafter");
    bot.expect(ids::play_cb::LOGIN);
    let mut world = new_world();
    play_until(&mut bot, &mut world, |w| {
        w.loaded.len() == visible((0, 0)).len()
    });
    bot.send(Writer::packet(ids::play_sb::PLAYER_LOADED));
    assert!(console.run("op Crafter"));
    answer(&mut bot, &mut world, "chat.type.admin");
    let report = std::fs::read_to_string(format!("{data_dir}/reports/registries.json"));
    let report: serde_json::Value = serde_json::from_str(&report.unwrap()).unwrap();
    let id = |registry: &str, name: &str| {
        let entry = &report[registry]["entries"][name]["protocol_id"];
        entry.as_i64().unwrap() as i32
    };
    let item = |name: &str| id("minecraft:item", name);
    let (log, planks, table) = (
        item("minecraft:oak_log"),
        item("minecraft:oak_planks"),
        item("minecraft:crafting_table"),
    );
    let slabs = item("minecraft:oak_slab");
    let [x, y, z] = world.spawn.map(|v| v.floor() as i32);
    let home = [f64::from(x) + 0.5, f64::from(y), f64::from(z) + 0.5];
    let floor = format!(
        "fill {} {} {} {} {} {} stone",
        x - 3,
        y - 1,
        z - 3,
        x + 3,
        y - 1,
        z + 3
    );
    done(&mut bot, &mut world, &floor, "commands.fill.success");
    let air = format!(
        "fill {} {y} {} {} {} {} air",
        x - 3,
        z - 3,
        x + 3,
        y + 3,
        z + 3
    );
    command(&mut bot, &air);
    stand_at(&mut bot, home);
    creative_slot(&mut bot, 36, log, 3);
    done(
        &mut bot,
        &mut world,
        "gamemode survival",
        "commands.gamemode.success.self",
    );
    let at = |w: &World, slot: usize| w.inventory.get(slot).copied().flatten();

    // одно бревно в сетку 2x2: итог появляется сам
    click_own(&mut bot, &world, 36, 0, 0);
    play_until(&mut bot, &mut world, |w| w.cursor == Some((log, 3)));
    click_own(&mut bot, &world, 1, 1, 0);
    play_until(&mut bot, &mut world, |w| {
        at(w, 0) == Some((planks, 4)) && at(w, 1) == Some((log, 1))
    });
    // про курсор, совпавший с заявленным пустым, сервер молчит
    click_own(&mut bot, &world, 36, 0, 0);
    play_until(&mut bot, &mut world, |w| at(w, 36) == Some((log, 2)));
    // щелчок с шифтом забирает доски и расходует бревно
    click_own(&mut bot, &world, 0, 0, 1);
    play_until(&mut bot, &mut world, |w| {
        at(w, 44) == Some((planks, 4)) && at(w, 0).is_none() && at(w, 1).is_none()
    });

    // четыре доски квадратом дают верстак
    click_own(&mut bot, &world, 44, 0, 0);
    play_until(&mut bot, &mut world, |w| w.cursor == Some((planks, 4)));
    for slot in 1..5 {
        click_own(&mut bot, &world, slot, 1, 0);
        play_until(&mut bot, &mut world, |w| {
            at(w, slot as usize) == Some((planks, 1))
        });
    }
    play_until(&mut bot, &mut world, |w| at(w, 0) == Some((table, 1)));
    click_own(&mut bot, &world, 0, 0, 0);
    play_until(&mut bot, &mut world, |w| w.cursor == Some((table, 1)));
    click_own(&mut bot, &world, 37, 0, 0);
    play_until(&mut bot, &mut world, |w| at(w, 37) == Some((table, 1)));

    // верстак ставится в клетку рядом и открывается пустой рукой
    let mut w = Writer::packet(ids::play_sb::SET_CARRIED_ITEM);
    w.i16(1);
    bot.send(w);
    click_top(&mut bot, (x + 2, y - 1, z), 1);
    play_until(&mut bot, &mut world, |w| at(w, 37).is_none());
    click_top(&mut bot, (x + 2, y, z), 2);
    let menu = id("minecraft:menu", "minecraft:crafting");
    play_until(&mut bot, &mut world, |w| {
        w.screen.is_some_and(|s| s.1 == menu) && w.window.len() == 46
    });

    // доски из бревен 2x2 на верстаке, потом полублоки из трех досок
    let held = |w: &World, slot: usize| w.window.get(slot).copied().flatten();
    assert_eq!(held(&world, 37), Some((log, 2)));
    click_slot(&mut bot, &world, 37, 0, 0);
    play_until(&mut bot, &mut world, |w| w.cursor == Some((log, 2)));
    click_slot(&mut bot, &world, 5, 0, 0);
    play_until(&mut bot, &mut world, |w| held(w, 0) == Some((planks, 4)));
    click_slot(&mut bot, &world, 0, 0, 1);
    play_until(&mut bot, &mut world, |w| {
        held(w, 45) == Some((planks, 8)) && held(w, 5).is_none() && held(w, 0).is_none()
    });
    click_slot(&mut bot, &world, 45, 0, 0);
    play_until(&mut bot, &mut world, |w| w.cursor == Some((planks, 8)));
    for slot in 7..10 {
        click_slot(&mut bot, &world, slot, 1, 0);
        play_until(&mut bot, &mut world, |w| {
            held(w, slot as usize) == Some((planks, 1))
        });
    }
    play_until(&mut bot, &mut world, |w| held(w, 0) == Some((slabs, 6)));
    click_slot(&mut bot, &world, 45, 0, 0);
    play_until(&mut bot, &mut world, |w| held(w, 45) == Some((planks, 5)));

    // закрытое окно возвращает содержимое сетки в инвентарь
    close_screen(&mut bot, &mut world);
    play_until(&mut bot, &mut world, |w| {
        w.inventory
            .iter()
            .flatten()
            .filter(|s| s.0 == planks)
            .map(|s| s.1)
            .sum::<i32>()
            == 8
    });
    assert!(world.inventory.iter().flatten().all(|s| s.0 != slabs));

    // камнерез и кузнечный стол рядом, вещи для них из творческого набора
    done(
        &mut bot,
        &mut world,
        "gamemode creative",
        "commands.gamemode.success.self",
    );
    let cutter = (x - 2, y, z);
    // события мира бот запоминает только у своей стройки
    let smithy = (x + 3, y, z + 3);
    for (pos, block) in [(cutter, "stonecutter"), (smithy, "smithing_table")] {
        let line = format!("setblock {} {} {} {block}", pos.0, pos.1, pos.2);
        done(&mut bot, &mut world, &line, "commands.setblock.success");
    }
    let (stone, chiseled) = (
        item("minecraft:stone"),
        item("minecraft:chiseled_stone_bricks"),
    );
    let smithing = [
        item("minecraft:netherite_upgrade_smithing_template"),
        item("minecraft:diamond_sword"),
        item("minecraft:netherite_ingot"),
    ];
    for slot in 9..45 {
        creative_slot(&mut bot, slot, stone, 0);
    }
    creative_slot(&mut bot, 36, stone, 2);
    for (slot, &part) in (37..).zip(&smithing) {
        creative_slot(&mut bot, slot, part, 1);
    }

    // камень в камнерезе: первый по имени рецепт из него это резные каменные кирпичи
    click_top(&mut bot, cutter, 3);
    let menu = id("minecraft:menu", "minecraft:stonecutter");
    play_until(&mut bot, &mut world, |w| {
        w.screen.is_some_and(|s| s.1 == menu) && w.window.len() == 38
    });
    click_slot(&mut bot, &world, 29, 0, 1);
    play_until(&mut bot, &mut world, |w| held(w, 0) == Some((stone, 2)));
    assert_eq!(held(&world, 1), None);
    let mut w = Writer::packet(ids::play_sb::CONTAINER_BUTTON_CLICK);
    w.varint(world.screen.unwrap().0);
    w.varint(0);
    bot.send(w);
    play_until(&mut bot, &mut world, |w| held(w, 1) == Some((chiseled, 1)));
    click_slot(&mut bot, &world, 1, 0, 1);
    let taken = id(
        "minecraft:sound_event",
        "minecraft:ui.stonecutter.take_result",
    );
    play_until(&mut bot, &mut world, |w| {
        held(w, 0).is_none() && held(w, 37) == Some((chiseled, 2)) && w.sounds.contains(&taken)
    });
    close_screen(&mut bot, &mut world);

    // незеритовое улучшение: три предмета щелчками с шифтом, итог тратит все
    click_top(&mut bot, smithy, 4);
    let menu = id("minecraft:menu", "minecraft:smithing");
    play_until(&mut bot, &mut world, |w| {
        w.screen.is_some_and(|s| s.1 == menu) && w.window.len() == 40
    });
    for (slot, &part) in (32..).zip(&smithing) {
        assert_eq!(held(&world, slot), Some((part, 1)));
        click_slot(&mut bot, &world, slot as i16, 0, 1);
        play_until(&mut bot, &mut world, |w| held(w, slot).is_none());
    }
    let sword = item("minecraft:netherite_sword");
    play_until(&mut bot, &mut world, |w| held(w, 3) == Some((sword, 1)));
    click_slot(&mut bot, &world, 3, 0, 1);
    play_until(&mut bot, &mut world, |w| {
        (0..4).all(|slot| held(w, slot).is_none())
            && w.window.contains(&Some((sword, 1)))
            && w.events.contains(&(1044, smithy, 0))
    });
    close_screen(&mut bot, &mut world);

    // костер: свинина ложится щелчком, видна всем и, дожарившись, падает
    let fire = (x + 2, y, z - 2);
    let line = format!("setblock {} {} {} campfire", fire.0, fire.1, fire.2);
    done(&mut bot, &mut world, &line, "commands.setblock.success");
    let (raw, cooked) = (
        item("minecraft:porkchop"),
        item("minecraft:cooked_porkchop"),
    );
    creative_slot(&mut bot, 37, raw, 2);
    done(
        &mut bot,
        &mut world,
        "gamemode survival",
        "commands.gamemode.success.self",
    );
    click_top(&mut bot, fire, 5);
    let campfire = id("minecraft:block_entity_type", "minecraft:campfire");
    let lying = |w: &World| {
        let (kind, data) = w.block_entities.get(&fire)?;
        assert_eq!(*kind, campfire);
        match data.get("Items") {
            Some(Tag::List(list)) => Some(list.len()),
            _ => None,
        }
    };
    play_until(&mut bot, &mut world, |w| {
        at(w, 37) == Some((raw, 1)) && lying(w) == Some(1)
    });
    play_until(&mut bot, &mut world, |w| {
        lying(w) == Some(0) && w.items.values().any(|&s| s == (cooked, 1))
    });

    // сырое с разрушенного костра высыпается как было
    click_top(&mut bot, fire, 6);
    play_until(&mut bot, &mut world, |w| lying(w) == Some(1));
    done(
        &mut bot,
        &mut world,
        "gamemode creative",
        "commands.gamemode.success.self",
    );
    dig(&mut bot, fire, 7);
    play_until(&mut bot, &mut world, |w| {
        w.items.values().any(|&s| s == (raw, 1))
    });

    // мотыга, лопата, топор и соты по блоку в полу; из корнистой земли выпадают корни
    let report = std::fs::read_to_string(format!("{data_dir}/reports/blocks.json"));
    let blocks: serde_json::Value = serde_json::from_str(&report.unwrap()).unwrap();
    let state = |name: &str| {
        let states = blocks[format!("minecraft:{name}")]["states"]
            .as_array()
            .unwrap();
        let found = states.iter().find(|s| s["default"] == true).unwrap();
        found["id"].as_i64().unwrap() as i32
    };
    let cell = (x + 2, y - 1, z + 2);
    let uses = [
        ("iron_hoe", "rooted_dirt", "dirt"),
        ("iron_shovel", "grass_block", "dirt_path"),
        ("iron_axe", "oak_log", "stripped_oak_log"),
        ("honeycomb", "copper_block", "waxed_copper_block"),
    ];
    for (sequence, (tool, before, after)) in (8..).zip(uses) {
        let line = format!("setblock {} {} {} {before}", cell.0, cell.1, cell.2);
        done(&mut bot, &mut world, &line, "commands.setblock.success");
        creative_slot(&mut bot, 37, item(&format!("minecraft:{tool}")), 1);
        click_top(&mut bot, cell, sequence);
        let after = state(after);
        play_until(&mut bot, &mut world, |w| {
            w.blocks.get(&cell) == Some(&after)
        });
    }
    let roots = item("minecraft:hanging_roots");
    assert!(world.items.values().any(|&s| s == (roots, 1)));

    drop(bot);
    stopper.stop();
    running.join().unwrap().unwrap();
}

#[test]
fn anvils_and_grindstones_take_levels_and_give_experience_back() {
    let data_dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../reference/vanilla-data");
    if !std::path::Path::new(data_dir).join("data").is_dir() {
        eprintln!("reference/vanilla-data не найден, тест пропущен");
        return;
    }
    let server = Server::bind(Config {
        address: "127.0.0.1:0".into(),
        data_dir: data_dir.into(),
        seed: Some(12345),
        view_distance: VIEW,
        simulation_distance: 2,
        random_tick_speed: Some(0),
        ..Config::default()
    })
    .unwrap();
    let address = server.address();
    let stopper = server.stopper();
    let console = server.console();
    let running = std::thread::spawn(move || server.run());

    let mut bot = Bot::join(address, "Smith");
    bot.expect(ids::play_cb::LOGIN);
    let mut world = new_world();
    play_until(&mut bot, &mut world, |w| {
        w.loaded.len() == visible((0, 0)).len()
    });
    bot.send(Writer::packet(ids::play_sb::PLAYER_LOADED));
    assert!(console.run("op Smith"));
    answer(&mut bot, &mut world, "chat.type.admin");
    let report = std::fs::read_to_string(format!("{data_dir}/reports/registries.json"));
    let report: serde_json::Value = serde_json::from_str(&report.unwrap()).unwrap();
    let id = |registry: &str, name: &str| {
        let entry = &report[registry]["entries"][name]["protocol_id"];
        entry.as_i64().unwrap() as i32
    };
    let item = |name: &str| id("minecraft:item", name);
    let (stone, sword, ingot) = (
        item("minecraft:stone"),
        item("minecraft:iron_sword"),
        item("minecraft:iron_ingot"),
    );
    let component = |name: &str| id("minecraft:data_component_type", name);
    let [x, y, z] = world.spawn.map(|v| v.floor() as i32);
    let home = [f64::from(x) + 0.5, f64::from(y), f64::from(z) + 0.5];
    let floor = format!(
        "fill {} {} {} {} {} {} stone",
        x - 3,
        y - 1,
        z - 3,
        x + 3,
        y - 1,
        z + 3
    );
    done(&mut bot, &mut world, &floor, "commands.fill.success");
    // события мира бот запоминает только у своей стройки
    let (anvil, wheel) = ((x + 3, y, z + 3), (x + 3, y, z + 2));
    let loom = (x + 3, y, z + 1);
    for (pos, block) in [(anvil, "anvil"), (wheel, "grindstone"), (loom, "loom")] {
        let line = format!("setblock {} {} {} {block}", pos.0, pos.1, pos.2);
        done(&mut bot, &mut world, &line, "commands.setblock.success");
    }
    stand_at(&mut bot, home);
    creative_slot(&mut bot, 36, stone, 1);
    // сломанный наполовину меч и пять слитков на починку
    let worn = [100u8];
    creative_made(
        &mut bot,
        37,
        sword,
        1,
        &[(component("minecraft:damage"), &worn)],
    );
    creative_slot(&mut bot, 38, ingot, 5);
    // меч с первыми по номеру чарами первого уровня
    let enchanted = [1u8, 0, 1];
    creative_made(
        &mut bot,
        39,
        sword,
        1,
        &[(component("minecraft:enchantments"), &enchanted)],
    );
    let (banner, dye) = (item("minecraft:white_banner"), item("minecraft:red_dye"));
    creative_slot(&mut bot, 40, banner, 1);
    creative_slot(&mut bot, 41, dye, 2);
    done(
        &mut bot,
        &mut world,
        "gamemode survival",
        "commands.gamemode.success.self",
    );
    command(&mut bot, "experience add Smith 10 levels");
    play_until(&mut bot, &mut world, |w| w.level == 10);

    // переименование: камень в первый слот щелчком с шифтом, имя в поле, забрать
    click_top(&mut bot, anvil, 1);
    let menu = id("minecraft:menu", "minecraft:anvil");
    let held = |w: &World, slot: usize| w.window.get(slot).copied().flatten();
    play_until(&mut bot, &mut world, |w| {
        w.screen.is_some_and(|s| s.1 == menu) && w.window.len() == 39
    });
    click_slot(&mut bot, &world, 30, 0, 1);
    play_until(&mut bot, &mut world, |w| held(w, 0) == Some((stone, 1)));
    let mut w = Writer::packet(ids::play_sb::RENAME_ITEM);
    w.string("Rock");
    bot.send(w);
    play_until(&mut bot, &mut world, |w| {
        held(w, 2) == Some((stone, 1)) && w.bars[0] == 1
    });
    click_slot(&mut bot, &world, 2, 0, 1);
    play_until(&mut bot, &mut world, |w| {
        w.level == 9 && held(w, 0).is_none() && held(w, 2).is_none() && w.bars[0] == 0
    });

    // починка слитками: берется только сколько нужно
    click_slot(&mut bot, &world, 31, 0, 1);
    play_until(&mut bot, &mut world, |w| held(w, 0) == Some((sword, 1)));
    // новый предмет в первом слоте: клиент шлет пустое имя вместо прежнего
    let mut w = Writer::packet(ids::play_sb::RENAME_ITEM);
    w.string("");
    bot.send(w);
    click_slot(&mut bot, &world, 32, 0, 1);
    play_until(&mut bot, &mut world, |w| {
        held(w, 1) == Some((ingot, 5)) && held(w, 2) == Some((sword, 1)) && w.bars[0] == 2
    });
    click_slot(&mut bot, &world, 2, 0, 1);
    play_until(&mut bot, &mut world, |w| {
        w.level == 7 && held(w, 0).is_none() && held(w, 1) == Some((ingot, 3))
    });
    close_screen(&mut bot, &mut world);
    play_until(&mut bot, &mut world, |w| {
        w.events.iter().any(|e| e.1 == anvil && e.0 == 1030)
    });

    // точило снимает чары и отдает за них опыт
    click_top(&mut bot, wheel, 2);
    let menu = id("minecraft:menu", "minecraft:grindstone");
    play_until(&mut bot, &mut world, |w| {
        w.screen.is_some_and(|s| s.1 == menu) && w.window.len() == 39
    });
    let before = world.total;
    let at = (3..39).find(|&slot| world.worn[slot] == 0 && held(&world, slot) == Some((sword, 1)));
    let at = at.expect("меч с чарами в окне");
    click_slot(&mut bot, &world, at as i16, 0, 1);
    play_until(&mut bot, &mut world, |w| held(w, 2) == Some((sword, 1)));
    click_slot(&mut bot, &world, 2, 0, 1);
    play_until(&mut bot, &mut world, |w| {
        held(w, 0).is_none() && w.total > before && w.events.contains(&(1042, wheel, 0))
    });
    close_screen(&mut bot, &mut world);

    // станок кладет узор, выбранный кнопкой, и тратит краску
    click_top(&mut bot, loom, 3);
    let menu = id("minecraft:menu", "minecraft:loom");
    play_until(&mut bot, &mut world, |w| {
        w.screen.is_some_and(|s| s.1 == menu) && w.window.len() == 40
    });
    click_slot(&mut bot, &world, 35, 0, 1);
    play_until(&mut bot, &mut world, |w| held(w, 0) == Some((banner, 1)));
    click_slot(&mut bot, &world, 36, 0, 1);
    play_until(&mut bot, &mut world, |w| held(w, 1) == Some((dye, 2)));
    let mut w = Writer::packet(ids::play_sb::CONTAINER_BUTTON_CLICK);
    w.varint(world.screen.unwrap().0);
    w.varint(0);
    bot.send(w);
    play_until(&mut bot, &mut world, |w| {
        held(w, 3) == Some((banner, 1)) && w.bars[0] == 0
    });
    click_slot(&mut bot, &world, 3, 0, 1);
    let woven = id("minecraft:sound_event", "minecraft:ui.loom.take_result");
    play_until(&mut bot, &mut world, |w| {
        held(w, 0).is_none() && held(w, 1) == Some((dye, 1)) && w.sounds.contains(&woven)
    });
    close_screen(&mut bot, &mut world);

    drop(bot);
    stopper.stop();
    running.join().unwrap().unwrap();
}

#[test]
fn boxes_and_banners_keep_their_data_as_items_and_blocks() {
    let data_dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../reference/vanilla-data");
    if !std::path::Path::new(data_dir).join("data").is_dir() {
        eprintln!("reference/vanilla-data не найден, тест пропущен");
        return;
    }
    let server = Server::bind(Config {
        address: "127.0.0.1:0".into(),
        data_dir: data_dir.into(),
        seed: Some(12345),
        view_distance: VIEW,
        simulation_distance: 2,
        random_tick_speed: Some(0),
        ..Config::default()
    })
    .unwrap();
    let address = server.address();
    let stopper = server.stopper();
    let console = server.console();
    let running = std::thread::spawn(move || server.run());

    let mut bot = Bot::join(address, "Packer");
    bot.expect(ids::play_cb::LOGIN);
    let mut world = new_world();
    play_until(&mut bot, &mut world, |w| {
        w.loaded.len() == visible((0, 0)).len()
    });
    bot.send(Writer::packet(ids::play_sb::PLAYER_LOADED));
    assert!(console.run("op Packer"));
    answer(&mut bot, &mut world, "chat.type.admin");
    let report = std::fs::read_to_string(format!("{data_dir}/reports/registries.json"));
    let report: serde_json::Value = serde_json::from_str(&report.unwrap()).unwrap();
    let id = |registry: &str, name: &str| {
        let entry = &report[registry]["entries"][name]["protocol_id"];
        entry.as_i64().unwrap() as i32
    };
    let item = |name: &str| id("minecraft:item", name);
    let (stone, ingot) = (item("minecraft:stone"), item("minecraft:iron_ingot"));
    let (shulker, banner) = (
        item("minecraft:shulker_box"),
        item("minecraft:white_banner"),
    );
    let component = |name: &str| id("minecraft:data_component_type", name);
    let menu = id("minecraft:menu", "minecraft:shulker_box");
    let [x, y, z] = world.spawn.map(|v| v.floor() as i32);
    let home = [f64::from(x) + 0.5, f64::from(y), f64::from(z) + 0.5];
    let floor = format!(
        "fill {} {} {} {} {} {} stone",
        x - 3,
        y - 1,
        z - 3,
        x + 3,
        y - 1,
        z + 3
    );
    done(&mut bot, &mut world, &floor, "commands.fill.success");
    // на уровне ног тут растет дерево
    let air = format!(
        "fill {} {y} {} {} {} {} air",
        x - 3,
        z - 3,
        x + 3,
        y + 2,
        z + 3
    );
    world.chat.clear();
    done(&mut bot, &mut world, &air, "commands.fill.success");
    stand_at(&mut bot, home);

    // ящик из творческого набора: имя, камень в ячейке 0 и слитки в ячейке 2
    let name = [8u8, 0, 3, b'B', b'o', b'x'];
    let mut inside = Writer::new();
    inside.varint(3);
    for stack in [Some((stone, 5)), None, Some((ingot, 3))] {
        inside.bool(stack.is_some());
        if let Some((item, count)) = stack {
            inside.varint(item);
            inside.varint(count);
            inside.varint(0);
            inside.varint(0);
        }
    }
    let inside = inside.into_vec();
    let components = [
        (component("minecraft:custom_name"), &name[..]),
        (component("minecraft:container"), &inside[..]),
    ];
    creative_made(&mut bot, 36, shulker, 1, &components);
    // знамя с одним красным узором, первым по номеру
    let patterns = [1u8, 1, 14];
    let components = [(component("minecraft:banner_patterns"), &patterns[..])];
    creative_made(&mut bot, 37, banner, 1, &components);

    let held = |w: &World, slot: usize| w.window.get(slot).copied().flatten();
    let filled = |w: &World| {
        w.screen.is_some_and(|s| s.1 == menu)
            && w.window.len() == 63
            && held(w, 0) == Some((stone, 5))
            && held(w, 1).is_none()
            && held(w, 2) == Some((ingot, 3))
    };
    let (chest, flag) = ((x + 2, y, z + 2), (x - 2, y, z + 2));
    hold_slot(&mut bot, 0);
    click_top(&mut bot, (chest.0, chest.1 - 1, chest.2), 1);
    play_until(&mut bot, &mut world, |w| w.acks.contains(&1));
    click_top(&mut bot, chest, 2);
    play_until(&mut bot, &mut world, filled);
    close_screen(&mut bot, &mut world);

    hold_slot(&mut bot, 1);
    click_top(&mut bot, (flag.0, flag.1 - 1, flag.2), 3);
    play_until(&mut bot, &mut world, |w| {
        w.block_entities.contains_key(&flag)
    });
    let shown = &world.block_entities[&flag].1;
    let Some(Tag::List(layers)) = shown.get("patterns") else {
        panic!("у знамени нет узоров: {shown:?}");
    };
    assert_eq!(layers.len(), 1);
    assert_eq!(layers[0].get("color"), Some(&Tag::String("red".into())));

    // в творческом непустой ящик не пропадает, а падает со всем содержимым
    creative_slot(&mut bot, 36, stone, 1);
    hold_slot(&mut bot, 0);
    dig(&mut bot, chest, 4);
    fetch(&mut bot, &mut world, shulker);
    let at = world
        .inventory
        .iter()
        .position(|s| *s == Some((shulker, 1)));
    let at = at.expect("ящик в инвентаре") as i16;
    stand_at(&mut bot, home);
    hold_slot(&mut bot, at - 36);
    click_top(&mut bot, (chest.0, chest.1 - 1, chest.2), 5);
    play_until(&mut bot, &mut world, |w| w.acks.contains(&5));
    click_top(&mut bot, chest, 6);
    play_until(&mut bot, &mut world, filled);
    close_screen(&mut bot, &mut world);

    drop(bot);
    stopper.stop();
    running.join().unwrap().unwrap();
}

#[test]
fn furnaces_smelt_and_keep_burning_after_a_restart() {
    let data_dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../reference/vanilla-data");
    if !std::path::Path::new(data_dir).join("data").is_dir() {
        eprintln!("reference/vanilla-data не найден, тест пропущен");
        return;
    }
    let dir = std::env::temp_dir().join(format!("column-furnace-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let report = std::fs::read_to_string(format!("{data_dir}/reports/registries.json"));
    let report: serde_json::Value = serde_json::from_str(&report.unwrap()).unwrap();
    let id = |registry: &str, name: &str| {
        let entry = &report[registry]["entries"][name]["protocol_id"];
        entry.as_i64().unwrap() as i32
    };
    let item = |name: &str| id("minecraft:item", name);
    let (raw, coal, ingot) = (
        item("minecraft:raw_iron"),
        item("minecraft:coal"),
        item("minecraft:iron_ingot"),
    );
    let menu = id("minecraft:menu", "minecraft:furnace");
    let blocks = std::fs::read_to_string(format!("{data_dir}/reports/blocks.json"));
    let blocks: serde_json::Value = serde_json::from_str(&blocks.unwrap()).unwrap();
    let states = blocks["minecraft:furnace"]["states"].as_array().unwrap();
    let lit = states
        .iter()
        .find(|s| s["properties"]["facing"] == "north" && s["properties"]["lit"] == "true")
        .map(|s| s["id"].as_i64().unwrap() as i32)
        .unwrap();
    let config = || Config {
        address: "127.0.0.1:0".into(),
        data_dir: data_dir.into(),
        world_dir: Some(dir.clone()),
        seed: Some(12345),
        view_distance: VIEW,
        simulation_distance: 2,
        random_tick_speed: Some(0),
        // Keeper тут оператор, а Friend открывает его сундук у точки появления
        spawn_protection: 0,
        ..Config::default()
    };
    let start = || {
        let server = Server::bind(config()).unwrap();
        let address = server.address();
        let stopper = server.stopper();
        let console = server.console();
        let running = std::thread::spawn(move || server.run());
        let mut bot = Bot::join(address, "Smith");
        bot.expect(ids::play_cb::LOGIN);
        let mut world = new_world();
        play_until(&mut bot, &mut world, |w| {
            w.loaded.len() == visible((0, 0)).len()
        });
        bot.send(Writer::packet(ids::play_sb::PLAYER_LOADED));
        (bot, world, console, stopper, running)
    };

    let (mut bot, mut world, console, stopper, running) = start();
    assert!(console.run("op Smith"));
    answer(&mut bot, &mut world, "chat.type.admin");
    let [x, y, z] = world.spawn.map(|v| v.floor() as i32);
    let home = [f64::from(x) + 0.5, f64::from(y), f64::from(z) + 0.5];
    let floor = format!(
        "fill {} {} {} {} {} {} stone",
        x - 3,
        y - 1,
        z - 3,
        x + 3,
        y - 1,
        z + 3
    );
    done(&mut bot, &mut world, &floor, "commands.fill.success");
    let air = format!(
        "fill {} {y} {} {} {} {} air",
        x - 3,
        z - 3,
        x + 3,
        y + 3,
        z + 3
    );
    command(&mut bot, &air);
    let furnace = (x + 2, y, z);
    let place = format!("setblock {} {y} {z} furnace", x + 2);
    done(&mut bot, &mut world, &place, "commands.setblock.success");
    stand_at(&mut bot, home);
    creative_slot(&mut bot, 36, raw, 2);
    creative_slot(&mut bot, 37, coal, 1);
    click_top(&mut bot, furnace, 1);
    play_until(&mut bot, &mut world, |w| {
        w.screen.is_some_and(|s| s.1 == menu) && w.window.len() == 39
    });
    let held = |w: &World, slot: usize| w.window.get(slot).copied().flatten();
    assert_eq!(held(&world, 30), Some((raw, 2)));

    // щелчки с шифтом сами кладут сырье в верхний слот, а уголь в нижний
    click_slot(&mut bot, &world, 30, 0, 1);
    play_until(&mut bot, &mut world, |w| held(w, 0) == Some((raw, 2)));
    click_slot(&mut bot, &world, 31, 0, 1);
    play_until(&mut bot, &mut world, |w| {
        // числа идут по очереди, последним общее время переплавки
        held(w, 1).is_none()
            && w.bars[1] > 0
            && w.bars[3] > 0
            && w.blocks.get(&furnace) == Some(&lit)
    });
    assert_eq!((world.bars[1], world.bars[3]), (1600, 200));
    play_until(&mut bot, &mut world, |w| held(w, 2) == Some((ingot, 1)));
    assert_eq!(held(&world, 0), Some((raw, 1)));
    close_screen(&mut bot, &mut world);
    drop(bot);
    stopper.stop();
    running.join().unwrap().unwrap();

    // после перезапуска печь догорает сама, окно для этого не нужно
    let (mut bot, mut world, _, stopper, running) = start();
    // железа осталось на двести тиков: ждем с запасом по часам мира
    play_until(&mut bot, &mut world, |w| w.time > 0);
    let due = world.time + 240;
    play_until(&mut bot, &mut world, |w| w.time >= due);
    stand_at(&mut bot, home);
    click_top(&mut bot, furnace, 2);
    // уголь еще горит: числа приходят следом за содержимым
    play_until(&mut bot, &mut world, |w| {
        w.screen.is_some_and(|s| s.1 == menu) && w.window.len() == 39 && w.bars[1] > 0
    });
    let held = |w: &World, slot: usize| w.window.get(slot).copied().flatten();
    assert_eq!(held(&world, 2), Some((ingot, 2)));
    assert_eq!(held(&world, 0), None);
    // взятые слитки отдают накопленный в печи опыт: по 0.7 за штуку
    click_slot(&mut bot, &world, 2, 0, 1);
    play_until(&mut bot, &mut world, |w| (1..=2).contains(&w.total));
    drop(bot);
    stopper.stop();
    running.join().unwrap().unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

/// Вход с разбором первого пакета: измерение и режим игры, в которых сервер принял игрока.
fn enter(address: SocketAddr, name: &str) -> (Bot, World, String, u8) {
    let mut bot = Bot::join(address, name);
    let body = bot.expect(ids::play_cb::LOGIN);
    let mut r = Reader::new(&body);
    r.take(5).unwrap();
    for _ in 0..r.varint().unwrap() {
        r.string(64).unwrap();
    }
    for _ in 0..3 {
        r.varint().unwrap();
    }
    r.take(3).unwrap();
    r.varint().unwrap();
    let dimension = r.string(64).unwrap().to_string();
    r.i64().unwrap();
    let mode = r.u8().unwrap();
    let mut world = new_world();
    play_until(&mut bot, &mut world, |w| {
        !w.inventory.is_empty() && w.loaded.contains(&w.center)
    });
    (bot, world, dimension, mode)
}

fn entry<'a>(data: &'a Tag, list: &str, slot: i64) -> Option<&'a str> {
    let Some(Tag::List(entries)) = data.get(list) else {
        return None;
    };
    let found = entries
        .iter()
        .find(|e| e.get("Slot").and_then(Tag::as_long) == Some(slot))?;
    found.get("id")?.as_str()
}

fn put_field(data: &mut Tag, name: &str, value: Tag) {
    let Tag::Compound(fields) = data else {
        panic!("данные игрока не составной тег");
    };
    fields.retain(|(n, _)| n != name);
    fields.push((name.to_string(), value));
}

#[test]
fn players_come_back_where_they_left_with_their_things() {
    let data_dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../reference/vanilla-data");
    if !std::path::Path::new(data_dir).join("data").is_dir() {
        eprintln!("reference/vanilla-data не найден, тест пропущен");
        return;
    }
    let dir = std::env::temp_dir().join(format!("column-player-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let ids_ = ids_from_reports(data_dir);
    let report = std::fs::read_to_string(format!("{data_dir}/reports/registries.json"));
    let report: serde_json::Value = serde_json::from_str(&report.unwrap()).unwrap();
    let item = |name: &str| {
        let entry = &report["minecraft:item"]["entries"][name]["protocol_id"];
        entry.as_i64().unwrap() as i32
    };
    let (helmet, dirt) = (item("minecraft:iron_helmet"), item("minecraft:dirt"));
    let start = || {
        let server = Server::bind(Config {
            address: "127.0.0.1:0".into(),
            data_dir: data_dir.into(),
            world_dir: Some(dir.clone()),
            seed: Some(12345),
            view_distance: VIEW,
            simulation_distance: 2,
            random_tick_speed: Some(0),
            ..Config::default()
        })
        .unwrap();
        let address = server.address();
        let stopper = server.stopper();
        let console = server.console();
        let running = std::thread::spawn(move || server.run());
        (address, console, stopper, running)
    };

    let (address, console, stopper, running) = start();
    let (mut bot, mut world, dimension, _) = enter(address, "Nomad");
    assert_eq!(dimension, "minecraft:overworld");
    bot.send(Writer::packet(ids::play_sb::PLAYER_LOADED));
    assert!(console.run("op Nomad"));
    answer(&mut bot, &mut world, "chat.type.admin");
    let [x, y, z] = world.spawn.map(|v| v.floor() as i32);
    let chest = (x + 2, y, z);
    let line = format!("setblock {} {y} {z} ender_chest", x + 2);
    done(&mut bot, &mut world, &line, "commands.setblock.success");

    // камень уезжает в эндер-сундук, на поясе остается другой
    put(&mut bot, 36, ids_.stone_item);
    click_top(&mut bot, chest, 1);
    play_until(&mut bot, &mut world, |w| w.window.len() == 63);
    click_slot(&mut bot, &world, 54, 0, 1);
    play_until(&mut bot, &mut world, |w| w.window[0].is_some());
    close_screen(&mut bot, &mut world);
    put(&mut bot, 37, ids_.stone_item);
    put(&mut bot, 5, helmet);
    put(&mut bot, 45, dirt);
    let mut held = Writer::packet(ids::play_sb::SET_CARRIED_ITEM);
    held.i16(3);
    bot.send(held);
    let moved = [world.spawn[0] - 1.0, world.spawn[1], world.spawn[2]];
    move_to(&mut bot, moved);
    // ответ на команду приходит после всего отправленного раньше
    command(&mut bot, "gamemode survival");
    play_until(&mut bot, &mut world, |w| w.game_events.contains(&(3, 0.0)));
    drop(bot);
    stopper.stop();
    running.join().unwrap().unwrap();

    // замок папки держится, пока открыт WorldDir, поэтому он открывается на одну операцию
    let saved = || column_storage::WorldDir::open(&dir).unwrap();
    let files: Vec<_> = std::fs::read_dir(dir.join("players/data"))
        .unwrap()
        .map(|f| f.unwrap().file_name().into_string().unwrap())
        .filter(|name| name.ends_with(".dat"))
        .collect();
    assert_eq!(files.len(), 1, "{files:?}");
    let hex = files[0].trim_end_matches(".dat").replace('-', "");
    let uuid = u128::from_str_radix(&hex, 16).unwrap();
    let mut data = saved().player(uuid).unwrap().unwrap();
    let doubles = |v: [f64; 3]| Tag::List(v.into_iter().map(Tag::Double).collect());
    assert_eq!(data.get("Pos"), Some(&doubles(moved)));
    assert_eq!(data.get("playerGameType"), Some(&Tag::Int(0)));
    assert_eq!(data.get("SelectedItemSlot"), Some(&Tag::Int(3)));
    assert_eq!(entry(&data, "Inventory", 1), Some("minecraft:stone"));
    assert_eq!(entry(&data, "Inventory", 0), None);
    assert_eq!(entry(&data, "EnderItems", 0), Some("minecraft:stone"));
    let worn = |part: &str| data.get("equipment")?.get(part)?.get("id")?.as_str();
    assert_eq!(worn("head"), Some("minecraft:iron_helmet"));
    assert_eq!(worn("offhand"), Some("minecraft:dirt"));

    // опыт переживает вход и выход
    put_field(&mut data, "XpLevel", Tag::Int(7));
    // предмет с компонентом, про который сервер ничего не знает, возвращается как был
    let compound = |fields: Vec<(&str, Tag)>| {
        Tag::Compound(fields.into_iter().map(|(n, v)| (n.into(), v)).collect())
    };
    let pickaxe = compound(vec![
        ("Slot", Tag::Byte(20)),
        ("id", Tag::String("minecraft:diamond_pickaxe".into())),
        ("count", Tag::Int(1)),
        (
            "components",
            compound(vec![("minecraft:damage", Tag::Int(5))]),
        ),
    ]);
    let Some(Tag::List(mut carried)) = data.get("Inventory").cloned() else {
        panic!("нет инвентаря");
    };
    carried.push(pickaxe.clone());
    put_field(&mut data, "Inventory", Tag::List(carried));
    saved().save_player(uuid, &data).unwrap();
    let (address, _, stopper, running) = start();
    let (bot, world, dimension, mode) = enter(address, "Nomad");
    assert_eq!((dimension.as_str(), mode), ("minecraft:overworld", 0));
    assert_eq!(world.spawn, moved);
    assert_eq!(world.inventory[37], Some((ids_.stone_item, 1)));
    assert_eq!(world.inventory[36], None);
    assert_eq!(world.inventory[5], Some((helmet, 1)));
    assert_eq!(world.inventory[45], Some((dirt, 1)));
    drop(bot);
    stopper.stop();
    running.join().unwrap().unwrap();
    let mut data = saved().player(uuid).unwrap().unwrap();
    assert_eq!(data.get("XpLevel"), Some(&Tag::Int(7)));
    let Some(Tag::List(carried)) = data.get("Inventory") else {
        panic!("нет инвентаря");
    };
    assert!(carried.contains(&pickaxe), "{carried:?}");
    // файл для проверки кодом ванили (`ORACLE_ONLY=player`)
    if let Some(keep) = std::env::var_os("PLAYER_KEEP") {
        std::fs::copy(dir.join("players/data").join(&files[0]), keep).unwrap();
    }
    assert_eq!(data.get("SelectedItemSlot"), Some(&Tag::Int(3)));

    // вышедший в другом измерении входит туда же
    put_field(
        &mut data,
        "Dimension",
        Tag::String("minecraft:the_nether".into()),
    );
    put_field(&mut data, "Pos", doubles([8.5, 100.0, 8.5]));
    saved().save_player(uuid, &data).unwrap();
    let (address, _, stopper, running) = start();
    let (bot, world, dimension, _) = enter(address, "Nomad");
    assert_eq!(dimension, "minecraft:the_nether");
    assert_eq!(world.spawn, [8.5, 100.0, 8.5]);
    drop(bot);
    stopper.stop();
    running.join().unwrap().unwrap();
    let mut data = saved().player(uuid).unwrap().unwrap();
    assert_eq!(
        data.get("Dimension"),
        Some(&Tag::String("minecraft:the_nether".into()))
    );

    // вышедший мертвым видит экран смерти и возрождается без накопленного опыта
    put_field(&mut data, "Health", Tag::Float(0.0));
    put_field(&mut data, "XpLevel", Tag::Int(7));
    saved().save_player(uuid, &data).unwrap();
    let (address, _, stopper, running) = start();
    let (mut bot, mut world, _, _) = enter(address, "Nomad");
    play_until(&mut bot, &mut world, |w| w.health == 0.0);
    let mut w = Writer::packet(ids::play_sb::CLIENT_COMMAND);
    w.varint(0);
    bot.send(w);
    play_until(&mut bot, &mut world, |w| {
        w.respawned == 1 && w.health == 20.0 && w.dimension == "minecraft:overworld"
    });
    drop(bot);
    stopper.stop();
    running.join().unwrap().unwrap();
    let data = saved().player(uuid).unwrap().unwrap();
    assert_eq!(data.get("Health"), Some(&Tag::Float(20.0)));
    assert_eq!(data.get("XpLevel"), Some(&Tag::Int(0)));
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_bed_skips_the_night_and_keeps_the_spawn_point() {
    let data_dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../reference/vanilla-data");
    if !std::path::Path::new(data_dir).join("data").is_dir() {
        eprintln!("reference/vanilla-data не найден, тест пропущен");
        return;
    }
    let server = Server::bind(Config {
        address: "127.0.0.1:0".into(),
        data_dir: data_dir.into(),
        seed: Some(12345),
        view_distance: VIEW,
        simulation_distance: 2,
        random_tick_speed: Some(0),
        ..Config::default()
    })
    .unwrap();
    let address = server.address();
    let stopper = server.stopper();
    let console = server.console();
    let running = std::thread::spawn(move || server.run());

    let mut bot = Bot::join(address, "Sleeper");
    let login = bot.expect(ids::play_cb::LOGIN);
    let me = Reader::new(&login).i32().unwrap();
    let mut world = new_world();
    play_until(&mut bot, &mut world, |w| {
        w.loaded.len() == visible((0, 0)).len()
    });
    bot.send(Writer::packet(ids::play_sb::PLAYER_LOADED));
    assert!(console.run("op Sleeper"));
    answer(&mut bot, &mut world, "chat.type.admin");
    let origin = world.spawn;
    let [x, y, z] = origin.map(|v| v.floor() as i32);
    let home = [f64::from(x) + 0.5, f64::from(y), f64::from(z) + 0.5];
    let floor = format!(
        "fill {} {} {} {} {} {} stone",
        x - 3,
        y - 1,
        z - 3,
        x + 5,
        y - 1,
        z + 3
    );
    done(&mut bot, &mut world, &floor, "commands.fill.success");
    let air = format!(
        "fill {} {y} {} {} {} {} air",
        x - 3,
        z - 3,
        x + 5,
        y + 3,
        z + 3
    );
    command(&mut bot, &air);
    let head = (x + 3, y, z);
    for (at, part) in [(x + 3, "head"), (x + 2, "foot")] {
        let line = format!("setblock {at} {y} {z} red_bed[facing=east,part={part}]");
        done(&mut bot, &mut world, &line, "commands.setblock.success");
    }
    stand_at(&mut bot, home);

    // днем спать нельзя, но точка возрождения запоминается
    click_top(&mut bot, head, 1);
    answer(&mut bot, &mut world, "block.minecraft.set_spawn");
    click_top(&mut bot, head, 2);
    answer(&mut bot, &mut world, "block.minecraft.bed.no_sleep");

    done(&mut bot, &mut world, "time set night", "commands.time.set");
    world.blocks.clear();
    click_top(&mut bot, head, 3);
    play_until(&mut bot, &mut world, |w| {
        w.data.get(&(me, 14)) == Some(&1) && w.data.get(&(me, 6)) == Some(&2)
    });
    let occupied = world.blocks[&head];

    // спят все, значит через сто тиков наступает утро и спящий встает
    play_until(&mut bot, &mut world, |w| {
        let morning = w.clocks.iter().any(|&(_, t)| t == 24_000);
        morning && w.data.get(&(me, 14)) == Some(&0) && w.swings.contains(&(me, 2))
    });
    assert_ne!(world.blocks[&head], occupied, "кровать освободилась");
    let near_bed = |at: [f64; 3]| {
        (at[0] - f64::from(head.0) - 0.5).abs() <= 2.0
            && (at[2] - f64::from(head.2) - 0.5).abs() <= 2.0
    };
    assert!(near_bed(world.spawn), "встал у кровати: {:?}", world.spawn);

    let die = |bot: &mut Bot, world: &mut World, times: usize| {
        command(bot, "kill");
        play_until(bot, world, |w| w.health == 0.0);
        let mut w = Writer::packet(ids::play_sb::CLIENT_COMMAND);
        w.varint(0);
        bot.send(w);
        world.spawn = [0.0; 3];
        play_until(bot, world, |w| {
            w.respawned == times && w.health == 20.0 && w.spawn != [0.0; 3]
        });
    };
    die(&mut bot, &mut world, 1);
    assert!(
        near_bed(world.spawn),
        "возродился у кровати: {:?}",
        world.spawn
    );
    assert!(world.game_events.iter().all(|&(event, _)| event != 0));

    // без кровати игрок возвращается в точку появления мира и узнает почему
    stand_at(&mut bot, world.spawn);
    command(&mut bot, &format!("setblock {} {y} {z} air", head.0));
    answer(&mut bot, &mut world, "commands.setblock.success");
    die(&mut bot, &mut world, 2);
    assert!(world.game_events.contains(&(0, 0.0)));
    assert_eq!(world.spawn, origin);

    drop(bot);
    stopper.stop();
    running.join().unwrap().unwrap();
}

/// Поршень от блока красного камня выдвигается и тянет камень назад, а клиент узнает об этом
/// событием блока и звуком; сломанная в творческом головка забирает с собой поршень.
#[test]
fn pistons_push_blocks_and_tell_clients() {
    let data_dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../reference/vanilla-data");
    if !std::path::Path::new(data_dir).join("data").is_dir() {
        eprintln!("reference/vanilla-data не найден, тест пропущен");
        return;
    }
    let report = |name: &str| -> serde_json::Value {
        let text = std::fs::read_to_string(format!("{data_dir}/reports/{name}")).unwrap();
        serde_json::from_str(&text).unwrap()
    };
    let (blocks, registries) = (report("blocks.json"), report("registries.json"));
    let state = |name: &str, wanted: &[(&str, &str)]| -> i32 {
        let states = blocks[name]["states"].as_array().unwrap();
        let fits = |s: &&serde_json::Value| {
            wanted
                .iter()
                .all(|&(key, value)| s["properties"][key] == value)
        };
        states.iter().find(fits).unwrap()["id"].as_i64().unwrap() as i32
    };
    let sound = |name: &str| {
        registries["minecraft:sound_event"]["entries"][name]["protocol_id"]
            .as_i64()
            .unwrap() as i32
    };
    let out = state(
        "minecraft:sticky_piston",
        &[("facing", "east"), ("extended", "true")],
    );
    let back = state(
        "minecraft:sticky_piston",
        &[("facing", "east"), ("extended", "false")],
    );
    let head = state(
        "minecraft:piston_head",
        &[("facing", "east"), ("type", "sticky"), ("short", "false")],
    );
    let stone = state("minecraft:stone", &[]);
    let air = state("minecraft:air", &[]);
    let extend = sound("minecraft:block.piston.extend");
    let contract = sound("minecraft:block.piston.contract");

    let server = Server::bind(Config {
        address: "127.0.0.1:0".into(),
        data_dir: data_dir.into(),
        seed: Some(12345),
        view_distance: VIEW,
        simulation_distance: 2,
        random_tick_speed: Some(0),
        ..Config::default()
    })
    .unwrap();
    let address = server.address();
    let stopper = server.stopper();
    let console = server.console();
    let running = std::thread::spawn(move || server.run());

    let mut bot = Bot::join(address, "Engineer");
    bot.expect(ids::play_cb::LOGIN);
    let mut world = new_world();
    play_until(&mut bot, &mut world, |w| {
        w.loaded.len() == visible((0, 0)).len()
    });
    assert!(console.run("op Engineer"));
    answer(&mut bot, &mut world, "chat.type.admin");
    let [x, y, z] = world.spawn.map(|v| v.floor() as i32);
    // над головой, чтобы рельеф не мешал
    let y = y + 4;
    let source = (x + 1, y, z);
    let piston = (x + 2, y, z);
    let near = (x + 3, y, z);
    let far = (x + 4, y, z);
    let place = |bot: &mut Bot, world: &mut World, at: (i32, i32, i32), block: &str| {
        let line = format!("setblock {} {} {} {block}", at.0, at.1, at.2);
        done(bot, world, &line, "commands.setblock.success");
    };
    place(&mut bot, &mut world, piston, "sticky_piston[facing=east]");
    place(&mut bot, &mut world, near, "stone");
    place(&mut bot, &mut world, source, "redstone_block");
    play_until(&mut bot, &mut world, |w| {
        w.block_events.contains(&(piston, 0, 5))
            && w.sounds.contains(&extend)
            && w.blocks.get(&piston) == Some(&out)
            && w.blocks.get(&near) == Some(&head)
            && w.blocks.get(&far) == Some(&stone)
    });

    place(&mut bot, &mut world, source, "air");
    play_until(&mut bot, &mut world, |w| {
        w.block_events.contains(&(piston, 1, 5))
            && w.sounds.contains(&contract)
            && w.blocks.get(&piston) == Some(&back)
            && w.blocks.get(&near) == Some(&stone)
            && w.blocks.get(&far) == Some(&air)
    });

    place(&mut bot, &mut world, source, "redstone_block");
    play_until(&mut bot, &mut world, |w| {
        w.blocks.get(&near) == Some(&head) && w.blocks.get(&far) == Some(&stone)
    });
    dig(&mut bot, near, 1);
    play_until(&mut bot, &mut world, |w| {
        w.blocks.get(&piston) == Some(&air) && w.blocks.get(&near) == Some(&air)
    });

    drop(bot);
    stopper.stop();
    running.join().unwrap().unwrap();
}

#[test]
fn tnt_explodes_hurts_and_leaves_drops() {
    let data_dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../reference/vanilla-data");
    if !std::path::Path::new(data_dir).join("data").is_dir() {
        eprintln!("reference/vanilla-data не найден, тест пропущен");
        return;
    }
    let report = |name: &str| -> serde_json::Value {
        let text = std::fs::read_to_string(format!("{data_dir}/reports/{name}")).unwrap();
        serde_json::from_str(&text).unwrap()
    };
    let (blocks, registries) = (report("blocks.json"), report("registries.json"));
    let state = |name: &str| {
        let states = blocks[name]["states"].as_array().unwrap();
        let fits = |s: &&serde_json::Value| s["default"] == true;
        states.iter().find(fits).unwrap()["id"].as_i64().unwrap() as i32
    };
    let entry = |registry: &str, name: &str| {
        registries[registry]["entries"][name]["protocol_id"]
            .as_i64()
            .unwrap() as i32
    };
    let air = state("minecraft:air");
    let tnt = entry("minecraft:entity_type", "minecraft:tnt");
    let hiss = entry("minecraft:sound_event", "minecraft:entity.tnt.primed");
    let cobblestone = entry("minecraft:item", "minecraft:cobblestone");
    let flint = entry("minecraft:item", "minecraft:flint_and_steel");

    let server = Server::bind(Config {
        address: "127.0.0.1:0".into(),
        data_dir: data_dir.into(),
        seed: Some(12345),
        view_distance: VIEW,
        simulation_distance: 2,
        random_tick_speed: Some(0),
        ..Config::default()
    })
    .unwrap();
    let address = server.address();
    let stopper = server.stopper();
    let console = server.console();
    let running = std::thread::spawn(move || server.run());

    let mut bot = Bot::join(address, "Blaster");
    bot.expect(ids::play_cb::LOGIN);
    let mut world = new_world();
    play_until(&mut bot, &mut world, |w| {
        w.loaded.len() == visible((0, 0)).len()
    });
    bot.send(Writer::packet(ids::play_sb::PLAYER_LOADED));
    assert!(console.run("op Blaster"));
    answer(&mut bot, &mut world, "chat.type.admin");
    let mode = "commands.gamemode.success.self";
    done(&mut bot, &mut world, "gamemode survival", mode);
    let [x, y, z] = world.spawn.map(|v| v.floor() as i32);
    let place = |bot: &mut Bot, world: &mut World, at: (i32, i32, i32), block: &str| {
        let line = format!("setblock {} {} {} {block}", at.0, at.1, at.2);
        done(bot, world, &line, "commands.setblock.success");
    };
    let (first, second) = ((x + 3, y + 1, z), (x + 3, y + 1, z + 3));
    for (tx, ty, tz) in [first, second] {
        place(&mut bot, &mut world, (tx, ty - 1, tz), "stone");
        place(&mut bot, &mut world, (tx, ty, tz), "tnt");
    }
    let lit = |w: &World| w.kinds.values().filter(|&&kind| kind == tnt).count();
    place(&mut bot, &mut world, (x + 4, y + 1, z), "redstone_block");
    play_until(&mut bot, &mut world, |w| {
        w.blocks.get(&first) == Some(&air)
            && w.sounds.contains(&hiss)
            && w.data.iter().any(|(&(_, field), &v)| field == 8 && v == 80)
    });
    assert_eq!(lit(&world), 1);

    // первый взрыв задевает камень под динамитом, игрока и соседний динамит
    play_until(&mut bot, &mut world, |w| !w.blasts.is_empty());
    assert_eq!(world.blasts[0].0, 4.0);
    assert!(world.blasts[0].1 > 0 && world.blasts[0].2);
    let below = (first.0, first.1 - 1, first.2);
    play_until(&mut bot, &mut world, |w| {
        w.blocks.get(&below) == Some(&air)
            && w.health < 20.0
            && w.items.values().any(|&(item, _)| item == cobblestone)
    });
    play_until(&mut bot, &mut world, |w| {
        w.blocks.get(&second) == Some(&air) && w.blasts.len() == 2
    });
    assert_eq!(lit(&world), 2);

    // огниво взводит динамит щелчком
    done(&mut bot, &mut world, "gamemode creative", mode);
    let third = (x - 2, y + 1, z);
    place(
        &mut bot,
        &mut world,
        (third.0, third.1 - 1, third.2),
        "stone",
    );
    place(&mut bot, &mut world, third, "tnt");
    creative_slot(&mut bot, 36, flint, 1);
    hold_slot(&mut bot, 0);
    click_top(&mut bot, third, 7);
    play_until(&mut bot, &mut world, |w| {
        w.blocks.get(&third) == Some(&air) && lit(w) == 3
    });

    // якорь возрождения вне Нижнего мира взрывается с силой кровати
    let anchor = (x - 2, y + 1, z + 3);
    place(&mut bot, &mut world, anchor, "respawn_anchor[charges=1]");
    click_top(&mut bot, anchor, 8);
    play_until(&mut bot, &mut world, |w| {
        w.blocks.get(&anchor) != Some(&state("minecraft:respawn_anchor"))
            && w.blasts.iter().any(|b| b.0 == 5.0)
    });

    drop(bot);
    stopper.stop();
    running.join().unwrap().unwrap();
}

/// Замер прогрузки в полете на элитрах: сколько проходит от появления чанка в поле зрения до его
/// получения. Запуск: `cargo test --release -p column-server --test join flight -- --ignored
/// --nocapture`.
#[test]
#[ignore]
fn flight_latency() {
    // DATA=путь позволяет мерить на данных с быстрого диска
    let data_dir = std::env::var("DATA").unwrap_or_else(|_| {
        concat!(env!("CARGO_MANIFEST_DIR"), "/../../reference/vanilla-data").into()
    });
    if !std::path::Path::new(&data_dir).join("data").is_dir() {
        eprintln!("reference/vanilla-data не найден, тест пропущен");
        return;
    }
    const FAR: i32 = 10;
    // блоков в секунду и сколько лететь
    let speed: f64 = std::env::var("SPEED").map_or(33.0, |v| v.parse().unwrap());
    let seconds: f64 = std::env::var("SECONDS").map_or(30.0, |v| v.parse().unwrap());
    // для сравнения: LOOKAHEAD=0 выключает запас по курсу
    let lookahead =
        std::env::var("LOOKAHEAD").map_or(Config::default().lookahead, |v| v.parse().unwrap());
    let threads =
        std::env::var("THREADS").map_or(Config::default().threads, |v| v.parse().unwrap());
    let server = Server::bind(Config {
        address: "127.0.0.1:0".into(),
        data_dir: data_dir.as_str().into(),
        seed: Some(12345),
        view_distance: FAR,
        lookahead,
        threads,
        // PROFILE=1 печатает долгие тики сервера
        profile: std::env::var_os("PROFILE").is_some(),
        ..Config::default()
    })
    .unwrap();
    let address = server.address();
    let stopper = server.stopper();
    let running = std::thread::spawn(move || server.run());

    let seen = |center: (i32, i32), (x, z): (i32, i32)| {
        let gap = |a: i32, b: i32| i64::from(a.abs_diff(b).saturating_sub(1));
        let (dx, dz) = (gap(center.0, x), gap(center.1, z));
        dx * dx + dz * dz < i64::from(FAR) * i64::from(FAR)
    };
    let joining = Instant::now();
    let mut bot = Bot::join(address, "Flyer");
    bot.expect(ids::play_cb::LOGIN);
    let mut w = Writer::packet(ids::play_sb::CLIENT_INFORMATION);
    w.string("ru_ru");
    w.i8(FAR as i8);
    w.varint(0);
    w.bool(true);
    w.u8(0x7F);
    w.varint(1);
    w.bool(false);
    w.bool(true);
    w.varint(0);
    bot.send(w);
    // разбор пакетов общим ботом тут лишний: нужны только место и номера чанков
    let receive = |bot: &mut Bot| -> (i32, Vec<u8>) {
        let (id, body) = bot.recv();
        let mut r = Reader::new(&body);
        match id {
            ids::play_cb::CHUNK_BATCH_FINISHED => {
                let mut w = Writer::packet(ids::play_sb::CHUNK_BATCH_RECEIVED);
                w.f32(64.0);
                bot.send(w);
            }
            ids::play_cb::KEEP_ALIVE => {
                let mut w = Writer::packet(ids::play_sb::KEEP_ALIVE);
                w.i64(r.i64().unwrap());
                bot.send(w);
            }
            _ => {}
        }
        (id, body)
    };
    let chunk_of_packet = |body: &[u8]| {
        let mut r = Reader::new(body);
        (r.i32().unwrap(), r.i32().unwrap())
    };
    let mut start = None;
    let mut loaded = BTreeSet::new();
    loop {
        let (id, body) = receive(&mut bot);
        match id {
            ids::play_cb::PLAYER_POSITION => {
                let mut r = Reader::new(&body);
                let teleport = r.varint().unwrap();
                start = Some([r.f64().unwrap(), r.f64().unwrap(), r.f64().unwrap()]);
                let mut w = Writer::packet(ids::play_sb::ACCEPT_TELEPORTATION);
                w.varint(teleport);
                bot.send(w);
            }
            ids::play_cb::LEVEL_CHUNK_WITH_LIGHT => {
                loaded.insert(chunk_of_packet(&body));
            }
            _ => {}
        }
        let Some([x, _, z]) = start else {
            continue;
        };
        let center = ((x.floor() as i32) >> 4, (z.floor() as i32) >> 4);
        let whole = (center.0 - FAR - 1..=center.0 + FAR + 1)
            .flat_map(|x| (center.1 - FAR - 1..=center.1 + FAR + 1).map(move |z| (x, z)));
        if whole
            .filter(|&p| seen(center, p))
            .all(|p| loaded.contains(&p))
        {
            break;
        }
    }
    println!(
        "вход: {} чанков за {:.2} с",
        loaded.len(),
        joining.elapsed().as_secs_f64()
    );
    let mut start: [f64; 3] = start.unwrap();
    start[1] += 60.0;

    let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let mut wire = bot.output.try_clone().unwrap();
    let threshold = bot.threshold;
    let began = Instant::now();
    let stop = done.clone();
    let mover = std::thread::spawn(move || {
        let mut step = 0u32;
        while !stop.load(std::sync::atomic::Ordering::Relaxed) {
            let t = f64::from(step) * 0.05;
            let mut w = Writer::packet(ids::play_sb::MOVE_PLAYER_POS);
            for v in [start[0] + speed * t, start[1], start[2]] {
                w.f64(v);
            }
            w.u8(0);
            wire.write_all(&frame::encode(&w.into_vec(), threshold))
                .expect("отправка");
            step += 1;
            std::thread::sleep((Duration::from_millis(50) * step).saturating_sub(began.elapsed()));
        }
    });

    let center = |x: f64| (x.floor() as i32) >> 4;
    let row = center(start[2]);
    let first = center(start[0]);
    let last = center(start[0] + speed * seconds);
    // полученное при входе на месте с самого начала
    let mut got: BTreeMap<(i32, i32), f64> = loaded.iter().map(|&p| (p, 0.0)).collect();
    // когда сервер сообщил о переходе игрока в следующий чанк
    let mut moved = BTreeMap::new();
    while began.elapsed().as_secs_f64() < seconds + 2.0 {
        let (id, body) = receive(&mut bot);
        let at = began.elapsed().as_secs_f64();
        if id == ids::play_cb::LEVEL_CHUNK_WITH_LIGHT {
            got.entry(chunk_of_packet(&body)).or_insert(at);
        } else if id == ids::play_cb::SET_CHUNK_CACHE_CENTER {
            moved
                .entry(Reader::new(&body).varint().unwrap())
                .or_insert(at);
        }
    }
    done.store(true, std::sync::atomic::Ordering::Relaxed);
    mover.join().unwrap();

    // ждут от мгновения, когда чанк впервые попал в поле зрения летящего
    let mut waits = Vec::new();
    // из них ушло на сеть и очередь после того, как сервер увидел переход
    let mut served = Vec::new();
    let mut missing = 0;
    for x in first - FAR - 1..=last + FAR + 1 {
        for z in row - FAR - 1..=row + FAR + 1 {
            if seen((first, row), (x, z)) {
                continue;
            }
            let Some(entered) = (first..=last).find(|&c| seen((c, row), (x, z))) else {
                continue;
            };
            let at = (f64::from(entered * 16) - start[0]) / speed;
            match got.get(&(x, z)) {
                Some(&received) => {
                    waits.push((received - at).max(0.0) * 1000.0);
                    if let Some(&seen_at) = moved.get(&entered) {
                        served.push((received - seen_at).max(0.0) * 1000.0);
                    }
                }
                // не дошедшие за две секунды после конца полета
                None if at < seconds => missing += 1,
                None => {}
            }
        }
    }
    println!("чанков {}, не пришло {missing}", waits.len());
    // сколько чанков по курсу (полоса в пять) уже на месте в каждый миг; дальше вида не видно
    let mut ahead: Vec<i32> = (0..(seconds * 20.0) as u32)
        .map(|step| {
            let t = f64::from(step) * 0.05;
            let at = center(start[0] + speed * t);
            let here =
                |k: i32| (-2..=2).all(|dz| got.get(&(at + k, row + dz)).is_some_and(|&r| r <= t));
            (0..=FAR).find(|&k| !here(k)).unwrap_or(FAR + 1)
        })
        .collect();
    let holes = |near: i32| {
        let count = ahead.iter().filter(|&&k| k < near).count();
        count as f64 * 100.0 / ahead.len() as f64
    };
    let (close, visible) = (holes(5), holes(FAR));
    ahead.sort_unstable();
    let part = |share: f64| ahead[((ahead.len() - 1) as f64 * share) as usize];
    println!(
        "по курсу загружено чанков: худшее {}, 5% {}, половина {}; пустота ближе 5 чанков {close:.1}% времени, в поле зрения {visible:.1}%",
        part(0.0),
        part(0.05),
        part(0.5)
    );
    for (name, list) in [
        ("ожидание", &mut waits),
        ("от перехода на сервере", &mut served),
    ] {
        list.sort_by(f64::total_cmp);
        let part = |share: f64| list[((list.len() - 1) as f64 * share) as usize];
        println!(
            "{name}, мс: половина {:.0}, 95% {:.0}, 99% {:.0}, худшее {:.0}",
            part(0.5),
            part(0.95),
            part(0.99),
            part(1.0)
        );
    }

    drop(bot);
    stopper.stop();
    running.join().unwrap().unwrap();
}

#[test]
fn game_rules_change_the_world() {
    let data_dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../reference/vanilla-data");
    if !std::path::Path::new(data_dir).join("data").is_dir() {
        eprintln!("reference/vanilla-data не найден, тест пропущен");
        return;
    }
    let dir = std::env::temp_dir().join(format!("column-rules-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let server = Server::bind(Config {
        address: "127.0.0.1:0".into(),
        data_dir: data_dir.into(),
        seed: Some(12345),
        view_distance: VIEW,
        simulation_distance: 2,
        world_dir: Some(dir.clone()),
        ..Config::default()
    })
    .unwrap();
    let address = server.address();
    let console = server.console();
    let running = std::thread::spawn(move || server.run());

    let mut bot = Bot::join(address, "Ruler");
    bot.expect(ids::play_cb::LOGIN);
    let mut world = new_world();
    play_until(&mut bot, &mut world, |w| {
        w.loaded.len() == visible((0, 0)).len()
    });
    assert!(console.run("op Ruler"));
    answer(
        &mut bot,
        &mut world,
        "chat.type.admin(Server, commands.op.success(Ruler))",
    );

    command(&mut bot, "gamerule keep_inventory");
    let said = answer(&mut bot, &mut world, "commands.gamerule.query");
    assert_eq!(said, "commands.gamerule.query(keep_inventory, false)");
    command(&mut bot, "gamerule minecraft:keep_inventory true");
    let said = answer(&mut bot, &mut world, "commands.gamerule.set");
    assert_eq!(said, "commands.gamerule.set(keep_inventory, true)");

    command(&mut bot, "difficulty hard");
    answer(
        &mut bot,
        &mut world,
        "commands.difficulty.success(options.difficulty.hard)",
    );
    play_until(&mut bot, &mut world, |w| w.difficulty == 3);
    command(&mut bot, "difficulty hard");
    answer(
        &mut bot,
        &mut world,
        "commands.difficulty.failure(options.difficulty.hard)",
    );

    // окно правил у клиента: сначала правка, потом просьба прислать значения
    let mut w = Writer::packet(ids::play_sb::SET_GAME_RULE);
    w.varint(2);
    for (name, value) in [("random_tick_speed", "12"), ("advance_time", "false")] {
        w.string(&format!("minecraft:{name}"));
        w.string(value);
    }
    bot.send(w);
    answer(
        &mut bot,
        &mut world,
        "commands.gamerule.set(random_tick_speed, 12)",
    );
    let mut w = Writer::packet(ids::play_sb::CLIENT_COMMAND);
    w.varint(2);
    bot.send(w);
    play_until(&mut bot, &mut world, |w| !w.rules.is_empty());
    assert_eq!(world.rules["minecraft:advance_time"], "false");
    assert_eq!(world.rules["minecraft:keep_inventory"], "true");

    let stone = ids_from_reports(data_dir).stone_item;
    hold(&mut bot, stone);
    command(&mut bot, "kill");
    play_until(&mut bot, &mut world, |w| {
        !w.deaths.is_empty() && w.health == 0.0
    });
    let mut w = Writer::packet(ids::play_sb::CLIENT_COMMAND);
    w.varint(0);
    bot.send(w);
    play_until(&mut bot, &mut world, |w| {
        w.respawned == 1 && w.health == 20.0
    });
    assert_eq!(world.inventory[36], Some((stone, 1)));
    // листва рядом может ронять саженцы сама, камень мог выпасть только из инвентаря
    assert!(world.items.values().all(|&(item, _)| item != stone));

    assert!(console.run("stop"));
    running.join().unwrap().unwrap();

    let saved = column_storage::WorldDir::open(&dir).unwrap();
    let rules = saved.game_rules().unwrap();
    let rule = |name: &str| {
        let id = format!("minecraft:{name}");
        rules.iter().find(|r| r.0 == id).map(|r| r.1)
    };
    use column_storage::RuleValue::{Flag, Number};
    assert_eq!(rule("keep_inventory"), Some(Flag(true)));
    assert_eq!(rule("random_tick_speed"), Some(Number(12)));
    assert_eq!(rule("advance_time"), Some(Flag(false)));
    assert_eq!(saved.level().unwrap().unwrap().difficulty, 3);
    drop(saved);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn dropped_items_survive_unloading_and_restart() {
    let data_dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../reference/vanilla-data");
    if !std::path::Path::new(data_dir).join("data").is_dir() {
        eprintln!("reference/vanilla-data не найден, тест пропущен");
        return;
    }
    // `WORLD_KEEP=<каталог>` оставляет мир для `ORACLE_ONLY=entities`
    let keep = std::env::var_os("WORLD_KEEP").map(std::path::PathBuf::from);
    let dir = keep.clone().unwrap_or_else(|| {
        std::env::temp_dir().join(format!("column-dropped-{}", std::process::id()))
    });
    let _ = std::fs::remove_dir_all(&dir);
    let start = |world_dir: std::path::PathBuf| {
        let server = Server::bind(Config {
            address: "127.0.0.1:0".into(),
            data_dir: data_dir.into(),
            seed: Some(12345),
            view_distance: VIEW,
            random_tick_speed: Some(0),
            world_dir: Some(world_dir),
            ..Config::default()
        })
        .unwrap();
        let address = server.address();
        let console = server.console();
        let running = std::thread::spawn(move || server.run());
        // лишние существа мешали бы считать: спавн выключаем раньше, чем кто-то вошел
        assert!(console.run("gamerule spawn_mobs false"));
        let mut bot = Bot::join(address, "Hoarder");
        bot.expect(ids::play_cb::LOGIN);
        let mut world = new_world();
        play_until(&mut bot, &mut world, |w| {
            w.loaded.len() == visible(chunk_of(w.spawn)).len()
        });
        (console, running, bot, world)
    };
    let stone = ids_from_reports(data_dir).stone_item;
    let lies = move |w: &World| w.items.values().any(|&s| s == (stone, 1));

    let (console, running, mut bot, mut world) = start(dir.clone());
    assert!(console.run("op Hoarder"));
    answer(&mut bot, &mut world, "chat.type.admin");
    let home = world.spawn;
    let [x, y, z] = home.map(|v| v.floor() as i32);
    let floor = format!(
        "fill {} {} {} {} {} {} stone",
        x - 3,
        y - 1,
        z - 3,
        x + 3,
        y - 1,
        z + 3
    );
    done(&mut bot, &mut world, &floor, "commands.fill.success");
    hold(&mut bot, stone);
    throw(&mut bot, false);
    play_until(&mut bot, &mut world, lies);

    // Чанк с предметом выгружается и читается обратно.
    let away = format!("tp Hoarder {} {} {z}", x + 400, y + 60);
    let back = format!("tp Hoarder {x} {y} {z}");
    let far = |w: &World| !w.loaded.contains(&chunk_of(home)) && w.entities.is_empty();
    assert!(console.run(&away));
    play_until(&mut bot, &mut world, far);
    assert!(console.run(&back));
    play_until(&mut bot, &mut world, lies);
    // взведенный динамит уходит на диск вместе с предметом
    for (dz, block) in [(2, "redstone_block"), (3, "tnt")] {
        let place = format!("setblock {} {y} {} {block}", x + 3, z + dz);
        done(&mut bot, &mut world, &place, "commands.setblock.success");
    }
    let cow = format!("summon cow {} {y} {z} {{NoAI:1b,Health:7f}}", x - 2);
    done(&mut bot, &mut world, &cow, "commands.summon.success");
    play_until(&mut bot, &mut world, |w| w.entities.len() == 3);
    assert!(console.run(&away));
    play_until(&mut bot, &mut world, far);
    assert!(console.run("stop"));
    running.join().unwrap().unwrap();
    drop(bot);

    let mut files = column_storage::EntityFiles::new(
        column_storage::WorldDir::open(&dir)
            .unwrap()
            .entity_dir(&column_worldgen::dimension::Dimension::OVERWORLD),
    );
    let (cx, cz) = chunk_of(home);
    let mut saved: Vec<String> = (-2..=2)
        .flat_map(|dx| (-2..=2).map(move |dz| (cx + dx, cz + dz)))
        .flat_map(|pos| files.read(pos).unwrap())
        .filter_map(|record| Some(record.get("id")?.as_str()?.to_string()))
        // вагонетки из шахты под точкой появления поставила генерация
        .filter(|id| id != "minecraft:chest_minecart")
        .collect();
    saved.sort();
    assert_eq!(saved, ["minecraft:cow", "minecraft:item", "minecraft:tnt"]);

    let (console, running, mut bot, mut world) = start(dir.clone());
    // без взрыва: предмет должен уцелеть
    assert!(console.run("gamerule tnt_explodes false"));
    assert!(console.run(&back));
    play_until(&mut bot, &mut world, |w| lies(w) && w.entities.len() == 3);
    // корова вернулась на то же место и с тем же здоровьем (поле 9)
    let cow = spot(&mut bot, &mut world, "minecraft:cow");
    assert_eq!(world.entities[&cow][1], f64::from(y));
    play_until(&mut bot, &mut world, |w| w.data.get(&(cow, 9)) == Some(&7));
    assert!(console.run("stop"));
    running.join().unwrap().unwrap();
    if keep.is_none() {
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[test]
fn experience_is_lost_with_the_owner_and_picked_up_again() {
    let data_dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../reference/vanilla-data");
    if !std::path::Path::new(data_dir).join("data").is_dir() {
        eprintln!("reference/vanilla-data не найден, тест пропущен");
        return;
    }
    let server = Server::bind(Config {
        address: "127.0.0.1:0".into(),
        data_dir: data_dir.into(),
        seed: Some(12345),
        view_distance: VIEW,
        random_tick_speed: Some(0),
        ..Config::default()
    })
    .unwrap();
    let address = server.address();
    let stopper = server.stopper();
    let console = server.console();
    let running = std::thread::spawn(move || server.run());

    let mut bot = Bot::join(address, "Digger");
    bot.expect(ids::play_cb::LOGIN);
    let mut world = new_world();
    play_until(&mut bot, &mut world, |w| {
        w.loaded.len() == visible((0, 0)).len()
    });
    assert!(console.run("op Digger"));
    answer(&mut bot, &mut world, "chat.type.admin");
    let [x, y, z] = world.spawn.map(|v| v.floor() as i32);
    // две площадки: у появления и там, где игрок погибнет
    for (from, to) in [(x - 3, x + 3), (x + 12, x + 18)] {
        let floor = format!(
            "fill {from} {} {} {to} {} {} stone",
            y - 1,
            z - 3,
            y - 1,
            z + 3
        );
        done(&mut bot, &mut world, &floor, "commands.fill.success");
        command(
            &mut bot,
            &format!("fill {from} {y} {} {to} {} {} air", z - 3, y + 3, z + 3),
        );
    }
    let done_with = |bot: &mut Bot, world: &mut World, line: &str, reply: &str| {
        command(bot, line);
        assert_eq!(answer(bot, world, "commands.experience"), reply);
    };
    done_with(
        &mut bot,
        &mut world,
        "xp add @s 10 levels",
        "commands.experience.add.levels.success.single(10, Digger)",
    );
    play_until(&mut bot, &mut world, |w| w.level == 10);
    done_with(
        &mut bot,
        &mut world,
        "experience query @s levels",
        "commands.experience.query.levels(Digger, 10)",
    );
    done_with(
        &mut bot,
        &mut world,
        "xp set @s 100 points",
        "commands.experience.set.points.invalid",
    );

    done(
        &mut bot,
        &mut world,
        "gamemode survival",
        "commands.gamemode.success.self",
    );
    let far = [f64::from(x) + 15.5, f64::from(y), f64::from(z) + 0.5];
    let away = format!("tp Digger {} {y} {}", far[0], far[2]);
    assert!(console.run(&away));
    play_until(&mut bot, &mut world, |w| w.spawn == far);
    command(&mut bot, "kill");
    play_until(&mut bot, &mut world, |w| {
        !w.deaths.is_empty() && w.health == 0.0
    });
    let mut w = Writer::packet(ids::play_sb::CLIENT_COMMAND);
    w.varint(0);
    bot.send(w);
    play_until(&mut bot, &mut world, |w| {
        w.respawned == 1 && w.health == 20.0 && w.level == 0
    });

    // осталось 70 очков из десяти уровней: это пятый уровень
    assert!(console.run(&away));
    play_until(&mut bot, &mut world, |w| w.level == 5 && w.total == 70);

    // алмазная руда под киркой отдает еще от трех до семи
    let ids_ = ids_from_reports(data_dir);
    let pickaxe = ids_.diamond_pickaxe;
    done(
        &mut bot,
        &mut world,
        "gamemode creative",
        "commands.gamemode.success.self",
    );
    creative_slot(&mut bot, 36, pickaxe, 1);
    done(
        &mut bot,
        &mut world,
        "gamemode survival",
        "commands.gamemode.success.self",
    );
    let ore = (x + 16, y, z);
    let place = format!("setblock {} {y} {z} diamond_ore", x + 16);
    done(&mut bot, &mut world, &place, "commands.setblock.success");
    mine(&mut bot, 0, ore, 1);
    std::thread::sleep(Duration::from_millis(700));
    mine(&mut bot, 2, ore, 2);
    play_until(&mut bot, &mut world, |w| (73..=77).contains(&w.total));

    drop(bot);
    stopper.stop();
    running.join().unwrap().unwrap();
}

/// Строки лицевой стороны из присланных данных таблички.
fn sign_lines(world: &World, pos: (i32, i32, i32)) -> Vec<String> {
    let Some((_, data)) = world.block_entities.get(&pos) else {
        return Vec::new();
    };
    let Some(Tag::List(lines)) = data.get("front_text").and_then(|t| t.get("messages")) else {
        return Vec::new();
    };
    lines
        .iter()
        .map(|l| l.as_str().unwrap_or_default().to_string())
        .collect()
}

fn type_sign(bot: &mut Bot, (x, y, z): (i32, i32, i32), lines: [&str; 4]) {
    let mut w = Writer::packet(ids::play_sb::SIGN_UPDATE);
    w.position(x, y, z);
    w.bool(true);
    for line in lines {
        w.string(line);
    }
    bot.send(w);
}

#[test]
fn signs_take_text_dye_and_wax_and_keep_them() {
    let data_dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../reference/vanilla-data");
    if !std::path::Path::new(data_dir).join("data").is_dir() {
        eprintln!("reference/vanilla-data не найден, тест пропущен");
        return;
    }
    let dir = std::env::temp_dir().join(format!("column-signs-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let ids_ = ids_from_reports(data_dir);
    let start = || {
        let server = Server::bind(Config {
            address: "127.0.0.1:0".into(),
            data_dir: data_dir.into(),
            world_dir: Some(dir.clone()),
            seed: Some(12345),
            view_distance: VIEW,
            random_tick_speed: Some(0),
            ..Config::default()
        })
        .unwrap();
        let address = server.address();
        let stopper = server.stopper();
        let console = server.console();
        let running = std::thread::spawn(move || server.run());
        let mut bot = Bot::join(address, "Writer");
        bot.expect(ids::play_cb::LOGIN);
        let mut world = new_world();
        play_until(&mut bot, &mut world, |w| {
            w.loaded.len() == visible((0, 0)).len()
        });
        bot.send(Writer::packet(ids::play_sb::PLAYER_LOADED));
        (bot, world, console, stopper, running)
    };

    let (mut bot, mut world, console, stopper, running) = start();
    assert!(console.run("op Writer"));
    answer(&mut bot, &mut world, "chat.type.admin");
    let [x, y, z] = world.spawn.map(|v| v.floor() as i32);
    let floor = format!(
        "fill {} {} {} {} {} {} stone",
        x - 3,
        y - 1,
        z - 3,
        x + 3,
        y - 1,
        z + 3
    );
    done(&mut bot, &mut world, &floor, "commands.fill.success");
    command(
        &mut bot,
        &format!(
            "fill {} {y} {} {} {} {} air",
            x - 3,
            z - 3,
            x + 3,
            y + 3,
            z + 3
        ),
    );
    stand_at(
        &mut bot,
        [f64::from(x) + 0.5, f64::from(y), f64::from(z) + 0.5],
    );
    for (slot, item) in [
        ids_.oak_sign,
        ids_.red_dye,
        ids_.glow_ink_sac,
        ids_.honeycomb,
    ]
    .into_iter()
    .enumerate()
    {
        creative_slot(&mut bot, 36 + slot as i16, item, 1);
    }

    // поставленная табличка сразу открывает окно
    let sign = (x + 2, y, z);
    hold_slot(&mut bot, 0);
    click_top(&mut bot, (x + 2, y - 1, z), 1);
    play_until(&mut bot, &mut world, |w| w.editor == Some((sign, true)));
    type_sign(&mut bot, sign, ["Привет", "\u{a7}ared", "", "x"]);
    play_until(&mut bot, &mut world, |w| {
        sign_lines(w, sign) == ["Привет", "red", "", "x"]
    });
    // окно закрыто: вторая правка не принимается
    type_sign(&mut bot, sign, ["чужое", "", "", ""]);

    let front = |w: &World, name: &str| {
        let data = w.block_entities.get(&sign)?;
        data.1.get("front_text")?.get(name).cloned()
    };
    hold_slot(&mut bot, 1);
    click_top(&mut bot, sign, 2);
    play_until(&mut bot, &mut world, |w| {
        front(w, "color") == Some(Tag::String("red".into()))
    });
    hold_slot(&mut bot, 2);
    click_top(&mut bot, sign, 3);
    play_until(&mut bot, &mut world, |w| {
        front(w, "has_glowing_text") == Some(Tag::Byte(1))
    });
    assert_eq!(sign_lines(&world, sign)[0], "Привет");

    // пустой рукой окно открывается снова, а после воска уже нет
    world.editor = None;
    hold_slot(&mut bot, 4);
    click_top(&mut bot, sign, 4);
    play_until(&mut bot, &mut world, |w| w.editor == Some((sign, true)));
    type_sign(&mut bot, sign, ["Привет", "мир", "", ""]);
    play_until(&mut bot, &mut world, |w| {
        sign_lines(w, sign) == ["Привет", "мир", "", ""]
    });
    hold_slot(&mut bot, 3);
    click_top(&mut bot, sign, 5);
    play_until(&mut bot, &mut world, |w| {
        let data = w.block_entities.get(&sign);
        data.is_some_and(|d| d.1.get("is_waxed") == Some(&Tag::Byte(1)))
    });
    world.editor = None;
    hold_slot(&mut bot, 4);
    click_top(&mut bot, sign, 6);
    play_until(&mut bot, &mut world, |w| w.acks.contains(&6));
    assert_eq!(world.editor, None);
    drop(bot);
    stopper.stop();
    running.join().unwrap().unwrap();

    // после перезапуска текст приходит вместе с чанком
    let (bot, world, _, stopper, running) = start();
    let chunk = &world.packets[&(sign.0 >> 4, sign.2 >> 4)];
    for word in ["Привет", "мир"] {
        assert!(
            chunk.windows(word.len()).any(|w| w == word.as_bytes()),
            "в чанке нет строки {word}"
        );
    }
    drop(bot);
    stopper.stop();
    running.join().unwrap().unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn give_and_clear_change_the_inventory() {
    let data_dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../reference/vanilla-data");
    if !std::path::Path::new(data_dir).join("data").is_dir() {
        eprintln!("reference/vanilla-data не найден, тест пропущен");
        return;
    }
    let server = Server::bind(Config {
        address: "127.0.0.1:0".into(),
        data_dir: data_dir.into(),
        seed: Some(12345),
        view_distance: VIEW,
        random_tick_speed: Some(0),
        ..Config::default()
    })
    .unwrap();
    let address = server.address();
    let stopper = server.stopper();
    let console = server.console();
    let running = std::thread::spawn(move || server.run());
    let ids_ = ids_from_reports(data_dir);

    let mut bot = Bot::join(address, "Taker");
    bot.expect(ids::play_cb::LOGIN);
    let mut world = new_world();
    play_until(&mut bot, &mut world, |w| {
        w.loaded.len() == visible((0, 0)).len()
    });
    assert!(console.run("op Taker"));
    answer(&mut bot, &mut world, "chat.type.admin");
    let mut ask = |line: &str, reply: &str, world: &mut World| {
        command(&mut bot, line);
        let got = answer(&mut bot, world, reply.split('(').next().unwrap());
        assert_eq!(got, reply, "{line}");
    };

    ask(
        "give @s stone 70",
        "commands.give.success.single(70, chat.square_brackets(block.minecraft.stone), Taker)",
        &mut world,
    );
    ask(
        "give @s diamond_sword 101",
        "commands.give.failed.toomanyitems(100, chat.square_brackets(item.minecraft.diamond_sword))",
        &mut world,
    );
    ask(
        "clear @s stone 0",
        "commands.clear.test.single(70, Taker)",
        &mut world,
    );
    ask(
        "clear @s stone 66",
        "commands.clear.success.single(66, Taker)",
        &mut world,
    );
    ask(
        "clear",
        "commands.clear.success.single(4, Taker)",
        &mut world,
    );
    ask(
        "clear @s #minecraft:planks",
        "clear.failed.single(Taker)",
        &mut world,
    );
    ask(
        "give @s oak_planks 3",
        "commands.give.success.single(3, chat.square_brackets(block.minecraft.oak_planks), Taker)",
        &mut world,
    );
    let planks = ids_.oak_planks;
    play_until(&mut bot, &mut world, |w| {
        w.inventory.get(36) == Some(&Some((planks, 3)))
    });
    command(&mut bot, "clear @s #minecraft:planks");
    play_until(&mut bot, &mut world, |w| w.inventory.get(36) == Some(&None));

    drop(bot);
    stopper.stop();
    running.join().unwrap().unwrap();
}

/// Причина, по которой не пустили во входе, текстом JSON.
fn refused(address: SocketAddr, name: &str) -> String {
    let mut bot = Bot::connect(address, 2);
    let mut w = Writer::packet(ids::login_sb::HELLO);
    w.string(name);
    w.uuid(0);
    bot.send(w);
    let body = bot.expect(ids::login_cb::LOGIN_DISCONNECT);
    Reader::new(&body).string(1 << 16).unwrap().to_string()
}

/// Пропускает все до отключения и отдает его причину.
fn kicked(bot: &mut Bot) -> String {
    let started = Instant::now();
    loop {
        assert!(started.elapsed() < Duration::from_secs(30), "не выгнали");
        let (id, body) = bot.recv();
        if id == ids::play_cb::DISCONNECT {
            return component(&body);
        }
    }
}

fn entered(address: SocketAddr, name: &str) -> Bot {
    let mut bot = Bot::join(address, name);
    bot.expect(ids::play_cb::LOGIN);
    bot
}

#[test]
fn whitelist_and_bans_keep_players_out() {
    let data_dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../reference/vanilla-data");
    if !std::path::Path::new(data_dir).join("data").is_dir() {
        eprintln!("reference/vanilla-data не найден, тест пропущен");
        return;
    }
    let dir = std::env::temp_dir().join(format!("column-lists-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let properties = dir.join("server.properties");
    std::fs::write(&properties, "motd=Test\nwhite-list=false\n").unwrap();
    let server = Server::bind(Config {
        address: "127.0.0.1:0".into(),
        data_dir: data_dir.into(),
        seed: Some(12345),
        view_distance: 2,
        random_tick_speed: Some(0),
        lists_dir: Some(dir.clone()),
        properties_file: Some(properties.clone()),
        enforce_whitelist: true,
        ..Config::default()
    })
    .unwrap();
    let address = server.address();
    let stopper = server.stopper();
    let console = server.console();
    let running = std::thread::spawn(move || server.run());
    let read = |name: &str| std::fs::read_to_string(dir.join(name)).unwrap();

    let mut admin = entered(address, "Admin");
    let mut world = new_world();
    assert!(console.run("op Admin"));
    answer(&mut admin, &mut world, "chat.type.admin");
    let ask = |admin: &mut Bot, world: &mut World, line: &str, reply: &str| {
        command(admin, line);
        let got = answer(admin, world, reply.split('(').next().unwrap());
        assert_eq!(got, reply, "{line}");
    };

    // оператор проходит по списку без записи, но `enforce-whitelist` выгнал бы и его
    ask(
        &mut admin,
        &mut world,
        "whitelist add Admin",
        "commands.whitelist.add.success(Admin)",
    );
    ask(
        &mut admin,
        &mut world,
        "whitelist on",
        "commands.whitelist.enabled",
    );
    assert!(read("server.properties").contains("motd=Test\nwhite-list=true"));
    assert!(refused(address, "Guest").contains("multiplayer.disconnect.not_whitelisted"));
    ask(
        &mut admin,
        &mut world,
        "whitelist add Guest",
        "commands.whitelist.add.success(Guest)",
    );
    assert!(read("whitelist.json").contains("Guest"));
    ask(
        &mut admin,
        &mut world,
        "whitelist list",
        "commands.whitelist.list(2, Admin, Guest)",
    );
    let mut guest = entered(address, "Guest");
    command(&mut admin, "whitelist remove Guest");
    assert_eq!(kicked(&mut guest), "multiplayer.disconnect.not_whitelisted");
    ask(
        &mut admin,
        &mut world,
        "whitelist off",
        "commands.whitelist.disabled",
    );
    assert!(read("server.properties").contains("white-list=false"));

    let mut guest = entered(address, "Guest");
    world.chat.clear();
    ask(
        &mut admin,
        &mut world,
        "ban Guest griefing",
        "commands.ban.success(Guest, griefing)",
    );
    assert_eq!(kicked(&mut guest), "multiplayer.disconnect.banned");
    let reason = refused(address, "Guest");
    assert!(
        reason.contains("multiplayer.disconnect.banned.reason"),
        "{reason}"
    );
    assert!(reason.contains("griefing"), "{reason}");
    assert!(read("banned-players.json").contains("griefing"));
    world.chat.clear();
    ask(
        &mut admin,
        &mut world,
        "banlist",
        "commands.banlist.list(1)",
    );
    assert_eq!(
        answer(&mut admin, &mut world, "commands.banlist.entry"),
        "commands.banlist.entry(Guest, Admin, griefing)"
    );
    ask(
        &mut admin,
        &mut world,
        "pardon Guest",
        "commands.pardon.success(Guest)",
    );

    let mut guest = entered(address, "Guest");
    assert!(console.run("ban-ip 127.0.0.1"));
    assert_eq!(kicked(&mut guest), "multiplayer.disconnect.ip_banned");
    assert_eq!(kicked(&mut admin), "multiplayer.disconnect.ip_banned");
    let reason = refused(address, "Guest");
    assert!(
        reason.contains("multiplayer.disconnect.banned_ip.reason"),
        "{reason}"
    );
    assert!(read("banned-ips.json").contains("127.0.0.1"));
    assert!(console.run("pardon-ip 127.0.0.1"));
    // консоль не отвечает, ждем, пока команда дойдет до тика
    let started = Instant::now();
    while read("banned-ips.json").contains("127.0.0.1") {
        assert!(started.elapsed() < Duration::from_secs(30), "бан не снят");
        std::thread::sleep(Duration::from_millis(20));
    }
    drop(entered(address, "Guest"));

    stopper.stop();
    running.join().unwrap().unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn brewing_stand_brews_what_a_hopper_brings() {
    let data_dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../reference/vanilla-data");
    if !std::path::Path::new(data_dir).join("data").is_dir() {
        eprintln!("reference/vanilla-data не найден, тест пропущен");
        return;
    }
    let server = Server::bind(Config {
        address: "127.0.0.1:0".into(),
        data_dir: data_dir.into(),
        seed: Some(12345),
        view_distance: VIEW,
        simulation_distance: 2,
        random_tick_speed: Some(0),
        ..Config::default()
    })
    .unwrap();
    let address = server.address();
    let stopper = server.stopper();
    let console = server.console();
    let running = std::thread::spawn(move || server.run());

    let mut bot = Bot::join(address, "Brewer");
    bot.expect(ids::play_cb::LOGIN);
    let mut world = new_world();
    play_until(&mut bot, &mut world, |w| {
        w.loaded.len() == visible((0, 0)).len()
    });
    bot.send(Writer::packet(ids::play_sb::PLAYER_LOADED));
    assert!(console.run("op Brewer"));
    answer(&mut bot, &mut world, "chat.type.admin");
    let report = std::fs::read_to_string(format!("{data_dir}/reports/registries.json"));
    let report: serde_json::Value = serde_json::from_str(&report.unwrap()).unwrap();
    let id = |registry: &str, name: &str| {
        let entry = &report[registry]["entries"][name]["protocol_id"];
        entry.as_i64().unwrap() as i32
    };
    let item = |name: &str| id("minecraft:item", name);
    let (potion, powder, wart) = (
        item("minecraft:potion"),
        item("minecraft:blaze_powder"),
        item("minecraft:nether_wart"),
    );
    let contents = id("minecraft:data_component_type", "minecraft:potion_contents");
    let menu = id("minecraft:menu", "minecraft:brewing_stand");
    let blocks = std::fs::read_to_string(format!("{data_dir}/reports/blocks.json"));
    let blocks: serde_json::Value = serde_json::from_str(&blocks.unwrap()).unwrap();
    let states = blocks["minecraft:brewing_stand"]["states"]
        .as_array()
        .unwrap();
    let one_bottle = states
        .iter()
        .find(|s| {
            let p = &s["properties"];
            p["has_bottle_0"] == "true"
                && p["has_bottle_1"] == "false"
                && p["has_bottle_2"] == "false"
        })
        .map(|s| s["id"].as_i64().unwrap() as i32)
        .unwrap();

    let [x, y, z] = world.spawn.map(|v| v.floor() as i32);
    let home = [f64::from(x) + 0.5, f64::from(y), f64::from(z) + 0.5];
    let floor = format!(
        "fill {} {} {} {} {} {} stone",
        x - 3,
        y - 1,
        z - 3,
        x + 3,
        y - 1,
        z + 3
    );
    done(&mut bot, &mut world, &floor, "commands.fill.success");
    let air = format!(
        "fill {} {y} {} {} {} {} air",
        x - 3,
        z - 3,
        x + 3,
        y + 3,
        z + 3
    );
    command(&mut bot, &air);
    let (stand, hopper) = ((x + 3, y, z + 3), (x + 3, y + 1, z + 3));
    for (pos, block) in [(stand, "brewing_stand"), (hopper, "hopper")] {
        let line = format!("setblock {} {} {} {block}", pos.0, pos.1, pos.2);
        done(&mut bot, &mut world, &line, "commands.setblock.success");
    }
    stand_at(&mut bot, home);
    let mut water = Writer::new();
    water.bool(true);
    water.varint(id("minecraft:potion", "minecraft:water"));
    water.bool(false);
    water.varint(0);
    water.bool(false);
    creative_made(&mut bot, 36, potion, 1, &[(contents, &water.into_vec())]);
    creative_slot(&mut bot, 37, powder, 2);
    creative_slot(&mut bot, 38, wart, 1);

    // пузырек и порошок кладутся щелчками: порошок сразу уходит в топливо
    click_top(&mut bot, stand, 1);
    play_until(&mut bot, &mut world, |w| {
        w.screen.is_some_and(|s| s.1 == menu) && w.window.len() == 41
    });
    let held = |w: &World, slot: usize| w.window.get(slot).copied().flatten();
    click_slot(&mut bot, &world, 32, 0, 1);
    play_until(&mut bot, &mut world, |w| {
        held(w, 0) == Some((potion, 1)) && w.blocks.get(&stand) == Some(&one_bottle)
    });
    click_slot(&mut bot, &world, 33, 0, 1);
    play_until(&mut bot, &mut world, |w| {
        held(w, 4) == Some((powder, 1)) && w.bars[1] == 20
    });
    close_screen(&mut bot, &mut world);

    // нарост приносит воронка сверху, и варка начинается сама
    click_top(&mut bot, hopper, 2);
    play_until(&mut bot, &mut world, |w| {
        w.screen.is_some() && w.window.len() == 41
    });
    click_slot(&mut bot, &world, 34, 0, 1);
    play_until(&mut bot, &mut world, |w| held(w, 0).is_none());
    close_screen(&mut bot, &mut world);
    click_top(&mut bot, stand, 3);
    play_until(&mut bot, &mut world, |w| {
        w.screen.is_some_and(|s| s.1 == menu)
            && held(w, 3) == Some((wart, 1))
            && w.bars[1] == 19
            && w.bars[0] > 0
    });
    play_until(&mut bot, &mut world, |w| {
        held(w, 3).is_none() && w.bars[0] == 0 && w.events.contains(&(1035, stand, 0))
    });
    assert_eq!(held(&world, 0), Some((potion, 1)));

    stopper.stop();
    running.join().unwrap().unwrap();
}

#[test]
fn effects_change_the_player_and_survive_rejoining() {
    let data_dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../reference/vanilla-data");
    if !std::path::Path::new(data_dir).join("data").is_dir() {
        eprintln!("reference/vanilla-data не найден, тест пропущен");
        return;
    }
    let world_dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("effects");
    let _ = std::fs::remove_dir_all(&world_dir);
    let server = Server::bind(Config {
        address: "127.0.0.1:0".into(),
        data_dir: data_dir.into(),
        world_dir: Some(world_dir.clone()),
        seed: Some(12345),
        view_distance: VIEW,
        simulation_distance: 2,
        random_tick_speed: Some(0),
        ..Config::default()
    })
    .unwrap();
    let address = server.address();
    let console = server.console();
    let stopper = server.stopper();
    let running = std::thread::spawn(move || server.run());
    let effect = |name| report_id("minecraft:mob_effect", name);
    let speed = effect("minecraft:speed");
    let regeneration = effect("minecraft:regeneration");
    let movement = report_id("minecraft:attribute", "minecraft:movement_speed");
    let apple = report_id("minecraft:item", "minecraft:golden_apple");

    let mut bot = Bot::join(address, "Drinker");
    let login = bot.expect(ids::play_cb::LOGIN);
    let me = i32::from_be_bytes(login[..4].try_into().unwrap());
    let mut world = new_world();
    play_until(&mut bot, &mut world, |w| {
        w.loaded.len() == visible((0, 0)).len() && w.health == 20.0
    });
    let run = |line: &str| assert!(console.run(line), "команда не принята: {line}");
    // пока клиент грузится, урон его не берет
    bot.send(Writer::packet(ids::play_sb::PLAYER_LOADED));
    run("/gamemode survival Drinker");

    run("/effect give Drinker minecraft:speed 100 1");
    play_until(&mut bot, &mut world, |w| {
        w.effects.contains_key(&(me, speed))
            && w.attributes
                .get(&(me, movement))
                .is_some_and(|v| (v - 0.14).abs() < 1.0e-6)
    });
    // с частицами и значком, только что наложен
    assert_eq!(world.effects[&(me, speed)], (1, 2000, 2 | 4 | 8));

    // шесть урона: четыре берут на себя желтые сердца
    run("/effect give Drinker minecraft:absorption 100 0");
    play_until(&mut bot, &mut world, |w| w.data.get(&(me, 17)) == Some(&4));
    run("/effect give Drinker minecraft:instant_damage");
    play_until(&mut bot, &mut world, |w| {
        w.health == 18.0 && w.data.get(&(me, 17)) == Some(&0)
    });

    // невидимость это общий флаг сущности, частицы идут ее данными: у скорости и невидимости,
    // поглощение кончилось вместе с желтыми сердцами
    run("/effect give Drinker minecraft:invisibility 100");
    play_until(&mut bot, &mut world, |w| {
        w.data.get(&(me, 0)).is_some_and(|f| f & 0x20 != 0) && w.data.get(&(me, 10)) == Some(&2)
    });

    world.game_events.clear();
    run("/gamemode creative Drinker");
    play_until(&mut bot, &mut world, |w| w.game_events.contains(&(3, 1.0)));
    creative_slot(&mut bot, 36, apple, 1);
    // консоль и соединение идут разными очередями: сначала дождаться, что ячейка дошла
    command(&mut bot, "seed");
    answer(&mut bot, &mut world, "command.unknown.command");
    run("/gamemode survival Drinker");
    play_until(&mut bot, &mut world, |w| w.game_events.contains(&(3, 0.0)));
    use_at(&mut bot, [0.0; 3], [0.0, 0.0, 1.0], 1);
    play_until(&mut bot, &mut world, |w| {
        w.effects.contains_key(&(me, regeneration)) && w.data.get(&(me, 17)) == Some(&4)
    });
    assert_eq!(world.effects[&(me, regeneration)].0, 1);

    // зелье пьется так же: его эффекты берутся из компонента предмета
    let potion = report_id("minecraft:item", "minecraft:potion");
    let kind = report_id("minecraft:data_component_type", "minecraft:potion_contents");
    let fireproof = effect("minecraft:fire_resistance");
    // зелье из реестра, без своего цвета, эффектов и имени
    let brew = report_id("minecraft:potion", "minecraft:fire_resistance");
    let mut contents = Writer::default();
    contents.bool(true);
    contents.varint(brew);
    contents.bool(false);
    contents.varint(0);
    contents.bool(false);
    let contents = contents.into_vec();
    world.game_events.clear();
    run("/gamemode creative Drinker");
    play_until(&mut bot, &mut world, |w| w.game_events.contains(&(3, 1.0)));
    creative_made(&mut bot, 36, potion, 1, &[(kind, &contents)]);
    command(&mut bot, "seed");
    answer(&mut bot, &mut world, "command.unknown.command");
    run("/gamemode survival Drinker");
    play_until(&mut bot, &mut world, |w| w.game_events.contains(&(3, 0.0)));
    use_at(&mut bot, [0.0; 3], [0.0, 0.0, 1.0], 2);
    play_until(&mut bot, &mut world, |w| {
        w.effects.contains_key(&(me, fireproof))
    });
    assert_eq!(world.effects[&(me, fireproof)].1, 3600);

    // эффекты лежат в данных игрока и при входе присылаются заново
    drop(bot);
    let mut bot = Bot::join(address, "Drinker");
    let login = bot.expect(ids::play_cb::LOGIN);
    let me = i32::from_be_bytes(login[..4].try_into().unwrap());
    let mut world = new_world();
    play_until(&mut bot, &mut world, |w| {
        w.effects.contains_key(&(me, speed)) && w.data.get(&(me, 17)) == Some(&4)
    });
    let (amplifier, duration, flags) = world.effects[&(me, speed)];
    assert!(amplifier == 1 && duration < 2000 && flags == 2 | 4);

    run("/effect clear Drinker minecraft:speed");
    play_until(&mut bot, &mut world, |w| {
        !w.effects.contains_key(&(me, speed))
            && w.attributes
                .get(&(me, movement))
                .is_some_and(|v| (v - 0.1).abs() < 1.0e-6)
    });
    run("/effect clear Drinker");
    play_until(&mut bot, &mut world, |w| {
        w.effects.is_empty() && w.data.get(&(me, 17)) == Some(&0)
    });

    drop(bot);
    stopper.stop();
    running.join().unwrap().unwrap();
    std::fs::remove_dir_all(&world_dir).unwrap();
}

#[test]
fn worn_items_and_enchantments_reach_the_client_as_attributes() {
    let data_dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../reference/vanilla-data");
    if !std::path::Path::new(data_dir).join("data").is_dir() {
        eprintln!("reference/vanilla-data не найден, тест пропущен");
        return;
    }
    let server = Server::bind(Config {
        address: "127.0.0.1:0".into(),
        data_dir: data_dir.into(),
        seed: Some(12345),
        view_distance: VIEW,
        simulation_distance: 2,
        random_tick_speed: Some(0),
        ..Config::default()
    })
    .unwrap();
    let address = server.address();
    let stopper = server.stopper();
    let running = std::thread::spawn(move || server.run());
    let item = |name| report_id("minecraft:item", name);
    // номера чар идут по порядку имен, как в присланном реестре
    let mut enchantments: Vec<_> =
        std::fs::read_dir(format!("{data_dir}/data/minecraft/enchantment"))
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
    enchantments.sort();
    let kind = report_id("minecraft:data_component_type", "minecraft:enchantments");
    let enchanted = |name: &str, level: i32| {
        let file = format!("{name}.json");
        let at = enchantments.iter().position(|e| *e == file).unwrap();
        let mut w = Writer::default();
        w.varint(1);
        w.varint(at as i32);
        w.varint(level);
        w.into_vec()
    };

    let mut bot = Bot::join(address, "Knight");
    let login = bot.expect(ids::play_cb::LOGIN);
    let me = i32::from_be_bytes(login[..4].try_into().unwrap());
    let mut world = new_world();
    play_until(&mut bot, &mut world, |w| {
        w.loaded.len() == visible((0, 0)).len()
    });
    let has = |w: &World, name: &str, want: f64| {
        let attribute = report_id("minecraft:attribute", name);
        let found = w.attributes.get(&(me, attribute));
        found.is_some_and(|v| (v - want).abs() < 1.0e-6)
    };

    // грудь в ячейке 6: полоску брони клиент рисует только по атрибуту
    creative_slot(&mut bot, 6, item("minecraft:diamond_chestplate"), 1);
    play_until(&mut bot, &mut world, |w| {
        has(w, "minecraft:armor", 8.0) && has(w, "minecraft:armor_toughness", 2.0)
    });
    let sharp = enchanted("efficiency", 5);
    let pickaxe = item("minecraft:diamond_pickaxe");
    creative_made(&mut bot, 36, pickaxe, 1, &[(kind, &sharp)]);
    play_until(&mut bot, &mut world, |w| {
        has(w, "minecraft:mining_efficiency", 26.0)
    });
    let quiet = enchanted("swift_sneak", 3);
    let leggings = item("minecraft:iron_leggings");
    creative_made(&mut bot, 7, leggings, 1, &[(kind, &quiet)]);
    play_until(&mut bot, &mut world, |w| {
        has(w, "minecraft:sneaking_speed", 0.75) && has(w, "minecraft:armor", 13.0)
    });

    // снял и убрал из руки: атрибуты возвращаются к основе
    let mut w = Writer::packet(ids::play_sb::SET_CREATIVE_MODE_SLOT);
    w.i16(6);
    w.varint(0);
    bot.send(w);
    play_until(&mut bot, &mut world, |w| {
        has(w, "minecraft:armor", 5.0) && has(w, "minecraft:armor_toughness", 0.0)
    });
    hold_slot(&mut bot, 1);
    play_until(&mut bot, &mut world, |w| {
        has(w, "minecraft:mining_efficiency", 0.0)
    });

    drop(bot);
    stopper.stop();
    running.join().unwrap().unwrap();
}

/// Левая кнопка по сущности, за ней взмах рукой, как делает клиент.
fn hit(bot: &mut Bot, target: i32) {
    let mut w = Writer::packet(ids::play_sb::ATTACK);
    w.varint(target);
    bot.send(w);
    let mut w = Writer::packet(ids::play_sb::SWING);
    w.varint(0);
    bot.send(w);
}

/// Сервер и два бота на выживании без лечения: жертва стоит там же, где бивший.
struct Duel {
    bot: Bot,
    world: World,
    foe: Bot,
    seen: World,
    foe_id: i32,
    console: column_server::Console,
    stopper: column_server::Stopper,
    running: std::thread::JoinHandle<column_server::Result<()>>,
}

impl Duel {
    /// `None`, если данных ванили нет и проверять нечем.
    fn start() -> Option<Self> {
        Self::start_with(None)
    }

    /// То же с файлом настроек ядра.
    fn start_with(tuning_file: Option<std::path::PathBuf>) -> Option<Self> {
        Self::start_seeing(tuning_file, VIEW, None)
    }

    /// Сервер с защитой точки появления, как у настоящего по умолчанию.
    fn guarded() -> Option<Self> {
        Self::start_guarding(None, VIEW, None, Config::default().spawn_protection)
    }

    /// Сервер с миром на диске.
    fn start_in(world_dir: std::path::PathBuf) -> Option<Self> {
        Self::start_seeing(None, VIEW, Some(world_dir))
    }

    /// То же с дальностью прорисовки сервера: клиенты просят `VIEW`, пока не скажут иначе.
    fn start_seeing(
        tuning_file: Option<std::path::PathBuf>,
        view_distance: i32,
        world_dir: Option<std::path::PathBuf>,
    ) -> Option<Self> {
        // проверки идут у точки появления, защита им мешала бы
        Self::start_guarding(tuning_file, view_distance, world_dir, 0)
    }

    fn start_guarding(
        tuning_file: Option<std::path::PathBuf>,
        view_distance: i32,
        world_dir: Option<std::path::PathBuf>,
        spawn_protection: i32,
    ) -> Option<Self> {
        let data_dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../reference/vanilla-data");
        if !std::path::Path::new(data_dir).join("data").is_dir() {
            eprintln!("reference/vanilla-data не найден, тест пропущен");
            return None;
        }
        let server = Server::bind(Config {
            address: "127.0.0.1:0".into(),
            data_dir: data_dir.into(),
            seed: Some(12345),
            view_distance,
            simulation_distance: 2,
            random_tick_speed: Some(0),
            tuning_file,
            world_dir,
            spawn_protection,
            ..Config::default()
        })
        .unwrap();
        let address = server.address();
        let stopper = server.stopper();
        let console = server.console();
        let running = std::thread::spawn(move || server.run());

        let enter = |name: &str| {
            let mut bot = Bot::join(address, name);
            let login = bot.expect(ids::play_cb::LOGIN);
            let id = Reader::new(&login).i32().unwrap();
            let mut world = new_world();
            play_until(&mut bot, &mut world, |w| {
                w.loaded.len() == visible((0, 0)).len()
            });
            bot.send(Writer::packet(ids::play_sb::PLAYER_LOADED));
            (bot, world, id)
        };
        let (bot, world, _) = enter("Striker");
        let (foe, seen, foe_id) = enter("Victim");
        assert!(console.run("gamemode survival @a"));
        assert!(console.run("gamerule natural_health_regeneration false"));
        assert!(console.run("tp Victim Striker"));
        Some(Self {
            bot,
            world,
            foe,
            seen,
            foe_id,
            console,
            stopper,
            running,
        })
    }

    fn finish(self) {
        self.stopper.stop();
        self.running.join().unwrap().unwrap();
    }
}

/// Тотем тратится вместо жизни, но не спасает от `kill`; плод хоруса переносит и перезаряжается.
#[test]
fn totems_save_and_chorus_fruit_teleports() {
    let Some(mut duel) = Duel::start() else {
        return;
    };
    let Duel {
        foe,
        seen,
        foe_id,
        console,
        ..
    } = &mut duel;
    let victim = *foe_id;
    let regeneration = report_id("minecraft:mob_effect", "minecraft:regeneration");

    // пока сервер не получил отметку о загрузке, урон не проходит
    command(foe, "me ready");
    answer(foe, seen, "chat.type.emote");
    assert!(console.run("give Victim totem_of_undying"));
    assert!(console.run("damage Victim 100"));
    play_until(foe, seen, |w| w.statuses.contains(&(victim, 35)));
    // регенерация лечит уже на первом тике
    play_until(foe, seen, |w| w.health > 0.0 && w.health <= 2.0);
    play_until(foe, seen, |w| {
        w.effects.contains_key(&(victim, regeneration))
    });
    assert!(seen.deaths.is_empty());

    let [x, y, z] = seen.spawn.map(|v| v.floor() as i32);
    let slab = |low: i32, high: i32, block: &str| {
        format!(
            "fill {} {low} {} {} {high} {} {block}",
            x - 9,
            z - 9,
            x + 9,
            z + 9
        )
    };
    assert!(console.run(&slab(y - 10, y - 1, "stone")));
    assert!(console.run(&slab(y, y + 10, "air")));
    assert!(console.run("give Victim chorus_fruit 2"));
    let before = seen.spawn;
    let mut w = Writer::packet(ids::play_sb::USE_ITEM);
    w.varint(0);
    w.varint(1);
    w.f32(0.0);
    w.f32(0.0);
    foe.send(w);
    play_until(foe, seen, |w| {
        w.statuses.contains(&(victim, 46)) && w.spawn != before
    });
    let [px, py, pz] = seen.spawn;
    assert!((px - before[0]).abs() <= 8.0 && (pz - before[2]).abs() <= 8.0);
    assert!(py >= f64::from(y) && py < f64::from(y) + 9.0, "{py}");
    play_until(foe, seen, |w| {
        w.cooldowns
            .contains(&("minecraft:chorus_fruit".to_string(), 20))
    });

    assert!(console.run("clear Victim"));
    assert!(console.run("give Victim totem_of_undying"));
    assert!(console.run("kill Victim"));
    play_until(foe, seen, |w| !w.deaths.is_empty());
    let saved = seen.statuses.iter().filter(|&&s| s == (victim, 35));
    assert_eq!(saved.count(), 1);

    duel.finish();
}

/// Ждет, пока раздатчик в `at` щелкнет еще раз: подает ему сигнал и снимает.
fn pulse(bot: &mut Bot, world: &mut World, at: (i32, i32, i32), power: &dyn Fn(&str)) {
    let clicks = |w: &World| {
        let heard = w.events.iter().filter(|e| e.1 == at);
        heard.filter(|e| matches!(e.0, 1000..=1002 | 1018)).count()
    };
    let before = clicks(world);
    power("redstone_block");
    play_until(bot, world, |w| clicks(w) > before);
    power("air");
}

/// Выбрасыватель кладет в сундук, раздатчик льет, черпает, стреляет, поджигает, надевает,
/// стрижет, ставит и призывает.
#[test]
fn dispensers_and_droppers_hand_out_their_items() {
    let Some(mut duel) = Duel::start() else {
        return;
    };
    let Duel {
        bot,
        world,
        foe,
        seen,
        console,
        ..
    } = &mut duel;
    command(foe, "me ready");
    answer(foe, seen, "chat.type.emote");
    assert!(console.run("op Striker"));
    answer(bot, world, "chat.type.admin");
    assert!(console.run("gamerule spawn_mobs false"));
    // щелчки клиент записывает только рядом со своей стройкой
    let y = world.spawn[1].floor() as i32;
    let (hx, hz) = chunk_of(world.spawn);
    let (x, z) = (hx * 16 + 8, hz * 16 + 8);
    assert!(console.run(&format!("tp Striker {x}.5 {y} {}", z + 4)));
    command(bot, "me ready");
    answer(bot, world, "chat.type.emote");
    let floor = format!(
        "fill {} {} {} {} {} {} stone",
        x - 6,
        y - 1,
        z - 6,
        x + 8,
        y - 1,
        z + 6
    );
    assert!(console.run(&floor));
    let air = format!(
        "fill {} {y} {} {} {} {} air",
        x - 6,
        z - 6,
        x + 8,
        y + 4,
        z + 6
    );
    assert!(console.run(&air));
    let box_at = (x + 2, y, z);
    // середина клетки перед раздатчиком; "-24.5" в тексте увело бы в соседнюю
    let middle = |v: i32| f64::from(v) + 0.5;
    let spot = format!("{} {y} {}", middle(x + 3), middle(z));
    let here = format!("{} {y} {z}", x + 2);
    let front = format!("{} {y} {z}", x + 3);
    let power = |block: &str| {
        assert!(console.run(&format!("setblock {} {y} {} {block}", x + 2, z - 1)));
    };
    let load = |item: &str| {
        let items = format!("{{Items:[{{Slot:0b,id:\"minecraft:{item}\",count:1}}]}}");
        assert!(console.run(&format!("data merge block {here} {items}")));
    };
    let ask = |bot: &mut Bot, world: &mut World, line: &str, start: &str| {
        command(bot, line);
        answer(bot, world, start)
    };
    let held = format!("data get block {here}");
    let passed = "commands.execute.conditional.pass";

    // выбрасыватель отдает в сундук перед собой
    assert!(console.run(&format!("setblock {here} dropper[facing=east]")));
    assert!(console.run(&format!("setblock {front} chest")));
    load("stick");
    power("redstone_block");
    let inside = format!("data get block {front}");
    let started = Instant::now();
    loop {
        let found = ask(bot, world, &inside, "commands.data.block.query");
        if found.contains("minecraft:stick") {
            break;
        }
        assert!(started.elapsed() < Duration::from_secs(20), "{found}");
        std::thread::sleep(Duration::from_millis(50));
    }
    power("air");

    assert!(console.run(&format!("setblock {front} air")));
    assert!(console.run(&format!("setblock {here} dispenser[facing=east]")));
    load("water_bucket");
    pulse(bot, world, box_at, &power);
    ask(bot, world, &format!("execute if block {front} water"), passed);
    let left = ask(bot, world, &held, "commands.data.block.query");
    assert!(left.contains("minecraft:bucket"), "{left}");
    pulse(bot, world, box_at, &power);
    ask(bot, world, &format!("execute if block {front} air"), passed);
    let left = ask(bot, world, &held, "commands.data.block.query");
    assert!(left.contains("minecraft:water_bucket"), "{left}");

    load("flint_and_steel");
    pulse(bot, world, box_at, &power);
    ask(bot, world, &format!("execute if block {front} fire"), passed);
    assert!(console.run(&format!("setblock {front} air")));

    load("shulker_box");
    pulse(bot, world, box_at, &power);
    let placed = format!("execute if block {front} shulker_box[facing=up]");
    ask(bot, world, &placed, passed);
    assert!(console.run(&format!("setblock {front} air")));

    let count = |world: &World, name: &str| {
        let id = report_id("minecraft:entity_type", name);
        world.kinds.values().filter(|&&k| k == id).count()
    };
    let brings = |bot: &mut Bot, world: &mut World, item: &str, entity: &str| {
        let before = count(world, entity);
        load(item);
        pulse(bot, world, box_at, &power);
        play_until(bot, world, |w| count(w, entity) > before);
    };
    brings(bot, world, "arrow", "minecraft:arrow");
    brings(bot, world, "stick", "minecraft:item");
    brings(bot, world, "pig_spawn_egg", "minecraft:pig");
    assert!(console.run(&format!("setblock {front} rail")));
    brings(bot, world, "minecart", "minecraft:minecart");
    assert!(console.run(&format!("setblock {front} air")));

    assert!(console.run(&format!("tp Victim {spot}")));
    // пока клиент не подтвердил перенос, сервер его не числит на месте
    command(foe, "me here");
    answer(foe, seen, "chat.type.emote");
    load("diamond_helmet");
    pulse(bot, world, box_at, &power);
    let worn = "execute if items entity Victim armor.head diamond_helmet";
    ask(bot, world, worn, passed);
    assert!(console.run(&format!("tp Victim {x} {y} {}", z + 4)));

    assert!(console.run(&format!("summon sheep {spot}")));
    load("shears");
    pulse(bot, world, box_at, &power);
    let left = ask(bot, world, &held, "commands.data.block.query");
    assert!(left.contains("minecraft:damage"), "{left}");

    duel.finish();
}

/// Книгу с пером правят и подписывают, подписанная открывается у клиента, кафедра держит
/// ее, листает страницы и отдает обратно.
#[test]
fn books_are_signed_shelved_and_read_on_a_lectern() {
    let Some(mut duel) = Duel::start() else {
        return;
    };
    let Duel {
        foe, seen, console, ..
    } = &mut duel;
    command(foe, "me ready");
    answer(foe, seen, "chat.type.emote");
    let quill = report_id("minecraft:item", "minecraft:writable_book");
    let written = report_id("minecraft:item", "minecraft:written_book");
    let menu = report_id("minecraft:menu", "minecraft:lectern");
    assert!(console.run("give Victim writable_book"));
    play_until(foe, seen, |w| {
        w.inventory.get(36) == Some(&Some((quill, 1)))
    });
    let edit = |bot: &mut Bot, title: Option<&str>| {
        let mut w = Writer::packet(ids::play_sb::EDIT_BOOK);
        w.varint(0);
        w.varint(3);
        for page in ["Раз", "Два", "Три"] {
            w.string(page);
        }
        w.bool(title.is_some());
        if let Some(title) = title {
            w.string(title);
        }
        bot.send(w);
    };
    edit(foe, None);
    edit(foe, Some("Дневник"));
    play_until(foe, seen, |w| {
        w.inventory.get(36) == Some(&Some((written, 1)))
    });
    let mut w = Writer::packet(ids::play_sb::USE_ITEM);
    w.varint(0);
    w.varint(1);
    w.f32(0.0);
    w.f32(0.0);
    foe.send(w);
    play_until(foe, seen, |w| w.books == [0]);

    let [x, y, z] = seen.spawn.map(|v| v.floor() as i32);
    let lectern = (x + 2, y, z);
    assert!(console.run(&format!("setblock {} {y} {z} lectern", lectern.0)));
    play_until(foe, seen, |w| w.blocks.contains_key(&lectern));
    click_top(foe, lectern, 2);
    play_until(foe, seen, |w| w.inventory.get(36) == Some(&None));
    click_top(foe, lectern, 3);
    play_until(foe, seen, |w| {
        w.screen.is_some_and(|s| s.1 == menu) && w.window == [Some((written, 1))]
    });
    let container = seen.screen.map_or(0, |s| s.0);
    let press = |bot: &mut Bot, button: i32| {
        let mut w = Writer::packet(ids::play_sb::CONTAINER_BUTTON_CLICK);
        w.varint(container);
        w.varint(button);
        bot.send(w);
    };
    press(foe, 2);
    play_until(foe, seen, |w| w.bars[0] == 1);
    press(foe, 102);
    play_until(foe, seen, |w| w.bars[0] == 2);
    // дальше последней страницы не пролистать
    press(foe, 2);
    press(foe, 1);
    play_until(foe, seen, |w| w.bars[0] == 1);
    press(foe, 3);
    play_until(foe, seen, |w| {
        w.inventory.get(36) == Some(&Some((written, 1))) && w.closed.contains(&container)
    });

    // книга уходит в ячейку резной полки под прицелом и возвращается пустой рукой
    let shelf = (x - 2, y, z);
    assert!(console.run(&format!(
        "setblock {} {y} {z} chiseled_bookshelf[facing=east]",
        shelf.0
    )));
    play_until(foe, seen, |w| w.blocks.contains_key(&shelf));
    let empty = seen.blocks[&shelf];
    let poke = |bot: &mut Bot, sequence: i32| {
        let mut w = Writer::packet(ids::play_sb::USE_ITEM_ON);
        w.varint(0);
        w.position(shelf.0, shelf.1, shelf.2);
        w.varint(5);
        w.f32(1.0);
        w.f32(0.25);
        w.f32(0.5);
        w.bool(false);
        w.bool(false);
        w.varint(sequence);
        bot.send(w);
    };
    poke(foe, 4);
    play_until(foe, seen, |w| {
        w.inventory.get(36) == Some(&None) && w.blocks[&shelf] != empty
    });
    poke(foe, 5);
    play_until(foe, seen, |w| {
        w.inventory.get(36) == Some(&Some((written, 1))) && w.blocks[&shelf] == empty
    });

    // козий рог после гудка остывает семь секунд
    let horn = report_id("minecraft:item", "minecraft:goat_horn");
    assert!(console.run("clear Victim"));
    assert!(console.run("give Victim goat_horn"));
    play_until(foe, seen, |w| w.inventory.get(36) == Some(&Some((horn, 1))));
    let mut w = Writer::packet(ids::play_sb::USE_ITEM);
    w.varint(0);
    w.varint(6);
    w.f32(0.0);
    w.f32(0.0);
    foe.send(w);
    play_until(foe, seen, |w| {
        w.cooldowns.contains(&("minecraft:goat_horn".to_string(), 140))
    });
    duel.finish();
}

/// Компас запоминает магнетит и забывает его, когда тот сломан, кувшинка ложится на воду,
/// маяк и проводник раздают эффекты.
#[test]
fn compasses_lilies_and_beacons_work() {
    let Some(mut duel) = Duel::start() else {
        return;
    };
    let Duel {
        bot,
        world,
        foe,
        seen,
        foe_id,
        console,
        ..
    } = &mut duel;
    command(foe, "me ready");
    answer(foe, seen, "chat.type.emote");
    let compass = report_id("minecraft:item", "minecraft:compass");
    let [x, y, z] = seen.spawn.map(|v| v.floor() as i32);
    let stone = (x + 2, y, z);
    assert!(console.run(&format!("setblock {} {y} {z} lodestone", stone.0)));
    assert!(console.run("give Victim compass"));
    play_until(foe, seen, |w| {
        w.blocks.contains_key(&stone) && w.inventory.get(36) == Some(&Some((compass, 1)))
    });
    click_top(foe, stone, 2);
    command(foe, "me locked");
    answer(foe, seen, "chat.type.emote");
    // данные предмета смотрит оператор
    assert!(console.run("op Striker"));
    let mut held = || {
        command(bot, "data get entity Victim SelectedItem");
        answer(bot, world, "commands.data.entity.query")
    };
    let locked = held();
    assert!(locked.contains("lodestone_tracker") && locked.contains("target"), "{locked}");
    assert!(console.run(&format!("setblock {} {y} {z} air", stone.0)));
    let started = Instant::now();
    loop {
        let found = held();
        if !found.contains("target") {
            assert!(found.contains("lodestone_tracker"), "{found}");
            break;
        }
        assert!(started.elapsed() < Duration::from_secs(20), "{found}");
        std::thread::sleep(Duration::from_millis(50));
    }

    // вода под ногами впереди: кувшинка встает над ней
    let lily = report_id("minecraft:item", "minecraft:lily_pad");
    let water = (x + 2, y - 1, z);
    assert!(console.run(&format!("setblock {} {} {z} water", water.0, water.1)));
    assert!(console.run("clear Victim"));
    assert!(console.run("give Victim lily_pad"));
    play_until(foe, seen, |w| {
        w.blocks.contains_key(&water) && w.inventory.get(36) == Some(&Some((lily, 1)))
    });
    let eye = [seen.spawn[0], seen.spawn[1] + 1.62, seen.spawn[2]];
    let target = [f64::from(water.0) + 0.5, f64::from(y) - 0.2, f64::from(z) + 0.5];
    use_at(foe, eye, target, 3);
    play_until(foe, seen, |w| {
        w.inventory.get(36) == Some(&None) && w.blocks.contains_key(&(water.0, y, z))
    });
    // маяк на железной ступени раздает выбранный эффект за слиток
    let victim = *foe_id;
    let beacon = (x, y + 1, z + 3);
    let lamp = report_id("minecraft:menu", "minecraft:beacon");
    let ingot = report_id("minecraft:item", "minecraft:iron_ingot");
    let speed = report_id("minecraft:mob_effect", "minecraft:speed");
    assert!(console.run(&format!(
        "fill {} {y} {} {} {y} {} iron_block",
        beacon.0 - 1,
        beacon.2 - 1,
        beacon.0 + 1,
        beacon.2 + 1
    )));
    assert!(console.run(&format!("setblock {x} {} {} beacon", beacon.1, beacon.2)));
    // лучу нужно чистое небо, а спавн стоит на склоне
    assert!(console.run(&format!(
        "fill {x} {} {} {x} {} {} air",
        beacon.1 + 1,
        beacon.2,
        beacon.1 + 120,
        beacon.2
    )));
    assert!(console.run("clear Victim"));
    assert!(console.run("give Victim iron_ingot"));
    play_until(foe, seen, |w| {
        w.blocks.contains_key(&beacon) && w.inventory.get(36) == Some(&Some((ingot, 1)))
    });
    click_top(foe, beacon, 4);
    play_until(foe, seen, |w| w.screen.is_some_and(|s| s.1 == lamp));
    // пирамиду маяк замечает раз в четыре секунды
    play_until(foe, seen, |w| w.bars[0] == 1);
    let window = seen.screen.map_or(0, |s| s.0);
    // слиток из пояса щелчком уходит в ячейку платы
    send_click(foe, (window, seen.window_state), 28, 0, 1);
    let mut w = Writer::packet(ids::play_sb::SET_BEACON);
    w.bool(true);
    w.varint(speed);
    w.bool(false);
    foe.send(w);
    play_until(foe, seen, |w| {
        i32::from(w.bars[1]) == speed + 1 && w.effects.contains_key(&(victim, speed))
    });
    // кисть за десять мазков очищает подозрительный песок
    let dig = (x - 2, y, z);
    let brush = report_id("minecraft:item", "minecraft:brush");
    assert!(console.run(&format!("setblock {} {y} {z} suspicious_sand", dig.0)));
    assert!(console.run("clear Victim"));
    assert!(console.run("give Victim brush"));
    play_until(foe, seen, |w| {
        w.blocks.contains_key(&dig) && w.inventory.get(36) == Some(&Some((brush, 1)))
    });
    let covered = seen.blocks[&dig];
    // взгляд в середину верхней грани
    let [px, py, pz] = seen.spawn;
    let [dx, dy, dz] = [
        f64::from(dig.0) + 0.5 - px,
        f64::from(y + 1) - (py + 1.62),
        f64::from(z) + 0.5 - pz,
    ];
    let mut w = Writer::packet(ids::play_sb::MOVE_PLAYER_ROT);
    w.f32((-dx).atan2(dz).to_degrees() as f32);
    w.f32(-dy.atan2(dx.hypot(dz)).to_degrees() as f32);
    w.u8(1);
    foe.send(w);
    click_top(foe, dig, 5);
    // три степени запыленности идут подряд, за ними уже обычный песок
    play_until(foe, seen, |w| {
        !(covered..=covered + 3).contains(&w.blocks[&dig])
    });
    // ледоход: ботинки надеваются щелчком, вода на ходу встает льдом, а магма не жжет
    let boots = report_id("minecraft:item", "minecraft:diamond_boots");
    assert!(console.run("clear Victim"));
    assert!(console.run("give Victim diamond_boots"));
    assert!(console.run("enchant Victim frost_walker"));
    play_until(foe, seen, |w| w.inventory.get(36) == Some(&Some((boots, 1))));
    let [px, py, pz] = seen.spawn;
    use_at(foe, [px, py + 1.62, pz], [px, py + 5.0, pz + 0.1], 6);
    play_until(foe, seen, |w| w.inventory.get(8) == Some(&Some((boots, 1))));
    assert!(console.run(&format!(
        "fill {} {} {} {} {} {} stone",
        x - 1,
        y - 2,
        z - 3,
        x + 1,
        y - 1,
        z - 1
    )));
    assert!(console.run(&format!("fill {x} {y} {} {x} {} {} air", z - 2, y + 1, z - 1)));
    let pool = (x, y - 1, z - 2);
    set_block_at(console, pool, "water");
    set_block_at(console, (x, y - 1, z - 1), "magma_block");
    let ice = block_states("minecraft:frosted_ice", "age", "0")[0];
    let mut w = Writer::packet(ids::play_sb::MOVE_PLAYER_POS);
    for v in [f64::from(x) + 0.5, f64::from(y), f64::from(z) - 0.5] {
        w.f64(v);
    }
    w.u8(1);
    foe.send(w);
    play_until(foe, seen, |w| w.blocks.get(&pool) == Some(&ice));
    std::thread::sleep(Duration::from_millis(500));
    command(foe, "me cool");
    answer(foe, seen, "chat.type.emote");
    assert_eq!(seen.health, 20.0, "ледоход не спасает от магмы");
    // полная рамка в воде дает мокрому силу проводника
    let (cx, cy, cz) = (x + 8, y + 8, z);
    let power = report_id("minecraft:mob_effect", "minecraft:conduit_power");
    assert!(console.run(&format!(
        "fill {} {} {} {} {} {} water",
        cx - 2,
        cy - 2,
        cz - 2,
        cx + 2,
        cy + 2,
        cz + 2
    )));
    for [a, b, c, d] in [[-2, -2, 2, -2], [-2, 2, 2, 2], [-2, -1, -2, 1], [2, -1, 2, 1]] {
        assert!(console.run(&format!(
            "fill {} {cy} {} {} {cy} {} prismarine",
            cx + a,
            cz + b,
            cx + c,
            cz + d
        )));
    }
    assert!(console.run(&format!("setblock {cx} {cy} {cz} conduit")));
    let (tx, tz) = (f64::from(cx) + 0.5, f64::from(cz) + 0.5);
    assert!(console.run(&format!("tp Victim {tx} {} {tz}", cy + 1)));
    play_until(foe, seen, |w| w.effects.contains_key(&(victim, power)));
    duel.finish();
}

/// Элитры надеваются щелчком, пологий полет не копит падение, удар о стену ранит, ракета
/// несет игрока и взрывается.
#[test]
fn elytra_and_rockets_fly() {
    let Some(mut duel) = Duel::start() else {
        return;
    };
    let Duel {
        world,
        foe,
        seen,
        foe_id,
        console,
        ..
    } = &mut duel;
    command(foe, "me ready");
    answer(foe, seen, "chat.type.emote");
    let victim = *foe_id;
    let y = world.spawn[1].floor();
    let [x, z] = [world.spawn[0].floor() + 0.5, world.spawn[2].floor() + 0.5];
    let top = y + 60.0;
    let use_hand = |bot: &mut Bot| {
        let mut w = Writer::packet(ids::play_sb::USE_ITEM);
        w.varint(0);
        w.varint(1);
        w.f32(0.0);
        w.f32(0.0);
        bot.send(w);
    };
    let jump = |bot: &mut Bot| {
        let mut w = Writer::packet(ids::play_sb::PLAYER_COMMAND);
        w.varint(victim);
        w.varint(6);
        w.varint(0);
        bot.send(w);
    };
    let fly = |bot: &mut Bot, at: [f64; 3], flags: u8| {
        let mut w = Writer::packet(ids::play_sb::MOVE_PLAYER_POS);
        for v in at {
            w.f64(v);
        }
        w.u8(flags);
        bot.send(w);
    };
    let lift = |console: &column_server::Console, bot: &mut Bot, seen: &mut World| {
        // место от прошлого переноса не должно сойти за новое
        seen.spawn = [0.0; 3];
        assert!(console.run(&format!("tp Victim {x} {top} {z}")));
        play_until(bot, seen, |w| (w.spawn[1] - top).abs() < 0.1);
        // настоящий клиент после переноса присылает, где он теперь и что под ним пусто
        fly(bot, [x, top, z], 0);
        jump(bot);
        play_until(bot, seen, |w| {
            w.data.get(&(victim, 0)).is_some_and(|f| f & 0x80 != 0)
        });
    };
    let ground = |w: &World| w.data.get(&(victim, 0)).is_some_and(|f| f & 0x80 == 0);

    assert!(seen.health == 20.0);
    assert!(console.run("give Victim elytra"));
    play_until(foe, seen, |w| {
        w.inventory.get(36).is_some_and(Option::is_some)
    });
    use_hand(foe);
    play_until(foe, seen, |w| {
        w.inventory.get(6).is_some_and(Option::is_some)
    });

    // пологий спуск с шестидесяти блоков и посадка без урона
    lift(console, foe, seen);
    for step in 1..150 {
        fly(foe, [x, top - f64::from(step) * 0.4, z], 0);
    }
    fly(foe, [x, y, z], 1);
    play_until(foe, seen, ground);
    command(foe, "me landed");
    answer(foe, seen, "chat.type.emote");
    assert_eq!(seen.health, 20.0);

    // разогнаться и упереться в стену
    lift(console, foe, seen);
    fly(foe, [x + 1.0, top, z], 0);
    fly(foe, [x + 1.0, top, z], 2);
    play_until(foe, seen, |w| (w.health - 13.0).abs() < 0.01);

    let rocket = report_id("minecraft:entity_type", "minecraft:firework_rocket");
    assert!(console.run("give Victim firework_rocket 3"));
    play_until(foe, seen, |w| {
        w.inventory.get(36).is_some_and(Option::is_some)
    });
    use_hand(foe);
    play_until(foe, seen, |w| w.kinds.values().any(|&k| k == rocket));
    let (&id, _) = seen.kinds.iter().find(|k| *k.1 == rocket).unwrap();
    play_until(foe, seen, |w| w.data.get(&(id, 9)) == Some(&(victim + 1)));
    play_until(foe, seen, |w| w.statuses.contains(&(id, 17)));
    duel.finish();
}

/// `damage`, `enchant`, `swing`, `rotate`, `spectate`, `random`, `stopwatch`, `version`,
/// `setidletimeout` и `transfer`.
#[test]
fn entity_and_server_commands() {
    let Some(mut duel) = Duel::start() else {
        return;
    };
    let Duel {
        bot,
        world,
        foe,
        seen,
        foe_id,
        console,
        ..
    } = &mut duel;
    let victim = *foe_id;
    assert!(console.run("op Striker"));
    answer(bot, world, "chat.type.admin");

    done(
        bot,
        world,
        "damage Victim 4 minecraft:player_attack by Striker",
        "commands.damage.success(4.0, Victim)",
    );
    play_until(foe, seen, |w| (w.health - 16.0).abs() < 0.01);
    // пока не прошли мгновения неуязвимости, такой же удар не проходит
    done(
        bot,
        world,
        "damage Victim 1",
        "commands.damage.invulnerable",
    );

    done(
        bot,
        world,
        "enchant Striker sharpness",
        "commands.enchant.failed.itemless(Striker)",
    );
    command(bot, "give Striker diamond_sword");
    answer(bot, world, "commands.give.success.single");
    done(
        bot,
        world,
        "enchant Striker sharpness 6",
        "commands.enchant.failed.level(6, 5)",
    );
    done(
        bot,
        world,
        "enchant Striker sharpness 3",
        "commands.enchant.success.single(enchantment.minecraft.sharpness enchantment.level.3, \
         Striker)",
    );
    done(
        bot,
        world,
        "enchant Striker smite",
        "commands.enchant.failed.incompatible(item.minecraft.diamond_sword)",
    );

    done(
        bot,
        world,
        "swing Victim offhand",
        "commands.swing.success.single(Victim)",
    );
    play_until(foe, seen, |w| w.swings.iter().any(|&(_, hand)| hand == 3));

    done(
        bot,
        world,
        "rotate Victim 90 -30",
        "commands.rotate.success(Victim)",
    );
    play_until(foe, seen, |w| w.turns.last() == Some(&(90.0, -30.0)));

    done(
        bot,
        world,
        "spectate Victim",
        "commands.spectate.not_spectator(Striker)",
    );
    command(bot, "gamemode spectator");
    answer(bot, world, "commands.gamemode.success.self");
    done(bot, world, "spectate Striker", "commands.spectate.self");
    done(
        bot,
        world,
        "spectate Victim",
        "commands.spectate.success.started(Victim)",
    );
    play_until(bot, world, |w| w.camera == Some(victim));
    done(bot, world, "spectate", "commands.spectate.success.stopped");
    play_until(bot, world, |w| w.camera.is_some_and(|c| c != victim));

    done(
        bot,
        world,
        "random value 5..5",
        "commands.random.error.range_too_small",
    );
    done(
        bot,
        world,
        "random value -2147483648..0",
        "commands.random.error.range_too_large",
    );
    let draw = |bot: &mut Bot, world: &mut World| {
        command(bot, "random value 1..1000000 minecraft:probe");
        answer(bot, world, "commands.random.sample.success")
    };
    let first = draw(bot, world);
    let second = draw(bot, world);
    assert_ne!(first, second);
    done(
        bot,
        world,
        "random reset minecraft:probe",
        "commands.random.reset.success(minecraft:probe)",
    );
    assert_eq!(draw(bot, world), first);
    done(
        bot,
        world,
        "random reset * 7",
        "commands.random.reset.all.success(",
    );
    assert_ne!(draw(bot, world), first);
    done(
        bot,
        world,
        "random roll 3..4",
        "commands.random.roll(Striker, ",
    );

    command(bot, "summon cow ~ ~ ~");
    answer(bot, world, "commands.summon.success");
    let cow = "@e[type=cow,limit=1,sort=nearest]";
    for (line, reply) in [
        (format!("rotate {cow} facing 0 64 0"), "commands.rotate.success"),
        (format!("swing {cow}"), "commands.swing.success.single"),
        (format!("enchant {cow} mending"), "commands.enchant.failed.itemless"),
        (format!("damage {cow} 100"), "commands.damage.success(100.0, "),
    ] {
        done(bot, world, &line, reply);
    }

    let id = "minecraft:run";
    done(
        bot,
        world,
        "stopwatch query run",
        "commands.stopwatch.does_not_exist(minecraft:run)",
    );
    done(
        bot,
        world,
        "stopwatch create run",
        &format!("commands.stopwatch.create.success({id})"),
    );
    done(
        bot,
        world,
        "stopwatch create run",
        "commands.stopwatch.already_exists",
    );
    done(
        bot,
        world,
        "stopwatch query run",
        &format!("commands.stopwatch.query({id}, 0."),
    );
    done(
        bot,
        world,
        "stopwatch remove run",
        &format!("commands.stopwatch.remove.success({id})"),
    );

    command(bot, "version");
    play_until(bot, world, |w| {
        w.chat.iter().any(|l| l == "commands.version.stable.yes")
    });
    assert!(
        world
            .chat
            .iter()
            .any(|l| l == "commands.version.protocol(776, 0x308)"),
        "{:?}",
        world.chat
    );
    world.chat.clear();

    done(
        bot,
        world,
        "setidletimeout 30",
        "commands.setidletimeout.success(30)",
    );
    done(
        bot,
        world,
        "setidletimeout 0",
        "commands.setidletimeout.success.disabled",
    );
    done(
        bot,
        world,
        "transfer example.org 25570 Victim",
        "commands.transfer.success.single(Victim, example.org, 25570)",
    );
    play_until(foe, seen, |w| {
        w.transfers == [("example.org".to_string(), 25570)]
    });
    duel.finish();
}

/// `clone`, `fillbiome` и `spreadplayers`.
#[test]
fn area_commands() {
    let Some(mut duel) = Duel::start() else {
        return;
    };
    let at = arena(&mut duel);
    let Duel {
        bot,
        world,
        console,
        ..
    } = &mut duel;
    assert!(console.run("op Striker"));
    answer(bot, world, "chat.type.admin");
    let data = concat!(env!("CARGO_MANIFEST_DIR"), "/../../reference/vanilla-data");
    let data = column_worldgen::data::DataDir::new(data);
    let blocks = column_worldgen::features::level::BlockData::load(&data).unwrap();
    let state = |name| i32::from(blocks.reg.default_state(name).unwrap());
    let (gold, torch) = (state("minecraft:gold_block"), state("minecraft:torch"));
    let [x, y, z] = at.map(|v| v.floor() as i32);
    for (line, reply) in [
        (format!("setblock {} {y} {z} gold_block", x + 3), "commands.setblock.success"),
        (format!("setblock {} {} {z} torch", x + 3, y + 1), "commands.setblock.success"),
    ] {
        done(bot, world, &line, reply);
    }
    let pair = |from: i32| format!("clone {from} {y} {z} {from} {} {z}", y + 1);
    let line = format!("{} {} {y} {z}", pair(x + 3), x + 5);
    done(bot, world, &line, "commands.clone.success(2)");
    play_until(bot, world, |w| {
        w.blocks.get(&(x + 5, y, z)) == Some(&gold)
            && w.blocks.get(&(x + 5, y + 1, z)) == Some(&torch)
    });
    let line = format!("{} {} {} {z}", pair(x + 3), x + 3, y + 1);
    done(bot, world, &line, "commands.clone.overlap");
    let line = format!("{} {} {y} {z} replace move", pair(x + 5), x - 5);
    done(bot, world, &line, "commands.clone.success(2)");
    play_until(bot, world, |w| {
        w.blocks.get(&(x - 5, y, z)) == Some(&gold)
            && w.blocks.get(&(x - 5, y + 1, z)) == Some(&torch)
            && w.blocks.get(&(x + 5, y, z)) == Some(&0)
            && w.blocks.get(&(x + 5, y + 1, z)) == Some(&0)
    });
    let line = format!("{} {} {y} {z} filtered gold_block", pair(x - 5), x + 6);
    done(bot, world, &line, "commands.clone.success(1)");
    let line = format!(
        "clone {x} {y} {z} {} {} {} {x} {} {z}",
        x + 40,
        y + 40,
        z + 40,
        y + 100
    );
    done(bot, world, &line, "commands.clone.toobig(32768, 68921)");
    let line = format!("clone from a:b {x} {y} {z} {x} {y} {z} {x} {y} {z}");
    done(bot, world, &line, "argument.dimension.invalid(a:b)");

    let area = format!("fillbiome {x} {y} {z} {} {} {}", x + 3, y + 3, z + 3);
    command(bot, &format!("{area} minecraft:desert"));
    let filled = answer(bot, world, "commands.fillbiome.success.count(");
    play_until(bot, world, |w| w.rebiomed.contains(&(x >> 4, z >> 4)));
    let line = format!("{area} minecraft:plains replace #minecraft:is_nether");
    done(bot, world, &line, "commands.fillbiome.success.count(0, ");
    let line = format!("{area} minecraft:plains replace #minecraft:no_such");
    done(
        bot,
        world,
        &line,
        "argument.resource_tag.not_found(minecraft:no_such, minecraft:worldgen/biome)",
    );
    let line = format!("{area} minecraft:plains replace minecraft:jungle");
    done(bot, world, &line, "commands.fillbiome.success.count(0, ");
    command(bot, &format!("{area} minecraft:plains replace minecraft:desert"));
    assert_eq!(answer(bot, world, "commands.fillbiome.success.count("), filled);

    // середина в стороне: иначе жребий мог бы вернуть на то же место или на поставленные блоки
    let line = format!("spreadplayers {} {} 0 3 false @s", x + 4, z + 5);
    done(bot, world, &line, "commands.spreadplayers.success.entities(1, ");
    play_until(bot, world, |w| {
        let [px, py, pz] = w.spawn;
        py == at[1] && (px - at[0] - 4.0).abs() <= 3.5 && (pz - at[2] - 5.0).abs() <= 3.5
    });
    done(
        bot,
        world,
        &format!("spreadplayers {x} {z} 100 1 false @a"),
        "commands.spreadplayers.failed.entities(2, ",
    );
    done(
        bot,
        world,
        &format!("spreadplayers {x} {z} 0 3 under -100 false @s"),
        "commands.spreadplayers.failed.invalid.height(-100, -64)",
    );
    // дальние чанки сначала грузятся
    done(
        bot,
        world,
        "spreadplayers 1000 1000 0 2 false @s",
        "commands.spreadplayers.success.entities(1, ",
    );
    play_until(bot, world, |w| (w.spawn[0] - 1000.0).abs() <= 3.0);
    duel.finish();
}

/// `worldborder`, `tick` и `forceload`.
#[test]
fn world_commands() {
    let Some(mut duel) = Duel::start() else {
        return;
    };
    let Duel {
        bot,
        world,
        foe,
        seen,
        console,
        ..
    } = &mut duel;
    assert!(console.run("op Striker"));
    answer(bot, world, "chat.type.admin");

    let say = |bot: &mut Bot, world: &mut World, line: &str, reply: &str| {
        done(bot, world, line, reply);
    };
    for (line, reply) in [
        ("worldborder get", "commands.worldborder.get(59999968)"),
        ("worldborder set 100", "commands.worldborder.set.immediate(100.0)"),
        ("worldborder set 100", "commands.worldborder.set.failed.nochange"),
        ("worldborder set 0.5", "commands.worldborder.set.failed.small"),
        ("worldborder add -200", "commands.worldborder.set.failed.small"),
        ("worldborder center 0 0", "commands.worldborder.center.success(0.50, 0.50)"),
        ("worldborder add 100 1s", "commands.worldborder.set.grow(200.0, 1.00)"),
        ("worldborder damage amount 1", "commands.worldborder.damage.amount.success(1.00)"),
        ("worldborder damage buffer 0", "commands.worldborder.damage.buffer.success(0.00)"),
        ("worldborder damage buffer 0", "commands.worldborder.damage.buffer.failed"),
        ("worldborder warning time 2s", "commands.worldborder.warning.time.success(2.00)"),
    ] {
        say(bot, world, line, reply);
    }
    play_until(foe, seen, |w| {
        w.border == ["size 100", "center 0.5 0.5", "lerp 100 200"] && (w.health - 20.0).abs() < 0.01
    });
    // стена уезжает от игроков: за ней больно
    say(
        bot,
        world,
        "worldborder center 3000 3000",
        "commands.worldborder.center.success",
    );
    play_until(foe, seen, |w| w.health < 20.0);
    say(
        bot,
        world,
        "worldborder center 0 0",
        "commands.worldborder.center.success",
    );

    for (line, reply) in [
        ("tick step", "commands.tick.step.fail"),
        ("tick freeze", "commands.tick.status.frozen"),
        ("tick step 2", "commands.tick.step.success(2)"),
        ("tick rate 40", "commands.tick.rate.success(40.0)"),
        ("tick query", "commands.tick.query.percentiles("),
        ("tick sprint stop", "commands.tick.sprint.stop.fail"),
        ("tick unfreeze", "commands.tick.status.running"),
        // отчет идет от имени сервера, операторам он виден серым
        (
            "tick sprint 30",
            "chat.type.admin(Server, commands.tick.sprint.report(",
        ),
    ] {
        say(bot, world, line, reply);
    }
    play_until(foe, seen, |w| {
        w.pace.contains(&(20.0, true)) && w.pace.contains(&(40.0, false))
    });

    for (line, reply) in [
        ("forceload query", "commands.forceload.added.none(minecraft:overworld)"),
        (
            "forceload add 1000 1000",
            "commands.forceload.added.single([62, 62], minecraft:overworld)",
        ),
        ("forceload add 1000 1000", "commands.forceload.added.failure"),
        (
            "forceload query 1000 1000",
            "commands.forceload.query.success([62, 62], minecraft:overworld)",
        ),
        (
            "forceload add -1 -1 16 0",
            "commands.forceload.added.multiple(6, minecraft:overworld, [-1, -1], [1, 0])",
        ),
        ("forceload add 0 0 4000 4000", "commands.forceload.toobig(256, 63001)"),
        (
            "forceload remove 1000 1000",
            "commands.forceload.removed.single([62, 62], minecraft:overworld)",
        ),
        ("forceload remove all", "commands.forceload.removed.all(minecraft:overworld)"),
    ] {
        say(bot, world, line, reply);
    }
    duel.finish();
}

/// Бой двух игроков: урон мечом, толчок, крит в падении, износ и сообщение о смерти.
#[test]
fn players_fight_with_cooldown_crits_and_death_messages() {
    let Some(mut duel) = Duel::start() else {
        return;
    };
    let Duel {
        bot,
        world,
        foe,
        seen,
        foe_id,
        console,
        ..
    } = &mut duel;
    let foe_id = *foe_id;
    assert!(console.run("give Striker diamond_sword"));
    play_until(bot, world, |w| {
        w.inventory.get(36).is_some_and(|s| s.is_some())
    });
    let at = world.spawn;
    stand_at(bot, at);
    // меч копит силу 12.5 тика
    std::thread::sleep(Duration::from_millis(1200));

    hit(bot, foe_id);
    play_until(foe, seen, |w| w.health == 13.0);
    play_until(foe, seen, |w| {
        w.damaged.iter().any(|d| d.0 == foe_id)
            && w.tilted.contains(&foe_id)
            && w.pushed.contains(&foe_id)
    });
    // стоя на месте с мечом бьют размашисто
    let sweep = report_id(
        "minecraft:sound_event",
        "minecraft:entity.player.attack.sweep",
    );
    play_until(bot, world, |w| {
        w.sounds.contains(&sweep) && w.worn.get(36) == Some(&1)
    });

    // подпрыгнул и бьет, пока падает: крит в полтора раза
    std::thread::sleep(Duration::from_millis(1200));
    move_to(bot, [at[0], at[1] + 1.0, at[2]]);
    move_to(bot, [at[0], at[1] + 0.5, at[2]]);
    hit(bot, foe_id);
    play_until(foe, seen, |w| w.health == 2.5);
    play_until(bot, world, |w| w.swings.contains(&(foe_id, 4)));
    stand_at(bot, at);

    std::thread::sleep(Duration::from_millis(1200));
    hit(bot, foe_id);
    let message = answer(bot, world, "death.attack.player");
    assert_eq!(message, "death.attack.player(Victim, Striker)");
    play_until(foe, seen, |w| !w.deaths.is_empty());
    play_until(bot, world, |w| w.worn.get(36) == Some(&3));

    duel.finish();
}

/// Щелчок правой кнопкой по воздуху главной рукой.
fn raise(bot: &mut Bot, sequence: i32) {
    let mut w = Writer::packet(ids::play_sb::USE_ITEM);
    w.varint(0);
    w.varint(sequence);
    w.f32(0.0);
    w.f32(0.0);
    bot.send(w);
}

/// Щит принимает удар спереди и изнашивается, топор сбивает его на пять секунд.
#[test]
fn shields_block_from_the_front_until_an_axe_breaks_them() {
    let Some(mut duel) = Duel::start() else {
        return;
    };
    let Duel {
        bot,
        world,
        foe,
        seen,
        foe_id,
        console,
        ..
    } = &mut duel;
    let foe_id = *foe_id;
    assert!(console.run("give Victim shield"));
    assert!(console.run("give Striker diamond_sword"));
    assert!(console.run("give Striker diamond_axe"));
    play_until(foe, seen, |w| {
        w.inventory.get(36).is_some_and(|s| s.is_some())
    });
    play_until(bot, world, |w| {
        w.inventory.get(37).is_some_and(|s| s.is_some())
    });
    // бивший перед щитом: жертва смотрит на юг
    let at = world.spawn;
    stand_at(bot, [at[0], at[1], at[2] + 1.0]);
    raise(foe, 1);
    std::thread::sleep(Duration::from_millis(1200));

    let thud = report_id("minecraft:sound_event", "minecraft:item.shield.block");
    let nodamage = report_id(
        "minecraft:sound_event",
        "minecraft:entity.player.attack.nodamage",
    );
    hit(bot, foe_id);
    play_until(bot, world, |w| w.sounds.contains(&nodamage));
    // меч бьет на семь: щит теряет единицу и еще семь
    play_until(foe, seen, |w| {
        w.sounds.contains(&thud) && w.worn.get(36) == Some(&8)
    });
    assert_eq!(seen.health, 20.0);
    assert!(!seen.damaged.iter().any(|d| d.0 == foe_id));

    // топор тоже не проходит, но щит сбит
    hold_slot(bot, 1);
    std::thread::sleep(Duration::from_millis(1500));
    hit(bot, foe_id);
    play_until(foe, seen, |w| {
        w.cooldowns.contains(&("minecraft:shield".to_string(), 100))
    });
    assert_eq!(seen.health, 20.0);
    raise(foe, 2);
    std::thread::sleep(Duration::from_millis(1500));
    hit(bot, foe_id);
    play_until(foe, seen, |w| w.health == 11.0);
    // перезарядка кончается сама
    play_until(foe, seen, |w| {
        w.cooldowns.contains(&("minecraft:shield".to_string(), 0))
    });
    duel.finish();
}

/// Настройки селекторов отбирают игроков по расстоянию, порядку, имени и режиму.
#[test]
fn selector_options_pick_players() {
    let Some(mut duel) = Duel::start() else {
        return;
    };
    let Duel {
        bot,
        world,
        foe,
        seen,
        console,
        ..
    } = &mut duel;
    let item = |name: &str| report_id("minecraft:item", name);
    let at = world.spawn;
    let here = format!("x={},y={},z={}", at[0], at[1], at[2]);
    assert!(console.run(&format!("tp Victim {} {} {}", at[0] + 10.0, at[1], at[2])));

    // ближние получают палку, дальний камень
    assert!(console.run(&format!("give @a[{here},distance=..3] stick")));
    assert!(console.run(&format!("give @a[{here},sort=furthest,limit=1] stone")));
    play_until(bot, world, |w| {
        w.inventory.get(36) == Some(&Some((item("minecraft:stick"), 1)))
    });
    play_until(foe, seen, |w| {
        w.inventory.get(36) == Some(&Some((item("minecraft:stone"), 1)))
    });

    assert!(console.run("gamemode creative Victim"));
    assert!(console.run("give @e[type=player,gamemode=!creative] dirt 2"));
    assert!(console.run("give @a[name=Victim] sand 3"));
    play_until(bot, world, |w| {
        w.inventory.get(37) == Some(&Some((item("minecraft:dirt"), 2)))
    });
    play_until(foe, seen, |w| {
        w.inventory.get(37) == Some(&Some((item("minecraft:sand"), 3)))
    });
    // ящик на восток от точки возрождения захватывает только бившего
    assert!(console.run(&format!("give @a[{here},dx=2] gravel")));
    play_until(bot, world, |w| {
        w.inventory.get(38) == Some(&Some((item("minecraft:gravel"), 1)))
    });
    assert_eq!(seen.inventory.get(38), Some(&None));
    duel.finish();
}

/// Ждет, пока на глаза покажется существо названного вида, и отдает номер его сущности.
fn spot(bot: &mut Bot, world: &mut World, name: &str) -> i32 {
    let kind = report_id("minecraft:entity_type", name);
    let seen = |w: &World| {
        let mut shown = w.kinds.iter().filter(|k| *k.1 == kind);
        shown.find(|k| w.entities.contains_key(k.0)).map(|k| *k.0)
    };
    play_until(bot, world, |w| seen(w).is_some());
    seen(world).unwrap()
}

/// Существа: призыв, удар и смерть с добычей, погоня монстра и взрыв крипера.
#[test]
fn mobs_are_summoned_hunt_and_drop_loot() {
    let Some(mut duel) = Duel::start() else {
        return;
    };
    let Duel {
        bot,
        world,
        console,
        ..
    } = &mut duel;
    assert!(console.run("gamemode spectator Victim"));
    assert!(console.run("gamerule spawn_mobs false"));
    assert!(console.run("gamerule mob_griefing false"));
    // кто успел появиться в пещерах до запрета, убирается: иначе вместо призванного найдется он
    console.run("kill @e[type=!player]");
    let until = Instant::now() + Duration::from_secs(2);
    play_until(bot, world, |_| Instant::now() > until);
    world.kinds.clear();
    // ровная площадка под открытым небом высоко над местностью
    let [x, y, z] = world.spawn.map(|v| v.floor() as i32);
    let floor = y + 30;
    assert!(console.run(&format!(
        "fill {} {} {} {} {} {} stone",
        x - 8,
        floor - 1,
        z - 8,
        x + 8,
        floor - 1,
        z + 8
    )));
    let at = [f64::from(x) + 0.5, f64::from(floor), f64::from(z) + 0.5];
    assert!(console.run(&format!("tp Striker {} {} {}", at[0], at[1], at[2])));
    assert!(console.run("give Striker diamond_sword"));
    play_until(bot, world, |w| {
        w.inventory.get(36).is_some_and(|s| s.is_some())
    });
    stand_at(bot, at);

    let summon = |name: &str, away: f64| {
        let line = format!("summon {name} {} {} {}", at[0] + away, at[1], at[2]);
        assert!(console.run(&line));
    };
    summon("cow", 2.0);
    let cow = spot(bot, world, "minecraft:cow");
    // меч копит силу 12.5 тика
    std::thread::sleep(Duration::from_millis(1200));
    hit(bot, cow);
    // здоровье (поле 9) было 10, меч снимает семь
    play_until(bot, world, |w| w.data.get(&(cow, 9)) == Some(&3));
    std::thread::sleep(Duration::from_millis(1200));
    // корова убегает, поэтому добивает команда
    assert!(console.run("kill @e[type=cow]"));
    play_until(bot, world, |w| {
        w.statuses.contains(&(cow, 3)) && w.statuses.contains(&(cow, 60))
    });
    play_until(bot, world, |w| !w.entities.contains_key(&cow));
    let beef = report_id("minecraft:item", "minecraft:beef");
    // корова могла упасть рядом, тогда мясо уже подобрано
    play_until(bot, world, |w| {
        let mut seen = w.items.values().chain(w.inventory.iter().flatten());
        seen.any(|s| s.0 == beef)
    });

    // зомби сам доходит до игрока и бьет: на легкой сложности из трех остается 2.5
    summon("zombie", 6.0);
    let zombie = spot(bot, world, "minecraft:zombie");
    play_until(bot, world, |w| w.health == 17.5);
    assert!(
        world.entities[&zombie][0] < at[0] + 3.0,
        "{:?}",
        world.entities[&zombie]
    );
    assert!(console.run("kill @e[type=zombie]"));
    play_until(bot, world, |w| !w.entities.contains_key(&zombie));

    // крипер взводится рядом и взрывается; на тяжелой сложности насмерть, блоки по правилу целы
    assert!(console.run("difficulty hard"));
    world.blocks.clear();
    summon("creeper", 2.5);
    let creeper = spot(bot, world, "minecraft:creeper");
    play_until(bot, world, |w| !w.deaths.is_empty());
    let message = answer(bot, world, "death.attack.explosion");
    assert_eq!(
        message,
        "death.attack.explosion.player(Striker, entity.minecraft.creeper)"
    );
    play_until(bot, world, |w| !w.entities.contains_key(&creeper));
    // метка: все изменения блоков от взрыва пришли бы раньше нее
    let mark = (x - 8, floor, z - 8);
    let line = format!("setblock {} {} {} glass", mark.0, mark.1, mark.2);
    assert!(console.run(&line));
    play_until(bot, world, |w| w.blocks.contains_key(&mark));
    let high: Vec<_> = world.blocks.keys().filter(|p| p.1 >= floor - 1).collect();
    assert_eq!(high, vec![&mark]);
    duel.finish();
}

/// Слизень допрыгивает до игрока и ранит касанием, а убитый распадается на меньших.
#[test]
fn slimes_hop_reach_the_player_and_split() {
    let Some(mut duel) = Duel::start() else {
        return;
    };
    let at = arena(&mut duel);
    let Duel {
        bot,
        world,
        console,
        ..
    } = &mut duel;
    let line = format!(
        "summon slime {} {} {} {{Size:3}}",
        at[0] + 5.0,
        at[1],
        at[2]
    );
    assert!(console.run(&line));
    let big = spot(bot, world, "minecraft:slime");
    // размер клиент берет из поля 18
    play_until(bot, world, |w| w.data.get(&(big, 18)) == Some(&4));
    // сила слизня равна размеру, на легкой сложности из четырех остается три
    play_until(bot, world, |w| w.health == 17.0);
    assert!(
        world.entities[&big][0] < at[0] + 4.0,
        "{:?}",
        world.entities[&big]
    );
    assert!(console.run("gamemode creative Striker"));
    assert!(console.run("kill @e[type=slime]"));
    play_until(bot, world, |w| !w.entities.contains_key(&big));
    let slime = report_id("minecraft:entity_type", "minecraft:slime");
    let halves = |w: &World| {
        let alive = w.entities.keys();
        alive
            .filter(|&id| w.kinds.get(id) == Some(&slime) && w.data.get(&(*id, 18)) == Some(&2))
            .count()
    };
    play_until(bot, world, |w| halves(w) >= 2);
    assert!(halves(world) <= 4);
    duel.finish();
}

/// Всполох разгорается и бьет огненными шарами, гаст раскрывает пасть и стреляет взрывным,
/// а отбитый рукой шар летит обратно.
#[test]
fn blazes_and_ghasts_shoot_fireballs() {
    let Some(mut duel) = Duel::start() else {
        return;
    };
    let at = arena(&mut duel);
    let Duel {
        bot,
        world,
        console,
        ..
    } = &mut duel;
    assert!(console.run("gamerule mob_griefing false"));
    let summon = |console: &mut column_server::Console, name: &str, away: f64| {
        let line = format!("summon {name} {} {} {}", at[0] + away, at[1], at[2]);
        assert!(console.run(&line));
    };
    summon(console, "blaze", 7.0);
    let blaze = spot(bot, world, "minecraft:blaze");
    // разгорается, поле 16
    play_until(bot, world, |w| w.data.get(&(blaze, 16)) == Some(&1));
    appeared(bot, world, "small_fireball");
    play_until(bot, world, |w| w.health < 20.0);
    assert!(console.run("kill @e[type=blaze]"));

    summon(console, "ghast", 24.0);
    let ghast = spot(bot, world, "minecraft:ghast");
    play_until(bot, world, |w| w.data.get(&(ghast, 16)) == Some(&1));
    // смотреть на гаста, чтобы отбитый шар летел к нему
    let mut turn = Writer::packet(ids::play_sb::MOVE_PLAYER_POS_ROT);
    for v in at {
        turn.f64(v);
    }
    turn.f32(-90.0);
    turn.f32(-6.0);
    turn.u8(1);
    bot.send(turn);
    let ball = appeared(bot, world, "fireball");
    // в тесте нельзя точно угадать тик, когда шар окажется под рукой
    for _ in 0..150 {
        hit(bot, ball);
        std::thread::sleep(Duration::from_millis(10));
    }
    play_until(bot, world, |w| {
        w.statuses.contains(&(ghast, 3))
            || w.entities.get(&ball).is_some_and(|p| p[0] > at[0] + 9.0)
    });
    duel.finish();
}

/// Эндермен кричит от взгляда в глаза, бьет отвернувшегося и прыгает из воды, а ведьма
/// бросает в игрока склянки.
#[test]
fn endermen_hate_stares_and_witches_throw_potions() {
    let Some(mut duel) = Duel::start() else {
        return;
    };
    let at = arena(&mut duel);
    let Duel {
        bot,
        world,
        console,
        ..
    } = &mut duel;
    let face = |bot: &mut Bot, yaw: f32, pitch: f32| {
        let mut turn = Writer::packet(ids::play_sb::MOVE_PLAYER_POS_ROT);
        for v in at {
            turn.f64(v);
        }
        turn.f32(yaw);
        turn.f32(pitch);
        turn.u8(1);
        bot.send(turn);
    };
    // глаза эндермена на высоте 2.55, игрока 1.62
    face(bot, -90.0, -8.8);
    let line = format!("summon enderman {} {} {}", at[0] + 6.0, at[1], at[2]);
    assert!(console.run(&line));
    let ender = spot(bot, world, "minecraft:enderman");
    play_until(bot, world, |w| {
        w.data.get(&(ender, 17)) == Some(&1) && w.data.get(&(ender, 18)) == Some(&1)
    });
    face(bot, 90.0, 0.0);
    play_until(bot, world, |w| w.health < 20.0);

    let stood = world.entities[&ender];
    let cell = stood.map(|v| v.floor() as i32);
    set_block_at(console, (cell[0], cell[1], cell[2]), "water");
    play_until(bot, world, |w| {
        w.entities
            .get(&ender)
            .is_none_or(|p| (p[0] - stood[0]).abs() + (p[2] - stood[2]).abs() > 4.0)
    });
    // вода успела растечься по помосту и унесла бы ведьму вниз
    let [x, y, z] = at.map(|v| v.floor() as i32);
    assert!(console.run(&format!(
        "fill {} {} {} {} {} {} air replace water",
        x - 8,
        y,
        z - 8,
        x + 8,
        y + 1,
        z + 8
    )));
    assert!(console.run("kill @e[type=enderman]"));
    // эндермен мог ударить дважды, а недобитому ведьма кидает вред вместо яда
    assert!(console.run("effect give Striker instant_health 1 5"));

    // помост по восемь блоков в стороны
    let line = format!("summon witch {} {} {}", at[0] + 7.0, at[1], at[2]);
    assert!(console.run(&line));
    spot(bot, world, "minecraft:witch");
    appeared(bot, world, "splash_potion");
    let poison = report_id("minecraft:mob_effect", "minecraft:poison");
    play_until(bot, world, |w| w.effects.keys().any(|k| k.1 == poison));
    duel.finish();
}

/// Поплавок цепляет корову и тянет ее к рыбаку, а в воде дожидается поклевки и приносит улов.
#[test]
fn fishing_rod_hooks_a_cow_and_catches_something() {
    let Some(mut duel) = Duel::start() else {
        return;
    };
    let at = arena(&mut duel);
    let Duel {
        bot,
        world,
        console,
        ..
    } = &mut duel;
    let [x, y, z] = at.map(|v| v.floor() as i32);
    // под бассейном дно, чтобы вода не ушла вниз
    assert!(console.run(&format!(
        "fill {} {} {} {} {} {} stone",
        x + 2,
        y - 2,
        z - 3,
        x + 8,
        y - 2,
        z + 3
    )));
    hand(console, bot, world, "fishing_rod", 1);
    let eye = [at[0], at[1] + 1.62, at[2]];

    // корова позади, чтобы ее добыча не попалась на крючок в бассейне
    let line = format!("summon cow {} {} {}", at[0] - 4.0, at[1], at[2]);
    assert!(console.run(&line));
    let cow = spot(bot, world, "minecraft:cow");
    let stood = world.entities[&cow];
    use_at(bot, eye, [stood[0], stood[1] + 0.9, stood[2]], 1);
    let hook = appeared(bot, world, "fishing_bobber");
    play_until(bot, world, |w| w.data.get(&(hook, 8)) == Some(&(cow + 1)));
    let caught = world.entities[&cow];
    use_at(bot, eye, caught, 2);
    play_until(bot, world, |w| {
        !w.entities.contains_key(&hook) && w.entities[&cow][0] > caught[0] + 0.2
    });
    assert!(console.run("kill @e[type=cow]"));

    assert!(console.run(&format!(
        "fill {} {} {} {} {} {} water",
        x + 2,
        y - 1,
        z - 2,
        x + 7,
        y - 1,
        z + 2
    )));
    // заброс подальше от края бассейна: улов у стенки не выпрыгнет
    use_at(bot, eye, [at[0] + 6.0, at[1], at[2]], 3);
    let hook = appeared(bot, world, "fishing_bobber");
    play_until(bot, world, |w| w.data.get(&(hook, 9)) == Some(&1));
    use_at(bot, eye, [at[0] + 6.0, at[1], at[2]], 4);
    // улов подлетает к ногам, опыт достается сразу
    play_until(bot, world, |w| {
        w.total > 0 && !w.entities.contains_key(&hook)
    });
    play_until(bot, world, |w| !w.taken.is_empty());
    duel.finish();
}

/// Коровы расталкивают друг друга и гибнут в давке, бирка дает имя, поводок тянет и вяжется
/// к забору.
#[test]
fn mobs_push_take_names_and_follow_leashes() {
    let Some(mut duel) = Duel::start() else {
        return;
    };
    let at = arena(&mut duel);
    let Duel {
        bot,
        world,
        console,
        ..
    } = &mut duel;
    let [x, y, z] = at.map(|v| v.floor() as i32);
    let cow_at = |dx: f64| format!("summon cow {} {} {}", at[0] + dx, at[1], at[2]);

    // в одной точке толкать некуда (`Entity.push` требует сдвига), поэтому чуть врозь
    assert!(console.run(&cow_at(4.0)));
    assert!(console.run(&cow_at(4.2)));
    let first = appeared(bot, world, "cow");
    let second = appeared(bot, world, "cow");
    play_until(bot, world, |w| {
        let (a, b) = (w.entities[&first], w.entities[&second]);
        (a[0] - b[0]).hypot(a[2] - b[2]) > 0.5
    });
    // без добычи: подобранное с коров заняло бы руку
    assert!(console.run("gamerule mob_drops false"));
    assert!(console.run("gamerule max_entity_cramming 2"));
    for step in 0..4 {
        assert!(console.run(&cow_at(4.0 + 0.1 * f64::from(step))));
    }
    let cows = report_id("minecraft:entity_type", "minecraft:cow");
    play_until(bot, world, |w| {
        let hurt =
            |(k, &v): (&(i32, u8), &i32)| k.1 == 9 && v < 10 && w.kinds.get(&k.0) == Some(&cows);
        w.data.iter().any(hurt)
    });
    assert!(console.run("gamerule max_entity_cramming 24"));
    assert!(console.run("kill @e[type=cow]"));
    world.kinds.clear();

    console.run("clear Striker");
    // компоненты в give пока не разбираются: бирку с именем кладем под ноги записью NBT
    let tagged = "{PickupDelay:10s,Item:{id:\"minecraft:name_tag\",count:1,components:{\"minecraft:custom_name\":\"Buryonka\"}}}";
    assert!(console.run(&format!(
        "summon item {} {} {} {tagged}",
        at[0], at[1], at[2]
    )));
    let tag = appeared(bot, world, "item");
    play_until(bot, world, |w| holds(w, 36, "name_tag", 1));
    assert!(console.run(&cow_at(3.0)));
    // в пути еще могут быть коровы из давки: своя появилась позже бирки
    let cow = loop {
        let seen = appeared(bot, world, "cow");
        if seen > tag {
            break seen;
        }
    };
    interact(bot, cow);
    play_until(bot, world, |w| w.data.get(&(cow, 2)) == Some(&1));

    hand(console, bot, world, "lead", 1);
    interact(bot, cow);
    play_until(bot, world, |w| w.links.get(&cow).is_some_and(|&h| h != 0));
    let stood = world.entities[&cow];
    // отошли: корова идет следом
    assert!(console.run(&format!("tp Striker {} {} {}", at[0] - 5.0, at[1], at[2])));
    play_until(bot, world, |w| w.entities[&cow][0] < stood[0] - 2.0);
    assert!(console.run(&format!("tp Striker {} {} {}", at[0], at[1], at[2])));

    // дождаться блока: к этому времени телепортация подтверждена и щелчок засчитают
    set_block_at(console, (x, y, z + 2), "oak_fence");
    play_until(bot, world, |w| w.blocks.contains_key(&(x, y, z + 2)));
    click_top(bot, (x, y, z + 2), 1);
    let knot = appeared(bot, world, "leash_knot");
    play_until(bot, world, |w| w.links.get(&cow) == Some(&knot));
    world.kinds.clear();
    hit(bot, knot);
    play_until(bot, world, |w| {
        w.links.get(&cow) == Some(&0) && !w.entities.contains_key(&knot)
    });
    appeared(bot, world, "item");
    // селектор находит по имени с бирки
    assert!(console.run("kill @e[name=Buryonka]"));
    play_until(bot, world, |w| w.data.get(&(cow, 9)) == Some(&0));
    duel.finish();
}

/// Волк берет кость и приручается, садится и встает по щелчку, прыгает к ушедшему хозяину,
/// носит крашеный ошейник и заступается за него; кошка приручается рыбой.
#[test]
fn wolves_and_cats_are_tamed() {
    let Some(mut duel) = Duel::start() else {
        return;
    };
    let at = arena(&mut duel);
    let Duel {
        bot,
        world,
        console,
        ..
    } = &mut duel;
    let near = |dx: f64, dz: f64, kind: &str| {
        format!("summon {kind} {} {} {}", at[0] + dx, at[1], at[2] + dz)
    };
    // щелкает, пока не приручится; на каждую попытку сервер отвечает событием
    let tame = |bot: &mut Bot, world: &mut World, pet: i32| {
        for _ in 0..40 {
            world.statuses.clear();
            interact(bot, pet);
            play_until(bot, world, |w| {
                w.statuses
                    .iter()
                    .any(|&(id, e)| id == pet && (e == 6 || e == 7))
            });
            if world.statuses.contains(&(pet, 7)) {
                return;
            }
        }
        panic!("не приручился");
    };
    let flags = |pet: i32, value: i32| move |w: &World| w.data.get(&(pet, 18)) == Some(&value);

    hand(console, bot, world, "bone", 64);
    assert!(console.run(&near(3.0, 0.0, "wolf")));
    let wolf = appeared(bot, world, "wolf");
    tame(bot, world, wolf);
    // приручен и сидит, здоровье сорок
    play_until(bot, world, flags(wolf, 5));
    play_until(bot, world, |w| w.data.get(&(wolf, 9)) == Some(&40));
    interact(bot, wolf);
    play_until(bot, world, flags(wolf, 4));

    console.run("clear Striker");
    assert!(console.run("give Striker blue_dye"));
    play_until(bot, world, |w| holds(w, 36, "blue_dye", 1));
    interact(bot, wolf);
    play_until(bot, world, |w| w.data.get(&(wolf, 21)) == Some(&11));

    // за двенадцать блоков от хозяина волк прыгает к нему
    let away = [at[0] - 7.0, at[1], at[2] - 7.0];
    assert!(console.run(&format!(
        "tp Striker {} {} {}",
        at[0] + 7.0,
        at[1],
        at[2] + 7.0
    )));
    play_until(bot, world, |w| {
        let [x, _, z] = w.entities[&wolf];
        (x - at[0] - 7.0).abs() < 5.0 && (z - at[2] - 7.0).abs() < 5.0
    });
    assert!(console.run(&format!("tp Striker {} {} {}", away[0], away[1], away[2])));
    play_until(bot, world, |w| {
        let [x, _, z] = w.entities[&wolf];
        (x - away[0]).abs() < 5.0 && (z - away[2]).abs() < 5.0
    });

    // хозяин бьет корову, волк добивает
    assert!(console.run("gamerule mob_drops false"));
    assert!(console.run(&format!(
        "summon cow {} {} {}",
        away[0] + 2.0,
        away[1],
        away[2]
    )));
    let cow = appeared(bot, world, "cow");
    hit(bot, cow);
    play_until(bot, world, |w| w.data.get(&(cow, 9)) == Some(&0));

    hand(console, bot, world, "cod", 64);
    assert!(console.run(&format!(
        "summon cat {} {} {}",
        away[0] + 2.0,
        away[1],
        away[2] + 1.0
    )));
    let cat = appeared(bot, world, "cat");
    tame(bot, world, cat);
    play_until(bot, world, flags(cat, 5));
    duel.finish();
}

/// Ночью вдали от игрока сами появляются чудовища, а `spawn_monsters` это отключает.
#[test]
fn monsters_appear_at_night() {
    let Some(mut duel) = Duel::start() else {
        return;
    };
    let Duel {
        bot,
        world,
        console,
        ..
    } = &mut duel;
    assert!(console.run("gamemode spectator Victim"));
    assert!(console.run("gamerule spawn_monsters false"));
    // кто успел появиться в пещерах до запрета, убирается
    assert!(console.run("kill @e[type=!player]"));
    assert!(console.run("time set midnight"));
    let kinds: Vec<i32> = [
        "zombie",
        "zombie_villager",
        "skeleton",
        "creeper",
        "spider",
        "enderman",
        "witch",
    ]
    .iter()
    .map(|name| report_id("minecraft:entity_type", &format!("minecraft:{name}")))
    .collect();
    let monsters = |w: &World| w.kinds.values().filter(|k| kinds.contains(k)).count();
    stand_at(bot, world.spawn);
    let until = Instant::now() + Duration::from_secs(1);
    play_until(bot, world, |_| Instant::now() > until);
    world.kinds.clear();
    // пока запрещено, за две секунды никто не появится
    let until = Instant::now() + Duration::from_secs(2);
    play_until(bot, world, |_| Instant::now() > until);
    assert_eq!(monsters(world), 0);
    assert!(console.run("gamerule spawn_monsters true"));
    play_until(bot, world, |w| monsters(w) > 0);
    duel.finish();
}

/// Яйцо по клетке спавнера задает ей вид, и рядом с игроком из нее выходят мобы.
#[test]
fn spawner_cells_take_an_egg_and_spawn() {
    let Some(mut duel) = Duel::start() else {
        return;
    };
    let Duel {
        bot,
        world,
        console,
        ..
    } = &mut duel;
    assert!(console.run("gamemode spectator Victim"));
    assert!(console.run("gamerule spawn_mobs false"));
    let [x, y, z] = world.spawn.map(|v| v.floor() as i32);
    let floor = y + 30;
    assert!(console.run(&format!(
        "fill {} {} {} {} {} {} stone",
        x - 8,
        floor - 1,
        z - 8,
        x + 8,
        floor - 1,
        z + 8
    )));
    let at = [f64::from(x) + 0.5, f64::from(floor), f64::from(z) + 0.5];
    assert!(console.run(&format!("tp Striker {} {} {}", at[0], at[1], at[2])));
    let cage = (x + 2, floor, z);
    assert!(console.run(&format!(
        "setblock {} {} {} spawner",
        cage.0, cage.1, cage.2
    )));
    // всполоху свет не помеха, в отличие от большинства чудовищ
    assert!(console.run("give Striker blaze_spawn_egg"));
    play_until(bot, world, |w| {
        w.inventory.get(36).is_some_and(|s| s.is_some()) && w.blocks.contains_key(&cage)
    });
    stand_at(bot, at);
    click_top(bot, cage, 1);
    // яйцо потрачено, а клиенту ушли данные клетки
    play_until(bot, world, |w| {
        w.block_entities.contains_key(&cage) && w.inventory.get(36) == Some(&None)
    });
    let blaze = spot(bot, world, "minecraft:blaze");
    assert!(world.entities.contains_key(&blaze));
    duel.finish();
}

/// Житель берется за ремесло у компостера и торгует: плата уходит, товар приходит, а сделка
/// тратится. Без ремесла он только мотает головой.
#[test]
fn villagers_take_jobs_and_trade() {
    let Some(mut duel) = Duel::start() else {
        return;
    };
    let at = arena(&mut duel);
    let Duel {
        bot,
        world,
        console,
        ..
    } = &mut duel;
    assert!(console.run("time set day"));
    let [x, y, z] = at.map(|v| v.floor() as i32);
    let item = |name: &str| report_id("minecraft:item", &format!("minecraft:{name}"));
    let summon = format!("summon villager {} {} {}", at[0] + 2.0, at[1], at[2]);
    assert!(console.run(&summon));
    let villager = appeared(bot, world, "villager");
    interact(bot, villager);
    play_until(bot, world, |w| {
        w.data.get(&(villager, 18)).is_some_and(|&v| v > 0)
    });
    assert!(world.screen.is_none());

    console.run("clear Striker");
    let goods = ["wheat", "potato", "carrot", "beetroot", "emerald"];
    for name in goods {
        assert!(console.run(&format!("give Striker {name} 64")));
    }
    play_until(bot, world, |w| holds(w, 40, "emerald", 64));

    set_block_at(console, (x + 3, y, z), "composter");
    let farmer = report_id("minecraft:villager_profession", "minecraft:farmer");
    play_until(bot, world, |w| {
        w.data.get(&(villager, 19)) == Some(&(farmer * 10 + 1))
    });
    interact(bot, villager);
    play_until(bot, world, |w| {
        w.screen.is_some() && !w.offers.is_empty() && w.window.len() == 39
    });
    assert_eq!(world.merchant, (1, 0));
    let ((price, count), sell, uses) = world.offers[0];
    assert_eq!(uses, 0);
    assert!(goods.iter().any(|g| item(g) == price), "плата фермера");

    let mut select = Writer::packet(ids::play_sb::SELECT_TRADE);
    select.varint(0);
    bot.send(select);
    play_until(bot, world, |w| w.window[2] == Some(sell));
    assert_eq!(world.window[0], Some((price, 64)));
    click_slot(bot, world, 2, 0, 0);
    play_until(bot, world, |w| {
        w.cursor == Some(sell) && w.offers[0].2 == 1 && w.window[0] == Some((price, 64 - count))
    });
    assert!(world.merchant.1 > 0, "житель без опыта");

    // с опытом ремесло держится и без компостера, а сделки помнят, сколько их брали
    close_screen(bot, world);
    set_block_at(console, (x + 3, y, z), "air");
    let until = Instant::now() + Duration::from_secs(2);
    play_until(bot, world, |_| Instant::now() > until);
    world.offers.clear();
    bring_back(console, at);
    interact(bot, villager);
    play_until(bot, world, |w| !w.offers.is_empty());
    assert_eq!(world.offers[0].2, 1);
}

/// Возвращает жителя на два блока от игрока: без собеседника он гуляет и уходит дальше руки.
fn bring_back(console: &column_server::Console, at: [f64; 3]) {
    let (x, y, z) = (at[0] + 2.0, at[1], at[2]);
    assert!(console.run(&format!("tp @e[type=villager] {x} {y} {z}")));
}

/// Предмет и его чары из стопки в сетевом виде; прочих компонентов у нее быть не должно.
fn charms(stack: &[u8]) -> (i32, Vec<(i32, i32)>) {
    let mut r = Reader::new(stack);
    r.varint().unwrap();
    let item = r.varint().unwrap();
    let (added, removed) = (r.varint().unwrap(), r.varint().unwrap());
    assert_eq!(removed, 0);
    let mut all = Vec::new();
    for _ in 0..added {
        let kind = r.varint().unwrap();
        assert!(kind == 13 || kind == 42, "компонент {kind}");
        for _ in 0..r.varint().unwrap() {
            all.push((r.varint().unwrap(), r.varint().unwrap()));
        }
    }
    (item, all)
}

/// Стол зачарований: цены по полкам, подсказка, уровни и лазурит за строку.
#[test]
fn enchanting_table_spends_levels_and_lapis() {
    let Some(mut duel) = Duel::start() else {
        return;
    };
    let at = arena(&mut duel);
    let Duel {
        bot,
        world,
        console,
        ..
    } = &mut duel;
    let [x, y, z] = at.map(|v| v.floor() as i32);
    let table = (x + 2, y, z);
    set_block_at(console, table, "enchanting_table");
    for side in [z - 2, z + 2] {
        assert!(console.run(&format!(
            "fill {x} {y} {side} {} {} {side} bookshelf",
            x + 4,
            y + 1
        )));
    }
    for given in ["diamond_sword", "lapis_lazuli 10", "book"] {
        assert!(console.run(&format!("give Striker {given}")));
    }
    assert!(console.run("experience add Striker 40 levels"));
    play_until(bot, world, |w| w.level == 40 && holds(w, 38, "book", 1));

    click_top(bot, table, 1);
    let menu = report_id("minecraft:menu", "minecraft:enchantment");
    play_until(bot, world, |w| {
        w.screen.is_some_and(|s| s.1 == menu) && w.window.len() == 38 && w.bars[4] == -1
    });
    assert_eq!(world.bars[..3], [0; 3]);
    let seed = world.bars[3];

    let slot = |w: &World, at: usize| w.window.get(at).copied().flatten();
    let item = |name: &str| report_id("minecraft:item", name);
    let (sword, lapis) = (item("minecraft:diamond_sword"), item("minecraft:lapis_lazuli"));
    let (book, filled) = (item("minecraft:book"), item("minecraft:enchanted_book"));
    click_slot(bot, world, 29, 0, 1);
    click_slot(bot, world, 30, 0, 1);
    // полоски приходят по одной, уровень подсказки третьей строки последним
    play_until(bot, world, |w| {
        slot(w, 0) == Some((sword, 1)) && slot(w, 1) == Some((lapis, 10)) && w.bars[9] > 0
    });
    // пятнадцать полок и больше: третья строка стоит тридцать
    assert_eq!(world.bars[2], 30);
    assert!(world.bars[..3].iter().all(|&cost| cost > 0), "{:?}", world.bars);
    let clue = (i32::from(world.bars[6]), i32::from(world.bars[9]));
    assert!(clue.0 >= 0 && clue.1 > 0, "{:?}", world.bars);

    let press = |bot: &mut Bot, world: &World, row: i32| {
        let mut w = Writer::packet(ids::play_sb::CONTAINER_BUTTON_CLICK);
        w.varint(world.screen.unwrap().0);
        w.varint(row);
        bot.send(w);
    };
    press(bot, world, 2);
    play_until(bot, world, |w| {
        w.level == 37 && slot(w, 1) == Some((lapis, 7)) && w.bars[2] == 0 && w.bars[3] != seed
    });
    play_until(bot, world, |w| !w.first_slot.is_empty());
    let (got, list) = charms(&world.first_slot);
    assert_eq!(got, sword);
    assert!(list.contains(&clue), "подсказка {clue:?} среди {list:?}");
    let used = report_id("minecraft:sound_event", "minecraft:block.enchantment_table.use");
    play_until(bot, world, |w| w.sounds.contains(&used));

    // книга становится зачарованной и берет чары из своей строки
    click_slot(bot, world, 0, 0, 1);
    play_until(bot, world, |w| slot(w, 0).is_none());
    let at_book = (2..38).find(|&i| slot(world, i) == Some((book, 1)));
    click_slot(bot, world, at_book.expect("книга в окне") as i16, 0, 1);
    play_until(bot, world, |w| slot(w, 0) == Some((book, 1)) && w.bars[7] > 0);
    let clue = (i32::from(world.bars[4]), i32::from(world.bars[7]));
    press(bot, world, 0);
    play_until(bot, world, |w| {
        w.level == 36 && slot(w, 1) == Some((lapis, 6)) && slot(w, 0) == Some((filled, 1))
    });
    let (got, list) = charms(&world.first_slot);
    assert_eq!(got, filled);
    assert!(list.contains(&clue), "подсказка {clue:?} среди {list:?}");

    // лазурит и вещь возвращаются при закрытии
    close_screen(bot, world);
    play_until(bot, world, |w| {
        let has = |item: i32, count: i32| w.inventory.contains(&Some((item, count)));
        has(lapis, 6) && has(filled, 1) && has(sword, 1)
    });
    duel.finish();
}

/// Площадка высоко над местностью, бивший стоит в ее середине; возвращает его место.
fn arena(duel: &mut Duel) -> [f64; 3] {
    let Duel {
        bot,
        world,
        console,
        ..
    } = duel;
    assert!(console.run("gamemode spectator Victim"));
    assert!(console.run("gamerule spawn_mobs false"));
    // появившиеся в пещерах до запрета мешали бы искать призванных
    console.run("kill @e[type=!player]");
    let until = Instant::now() + Duration::from_secs(2);
    play_until(bot, world, |_| Instant::now() > until);
    world.kinds.clear();
    let [x, y, z] = world.spawn.map(|v| v.floor() as i32);
    let floor = y + 30;
    assert!(console.run(&format!(
        "fill {} {} {} {} {} {} stone",
        x - 8,
        floor - 1,
        z - 8,
        x + 8,
        floor - 1,
        z + 8
    )));
    let at = [f64::from(x) + 0.5, f64::from(floor), f64::from(z) + 0.5];
    assert!(console.run(&format!("tp Striker {} {} {}", at[0], at[1], at[2])));
    play_until(bot, world, |w| w.spawn == at);
    stand_at(bot, at);
    at
}

/// Номер прилетевшей сущности этого типа.
fn appeared(bot: &mut Bot, world: &mut World, name: &str) -> i32 {
    let kind = report_id("minecraft:entity_type", &format!("minecraft:{name}"));
    play_until(bot, world, |w| w.kinds.values().any(|&k| k == kind));
    let found = world.kinds.iter().find(|(_, k)| **k == kind);
    let id = *found.unwrap().0;
    world.kinds.remove(&id);
    id
}

fn holds(world: &World, slot: usize, item: &str, count: i32) -> bool {
    let item = report_id("minecraft:item", &format!("minecraft:{item}"));
    world.inventory.get(slot) == Some(&Some((item, count)))
}

/// Стрела из натянутого лука ранит, воткнувшуюся в пол подбирают обратно.
#[test]
fn arrows_hurt_stick_and_are_picked_up() {
    let Some(mut duel) = Duel::start() else {
        return;
    };
    let at = arena(&mut duel);
    let Duel {
        bot,
        world,
        console,
        ..
    } = &mut duel;
    assert!(console.run("give Striker bow"));
    assert!(console.run("give Striker arrow 4"));
    play_until(bot, world, |w| holds(w, 37, "arrow", 4));
    let line = format!(
        "summon iron_golem {} {} {} {{NoAI:1b}}",
        at[0] + 5.0,
        at[1],
        at[2]
    );
    assert!(console.run(&line));
    let golem = spot(bot, world, "minecraft:iron_golem");
    let eye = [at[0], at[1] + 1.62, at[2]];
    let shoot = |bot: &mut Bot, target: [f64; 3], sequence: i32| {
        use_at(bot, eye, target, sequence);
        // лук натягивается секунду
        std::thread::sleep(Duration::from_millis(1200));
        mine(bot, 5, (0, 0, 0), sequence + 1);
    };
    shoot(bot, [at[0] + 5.0, at[1] + 1.4, at[2]], 1);
    let arrow = appeared(bot, world, "arrow");
    // полная тетива бьет на шесть и больше из ста
    play_until(bot, world, |w| {
        w.data.get(&(golem, 9)).is_some_and(|&h| h <= 94)
    });
    play_until(bot, world, |w| !w.entities.contains_key(&arrow));
    play_until(bot, world, |w| holds(w, 37, "arrow", 3));

    shoot(bot, [at[0], at[1], at[2] + 4.0], 3);
    let arrow = appeared(bot, world, "arrow");
    play_until(bot, world, |w| holds(w, 37, "arrow", 2));
    // дрожь в полсекунды, потом ее можно взять
    std::thread::sleep(Duration::from_millis(1000));
    stand_at(bot, [at[0], at[1], at[2] + 3.0]);
    play_until(bot, world, |w| {
        holds(w, 37, "arrow", 3) && !w.entities.contains_key(&arrow)
    });
    duel.finish();
}

/// Арбалет заряжается удержанием и стреляет по щелчку; пробивание прошивает насквозь, тройной
/// выстрел выпускает три стрелы.
#[test]
fn crossbows_load_pierce_and_fan_out() {
    let Some(mut duel) = Duel::start() else {
        return;
    };
    let at = arena(&mut duel);
    let Duel {
        bot,
        world,
        console,
        ..
    } = &mut duel;
    // номера чар идут по порядку имен, как в присланном реестре
    let folder = concat!(env!("CARGO_MANIFEST_DIR"), "/../../reference/vanilla-data");
    let mut enchantments: Vec<_> =
        std::fs::read_dir(format!("{folder}/data/minecraft/enchantment"))
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
    enchantments.sort();
    let kind = report_id("minecraft:data_component_type", "minecraft:enchantments");
    let crossbow = report_id("minecraft:item", "minecraft:crossbow");

    assert!(console.run("give Striker crossbow"));
    assert!(console.run("give Striker arrow 4"));
    play_until(bot, world, |w| holds(w, 37, "arrow", 4));
    let golem = report_id("minecraft:entity_type", "minecraft:iron_golem");
    let golems = |w: &World| {
        let seen = w.kinds.iter().filter(|(_, k)| **k == golem);
        seen.map(|(&id, _)| id).collect::<Vec<i32>>()
    };
    for far in [4.0, 7.0] {
        let line = format!(
            "summon iron_golem {} {} {} {{NoAI:1b}}",
            at[0] + far,
            at[1],
            at[2]
        );
        assert!(console.run(&line));
    }
    play_until(bot, world, |w| golems(w).len() == 2);
    let mut pair = golems(world);
    play_until(bot, world, |w| {
        pair.iter().all(|id| w.entities.contains_key(id))
    });
    pair.sort_by(|a, b| world.entities[a][0].total_cmp(&world.entities[b][0]));
    let (near, far) = (pair[0], pair[1]);
    let health = |w: &World, id: i32| w.data.get(&(id, 9)).copied().unwrap_or(100);

    let eye = [at[0], at[1] + 1.62, at[2]];
    let body = [at[0] + 7.0, at[1] + 1.3, at[2]];
    let load = |bot: &mut Bot, sequence: i32| {
        use_at(bot, eye, body, sequence);
        // натяжение длится 25 тиков
        std::thread::sleep(Duration::from_millis(1600));
        mine(bot, 5, (0, 0, 0), sequence + 1);
    };
    load(bot, 1);
    play_until(bot, world, |w| holds(w, 37, "arrow", 3));
    let arrow = report_id("minecraft:entity_type", "minecraft:arrow");
    let arrows = |w: &World| w.kinds.values().filter(|&&k| k == arrow).count();
    assert_eq!(arrows(world), 0, "заряжание не стреляет");
    use_at(bot, eye, body, 3);
    play_until(bot, world, |w| health(w, near) <= 93);
    assert_eq!(
        health(world, far),
        100,
        "обычная стрела застревает в первом"
    );

    let made = |bot: &mut Bot, world: &mut World, name: &str, sequence: i32| {
        world.game_events.clear();
        assert!(console.run("gamemode creative Striker"));
        play_until(bot, world, |w| w.game_events.contains(&(3, 1.0)));
        let file = format!("{name}.json");
        let number = enchantments.iter().position(|e| *e == file).unwrap();
        creative_made(bot, 36, crossbow, 1, &[(kind, &[1, number as u8, 1])]);
        // пакет бота не должен обогнать команду консоли
        std::thread::sleep(Duration::from_millis(300));
        assert!(console.run("gamemode survival Striker"));
        play_until(bot, world, |w| w.game_events.contains(&(3, 0.0)));
        stand_at(bot, at);
        load(bot, sequence);
    };
    made(bot, world, "piercing", 4);
    play_until(bot, world, |w| holds(w, 37, "arrow", 2));
    let before = health(world, near);
    use_at(bot, eye, body, 6);
    play_until(bot, world, |w| {
        health(w, near) < before && health(w, far) <= 93
    });

    made(bot, world, "multishot", 7);
    play_until(bot, world, |w| holds(w, 37, "arrow", 1));
    world.kinds.retain(|_, k| *k != arrow);
    // в землю в стороне от големов
    use_at(bot, eye, [at[0], at[1], at[2] + 6.0], 9);
    play_until(bot, world, |w| arrows(w) == 3);
    duel.finish();
}

/// Копье колет на расстоянии своим пакетом, на разгоне бьет по скорости, а "выпад" бросает вперед.
#[test]
fn spears_jab_charge_and_lunge() {
    let Some(mut duel) = Duel::start() else {
        return;
    };
    let at = arena(&mut duel);
    let Duel {
        bot,
        world,
        console,
        foe,
        seen,
        foe_id,
        ..
    } = &mut duel;
    let folder = concat!(env!("CARGO_MANIFEST_DIR"), "/../../reference/vanilla-data");
    let mut enchantments: Vec<_> =
        std::fs::read_dir(format!("{folder}/data/minecraft/enchantment"))
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
    enchantments.sort();
    let kind = report_id("minecraft:data_component_type", "minecraft:enchantments");
    let spear = report_id("minecraft:item", "minecraft:iron_spear");
    let look = |bot: &mut Bot, yaw: f32, pitch: f32| {
        let mut w = Writer::packet(ids::play_sb::MOVE_PLAYER_ROT);
        w.f32(yaw);
        w.f32(pitch);
        w.u8(1);
        bot.send(w);
    };

    assert!(console.run("give Striker iron_spear"));
    play_until(bot, world, |w| holds(w, 36, "iron_spear", 1));
    let line = format!(
        "summon iron_golem {} {} {} {{NoAI:1b}}",
        at[0] + 3.5,
        at[1],
        at[2]
    );
    assert!(console.run(&line));
    let golem = spot(bot, world, "minecraft:iron_golem");
    let health = |w: &World| w.data.get(&(golem, 9)).copied().unwrap_or(100);
    // на восток и чуть вниз
    look(bot, -90.0, 3.6);
    // копье копит силу почти секунду
    std::thread::sleep(Duration::from_millis(1500));
    mine(bot, 7, (0, 0, 0), 1);
    // урон самого копья: два от предмета и один свой
    play_until(bot, world, |w| health(w) == 97);

    // разгон: шесть блоков в секунду дают пять урона сверх своего
    let start = at[0] - 5.0;
    stand_at(bot, [start, at[1], at[2]]);
    let eye = [start, at[1] + 1.62, at[2]];
    use_at(bot, eye, [at[0] + 3.5, at[1] + 1.4, at[2]], 2);
    std::thread::sleep(Duration::from_millis(900));
    for step in 1..=14 {
        stand_at(bot, [start + 0.3 * f64::from(step), at[1], at[2]]);
        std::thread::sleep(Duration::from_millis(50));
    }
    play_until(bot, world, |w| health(w) == 91);
    mine(bot, 5, (0, 0, 0), 3);

    // чары "выпад": укол в пустоту толкает самого игрока
    assert!(console.run("gamemode creative Striker"));
    world.game_events.clear();
    play_until(bot, world, |w| w.game_events.contains(&(3, 1.0)));
    let number = enchantments.iter().position(|e| e == "lunge.json").unwrap();
    creative_made(bot, 36, spear, 1, &[(kind, &[1, number as u8, 1])]);
    // пакет бота не должен обогнать команду консоли
    std::thread::sleep(Duration::from_millis(300));
    assert!(console.run("gamemode survival Striker"));
    play_until(bot, world, |w| w.game_events.contains(&(3, 0.0)));
    stand_at(bot, at);
    look(bot, 90.0, 0.0);
    std::thread::sleep(Duration::from_millis(1500));
    world.pushed.clear();
    world.sounds.clear();
    mine(bot, 7, (0, 0, 0), 4);
    let lunge = report_id("minecraft:sound_event", "minecraft:item.spear.lunge_1");
    play_until(bot, world, |w| {
        !w.pushed.is_empty() && w.sounds.contains(&lunge)
    });

    // игрока копье ранит и отталкивает
    // целые числа команда сдвинула бы на середину блока
    let victim = [at[0] - 3.0, at[1], at[2]];
    assert!(console.run("gamemode survival Victim"));
    assert!(console.run(&format!(
        "tp Victim {} {} {}",
        victim[0], victim[1], victim[2]
    )));
    play_until(foe, seen, |w| w.spawn == victim);
    stand_at(foe, victim);
    look(bot, 90.0, 3.6);
    std::thread::sleep(Duration::from_millis(1500));
    seen.pushed.clear();
    mine(bot, 7, (0, 0, 0), 5);
    let target = *foe_id;
    play_until(foe, seen, |w| {
        w.health == 17.0 && w.pushed.contains(&target)
    });
    duel.finish();
}

/// Брошенный трезубец ранит и остается лежать, с "верностью" возвращается сам, а в грозу бьет
/// молнией.
#[test]
fn tridents_fly_return_and_call_lightning() {
    let Some(mut duel) = Duel::start() else {
        return;
    };
    let at = arena(&mut duel);
    let Duel {
        bot,
        world,
        console,
        ..
    } = &mut duel;
    let folder = concat!(env!("CARGO_MANIFEST_DIR"), "/../../reference/vanilla-data");
    let mut enchantments: Vec<_> =
        std::fs::read_dir(format!("{folder}/data/minecraft/enchantment"))
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
    enchantments.sort();
    let kind = report_id("minecraft:data_component_type", "minecraft:enchantments");
    let trident = report_id("minecraft:item", "minecraft:trident");

    assert!(console.run("give Striker trident"));
    play_until(bot, world, |w| holds(w, 36, "trident", 1));
    let line = format!(
        "summon iron_golem {} {} {} {{NoAI:1b}}",
        at[0] + 5.0,
        at[1],
        at[2]
    );
    assert!(console.run(&line));
    let golem = spot(bot, world, "minecraft:iron_golem");
    let health = |w: &World| w.data.get(&(golem, 9)).copied().unwrap_or(100);
    let eye = [at[0], at[1] + 1.62, at[2]];
    let body = [at[0] + 5.0, at[1] + 1.4, at[2]];
    let throw = |bot: &mut Bot, target: [f64; 3], sequence: i32| {
        use_at(bot, eye, target, sequence);
        // замах не меньше десяти тиков
        std::thread::sleep(Duration::from_millis(800));
        mine(bot, 5, (0, 0, 0), sequence + 1);
    };

    throw(bot, body, 1);
    let flying = appeared(bot, world, "trident");
    play_until(bot, world, |w| {
        w.inventory.get(36) == Some(&None) && health(w) == 92
    });
    // отскочил и упал перед големом: подходим и подбираем
    std::thread::sleep(Duration::from_millis(1500));
    stand_at(bot, [at[0] + 4.0, at[1], at[2]]);
    play_until(bot, world, |w| {
        holds(w, 36, "trident", 1) && !w.entities.contains_key(&flying)
    });
    stand_at(bot, at);

    let made = |bot: &mut Bot, world: &mut World, name: &str| {
        world.game_events.clear();
        assert!(console.run("gamemode creative Striker"));
        play_until(bot, world, |w| w.game_events.contains(&(3, 1.0)));
        let file = format!("{name}.json");
        let number = enchantments.iter().position(|e| *e == file).unwrap();
        creative_made(bot, 36, trident, 1, &[(kind, &[1, number as u8, 1])]);
        // пакет бота не должен обогнать команду консоли
        std::thread::sleep(Duration::from_millis(300));
        assert!(console.run("gamemode survival Striker"));
        play_until(bot, world, |w| w.game_events.contains(&(3, 0.0)));
        stand_at(bot, at);
    };
    made(bot, world, "loyalty");
    throw(bot, [at[0], at[1], at[2] + 6.0], 3);
    let flying = appeared(bot, world, "trident");
    play_until(bot, world, |w| w.inventory.get(36) == Some(&None));
    // стоять на месте и ждать
    play_until(bot, world, |w| {
        holds(w, 36, "trident", 1) && !w.entities.contains_key(&flying)
    });

    made(bot, world, "channeling");
    assert!(console.run("weather thunder"));
    // гроза набирает силу сто тиков
    let until = Instant::now() + Duration::from_secs(7);
    play_until(bot, world, |_| Instant::now() > until);
    let bolt = report_id("minecraft:entity_type", "minecraft:lightning_bolt");
    world.kinds.retain(|_, k| *k != bolt);
    let before = health(world);
    throw(bot, body, 5);
    play_until(bot, world, |w| {
        w.kinds.values().any(|&k| k == bolt) && health(w) < before
    });
    assert!(console.run("weather clear"));
    duel.finish();
}

/// Брошенное из руки: жемчуг переносит и ранит, склянки разлетаются, снежок тратится.
#[test]
fn thrown_things_land_and_act() {
    let Some(mut duel) = Duel::start() else {
        return;
    };
    let at = arena(&mut duel);
    let Duel {
        bot,
        world,
        console,
        ..
    } = &mut duel;
    let eye = [at[0], at[1] + 1.62, at[2]];
    let under = [at[0], at[1], at[2]];

    assert!(console.run("give Striker snowball"));
    play_until(bot, world, |w| holds(w, 36, "snowball", 1));
    use_at(bot, eye, under, 1);
    let ball = appeared(bot, world, "snowball");
    play_until(bot, world, |w| {
        w.statuses.contains(&(ball, 3)) && !w.entities.contains_key(&ball)
    });
    play_until(bot, world, |w| w.inventory.get(36) == Some(&None));

    assert!(console.run("give Striker experience_bottle"));
    play_until(bot, world, |w| holds(w, 36, "experience_bottle", 1));
    use_at(bot, eye, under, 2);
    // шары опыта из пузырька достаются стоящему тут же
    play_until(bot, world, |w| w.total >= 3);

    // зелье вреда под ноги: шесть урона самому бросившему
    assert!(console.run("gamemode creative Striker"));
    // режим меняется на тике сервера: пакет бота не должен его обогнать
    play_until(bot, world, |w| w.game_events.contains(&(3, 1.0)));
    let potion = report_id("minecraft:item", "minecraft:splash_potion");
    let contents = report_id("minecraft:data_component_type", "minecraft:potion_contents");
    let harming = report_id("minecraft:potion", "minecraft:harming");
    creative_made(
        bot,
        36,
        potion,
        1,
        &[(contents, &[1, harming as u8, 0, 0, 0])],
    );
    std::thread::sleep(Duration::from_millis(300));
    assert!(console.run("gamemode survival Striker"));
    play_until(bot, world, |w| w.health == 20.0);
    stand_at(bot, at);
    use_at(bot, eye, under, 3);
    play_until(bot, world, |w| w.health == 14.0);

    assert!(console.run("give Striker ender_pearl"));
    let goal = [at[0] + 5.0, at[1], at[2]];
    play_until(bot, world, |w| {
        w.inventory
            .iter()
            .flatten()
            .any(|s| s.0 == report_id("minecraft:item", "minecraft:ender_pearl"))
    });
    // после удара полсекунды более слабый урон не проходит
    std::thread::sleep(Duration::from_millis(1000));
    use_at(bot, eye, goal, 4);
    // переносит туда, где жемчуг был перед ударом, и отнимает пять
    play_until(bot, world, |w| w.spawn[0] > at[0] + 2.0 && w.health == 9.0);
    duel.finish();
}

/// Выключенные в настройках механики стоят, а после правки файла работают снова без перезапуска.
#[test]
fn settings_are_reread_while_running() {
    let folder = std::env::temp_dir().join(format!("column-tuning-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    let file = folder.join("core.properties");
    std::fs::write(
        &file,
        "mode=custom\nfluid-flow=false\nfalling-blocks=false\n",
    )
    .unwrap();
    let Some(mut duel) = Duel::start_with(Some(file.clone())) else {
        return;
    };
    let at = arena(&mut duel);
    let Duel {
        bot,
        world,
        console,
        ..
    } = &mut duel;
    let [x, y, z] = at.map(|v| v.floor() as i32);
    let (water, sand) = ((x + 3, y, z), (x - 3, y + 3, z));
    let spread = (water.0 + 1, water.1, water.2);
    let fallen = (sand.0, y, sand.2);
    for (pos, name) in [(water, "water"), (sand, "sand")] {
        let line = format!("setblock {} {} {} {name}", pos.0, pos.1, pos.2);
        assert!(console.run(&line));
        play_until(bot, world, |w| w.blocks.contains_key(&pos));
    }
    let until = Instant::now() + Duration::from_secs(2);
    play_until(bot, world, |_| Instant::now() > until);
    assert!(!world.blocks.contains_key(&spread), "вода не течет");
    assert!(!world.blocks.contains_key(&fallen), "песок не падает");

    std::fs::write(&file, "mode=vanilla\n").unwrap();
    // отложенный шаг воды дождался включения
    play_until(bot, world, |w| w.blocks.contains_key(&spread));
    duel.finish();
    std::fs::remove_dir_all(folder).unwrap();
}

/// Скелет с луком держится поодаль, натягивает тетиву и ранит стрелой.
#[test]
fn skeletons_shoot_their_bows() {
    let Some(mut duel) = Duel::start() else {
        return;
    };
    let at = arena(&mut duel);
    let Duel {
        bot,
        world,
        console,
        ..
    } = &mut duel;
    // второй бот стоит там же и принимал бы стрелы на себя
    assert!(console.run("gamemode spectator Victim"));
    let line = format!("summon skeleton {} {} {}", at[0] + 7.0, at[1], at[2]);
    assert!(console.run(&line));
    let skeleton = spot(bot, world, "minecraft:skeleton");
    let bow = report_id("minecraft:item", "minecraft:bow");
    play_until(bot, world, |w| {
        w.gear.get(&(skeleton, 0)) == Some(&Some(bow))
    });
    appeared(bot, world, "arrow");
    play_until(bot, world, |w| w.health < 20.0);
    // он кружит вокруг цели, поэтому важно только расстояние
    let place = world.entities[&skeleton];
    let far = (place[0] - at[0]).hypot(place[2] - at[2]);
    assert!(far > 2.0, "стреляет издали: {place:?}");
    duel.finish();
}

/// Правый щелчок по существу.
fn interact(bot: &mut Bot, target: i32) {
    interact_crouching(bot, target, false);
}

/// Щелчок по сущности; клиент сообщает и то, крадется ли игрок.
fn interact_crouching(bot: &mut Bot, target: i32, sneaking: bool) {
    let mut w = Writer::packet(ids::play_sb::INTERACT);
    w.varint(target);
    w.varint(0);
    // место щелчка (нулевой сдвиг) и присед
    w.u8(0);
    w.bool(sneaking);
    bot.send(w);
}

/// Две накормленные коровы приносят теленка, овцу стригут, корову доят.
#[test]
fn farm_animals_breed_and_are_shorn_and_milked() {
    let Some(mut duel) = Duel::start() else {
        return;
    };
    let at = arena(&mut duel);
    let Duel {
        bot,
        world,
        console,
        ..
    } = &mut duel;
    let summon = |name: &str, dx: f64, dz: f64| {
        let line = format!("summon {name} {} {} {}", at[0] + dx, at[1], at[2] + dz);
        assert!(console.run(&line));
    };
    assert!(console.run("give Striker wheat 2"));
    play_until(bot, world, |w| holds(w, 36, "wheat", 2));
    summon("cow", 2.0, 0.0);
    let first = spot(bot, world, "minecraft:cow");
    summon("cow", 2.0, 1.5);
    let kind = report_id("minecraft:entity_type", "minecraft:cow");
    let cows = |w: &World| {
        let seen = w.kinds.iter().filter(|(_, k)| **k == kind);
        seen.map(|(&id, _)| id).collect::<Vec<i32>>()
    };
    play_until(bot, world, |w| cows(w).len() == 2);
    let second = cows(world).into_iter().find(|&id| id != first).unwrap();
    interact(bot, first);
    interact(bot, second);
    play_until(bot, world, |w| {
        w.statuses.contains(&(first, 18)) && w.statuses.contains(&(second, 18))
    });
    play_until(bot, world, |w| w.inventory.get(36) == Some(&None));
    // пара сходится, и рядом появляется теленок
    play_until(bot, world, |w| cows(w).len() == 3);
    let calf = cows(world)
        .into_iter()
        .find(|&id| id != first && id != second)
        .unwrap();
    play_until(bot, world, |w| w.data.get(&(calf, 16)) == Some(&1));

    assert!(console.run("kill @e[type=cow]"));
    assert!(console.run("give Striker shears"));
    play_until(bot, world, |w| {
        w.inventory.get(36).is_some_and(|s| s.is_some())
    });
    summon("sheep", 1.5, 0.0);
    let sheep = spot(bot, world, "minecraft:sheep");
    interact(bot, sheep);
    // бит стрижки в поле шерсти
    play_until(bot, world, |w| {
        w.data.get(&(sheep, 18)).is_some_and(|&v| v & 16 != 0)
    });
    // призванная овца бывает и не белой: шерсть берется по ее цвету
    const COLORS: [&str; 16] = [
        "white",
        "orange",
        "magenta",
        "light_blue",
        "yellow",
        "lime",
        "pink",
        "gray",
        "light_gray",
        "cyan",
        "purple",
        "blue",
        "brown",
        "green",
        "red",
        "black",
    ];
    let color = COLORS[(world.data[&(sheep, 18)] & 15) as usize];
    let wool = report_id("minecraft:item", &format!("minecraft:{color}_wool"));
    play_until(bot, world, |w| {
        w.items.values().any(|s| s.0 == wool) || w.inventory.iter().flatten().any(|s| s.0 == wool)
    });

    assert!(console.run("clear Striker"));
    assert!(console.run("give Striker bucket"));
    play_until(bot, world, |w| holds(w, 36, "bucket", 1));
    summon("cow", -1.5, 0.0);
    play_until(bot, world, |w| {
        cows(w)
            .iter()
            .any(|&id| id != first && id != second && id != calf)
    });
    let milked = cows(world)
        .into_iter()
        .find(|&id| id != first && id != second && id != calf)
        .unwrap();
    interact(bot, milked);
    play_until(bot, world, |w| holds(w, 36, "milk_bucket", 1));
    duel.finish();
}

/// Правый щелчок по точке существа, заданной от его ног.
fn interact_at(bot: &mut Bot, target: i32, at: [f64; 3]) {
    let mut w = Writer::packet(ids::play_sb::INTERACT);
    w.varint(target);
    w.varint(0);
    w.lp_vec3(at);
    w.bool(false);
    bot.send(w);
}

/// Рамка берет предмет и крутит его, картина вешается на стену, стойка одевается и раздевается,
/// а сломанное возвращает вещи.
#[test]
fn decorations_are_placed_used_and_broken() {
    let Some(mut duel) = Duel::start() else {
        return;
    };
    let at = arena(&mut duel);
    let Duel {
        bot,
        world,
        console,
        ..
    } = &mut duel;
    let [x, y, z] = at.map(|v| v.floor() as i32);
    let wall = format!(
        "fill {} {y} {} {} {} {} stone",
        x - 3,
        z + 3,
        x + 3,
        y + 3,
        z + 3
    );
    assert!(console.run(&wall));
    play_until(bot, world, |w| w.blocks.contains_key(&(x, y + 1, z + 3)));
    let item = |name: &str| report_id("minecraft:item", &format!("minecraft:{name}"));
    let give = |bot: &mut Bot, world: &mut World, name: &str| {
        console.run("clear Striker");
        assert!(console.run(&format!("give Striker {name}")));
        play_until(bot, world, |w| holds(w, 36, name, 1));
    };

    give(bot, world, "item_frame");
    click_face(bot, (x, y + 1, z + 3), 2, 1);
    let frame = appeared(bot, world, "item_frame");
    play_until(bot, world, |w| w.data.get(&(frame, 8)) == Some(&2));
    play_until(bot, world, |w| w.inventory.get(36) == Some(&None));
    give(bot, world, "diamond");
    interact_at(bot, frame, [0.0; 3]);
    play_until(bot, world, |w| {
        w.items.get(&frame).is_some_and(|s| s.0 == item("diamond"))
    });
    interact_at(bot, frame, [0.0; 3]);
    play_until(bot, world, |w| w.data.get(&(frame, 10)) == Some(&1));
    // первый удар выбивает предмет, второй снимает рамку
    hit(bot, frame);
    play_until(bot, world, |w| !w.items.contains_key(&frame));
    play_until(bot, world, |w| {
        let mut seen = w.items.values().chain(w.inventory.iter().flatten());
        seen.any(|s| s.0 == item("diamond"))
    });
    hit(bot, frame);
    play_until(bot, world, |w| !w.entities.contains_key(&frame));

    give(bot, world, "painting");
    click_face(bot, (x, y + 1, z + 3), 2, 2);
    let painting = appeared(bot, world, "painting");
    play_until(bot, world, |w| {
        w.data.get(&(painting, 8)) == Some(&2) && w.data.contains_key(&(painting, 9))
    });
    hit(bot, painting);
    play_until(bot, world, |w| !w.entities.contains_key(&painting));

    give(bot, world, "armor_stand");
    click_top(bot, (x + 2, y - 1, z), 3);
    let stand = appeared(bot, world, "armor_stand");
    give(bot, world, "iron_helmet");
    interact_at(bot, stand, [0.0, 1.0, 0.0]);
    let helmet = item("iron_helmet");
    play_until(bot, world, |w| {
        w.gear.get(&(stand, 5)) == Some(&Some(helmet))
    });
    play_until(bot, world, |w| w.inventory.get(36) == Some(&None));
    // пустой рукой по голове: шлем возвращается
    interact_at(bot, stand, [0.0, 1.7, 0.0]);
    play_until(bot, world, |w| holds(w, 36, "iron_helmet", 1));
    hit(bot, stand);
    play_until(bot, world, |w| w.statuses.contains(&(stand, 32)));
    hit(bot, stand);
    play_until(bot, world, |w| !w.entities.contains_key(&stand));
    duel.finish();
}

/// Лодка спускается на воду и всплывает, в нее садятся, гребут и выходят, а удар мечом ее ломает.
#[test]
fn boat_floats_carries_and_breaks() {
    let Some(mut duel) = Duel::start() else {
        return;
    };
    let at = arena(&mut duel);
    let Duel {
        bot,
        world,
        foe,
        seen,
        console,
        ..
    } = &mut duel;
    let [x, y, z] = at.map(|v| v.floor() as i32);
    for (level, block) in [(y - 2, "stone"), (y - 1, "water")] {
        assert!(console.run(&format!(
            "fill {} {level} {} {} {level} {} {block}",
            x - 2,
            z + 2,
            x + 2,
            z + 7
        )));
    }
    play_until(bot, world, |w| w.blocks.contains_key(&(x, y - 1, z + 3)));
    let give = |bot: &mut Bot, world: &mut World, name: &str| {
        console.run("clear Striker");
        assert!(console.run(&format!("give Striker {name}")));
        play_until(bot, world, |w| holds(w, 36, name, 1));
    };
    give(bot, world, "oak_boat");
    let eye = [at[0], at[1] + 1.62, at[2]];
    let water = [at[0], at[1] - 0.12, at[2] + 3.0];
    use_at(bot, eye, water, 1);
    let boat = appeared(bot, world, "oak_boat");
    play_until(bot, world, |w| w.inventory.get(36) == Some(&None));
    // осадка: вода на 8/9, днище примерно на треть блока ниже нее
    let floats = |w: &World| {
        let height = w.entities.get(&boat).map(|p| p[1] - at[1]);
        height.is_some_and(|h| (-0.55..-0.4).contains(&h))
    };
    play_until(foe, seen, floats);

    interact(bot, boat);
    play_until(bot, world, |w| {
        w.passengers.get(&boat).is_some_and(|p| p.len() == 1)
    });
    play_until(foe, seen, |w| {
        let riders = w.passengers.get(&boat);
        riders.is_some_and(|p| p.len() == 1 && w.entities.contains_key(&p[0]))
    });
    let ahead = [at[0], at[1] - 0.45, at[2] + 4.5];
    let mut w = Writer::packet(ids::play_sb::MOVE_VEHICLE);
    for v in ahead {
        w.f64(v);
    }
    w.f32(0.0);
    w.f32(0.0);
    w.bool(false);
    bot.send(w);
    let mut w = Writer::packet(ids::play_sb::PADDLE_BOAT);
    w.bool(true);
    w.bool(false);
    bot.send(w);
    play_until(foe, seen, |w| {
        w.entities.get(&boat) == Some(&ahead) && w.data.get(&(boat, 11)) == Some(&1)
    });

    let keys = |bot: &mut Bot, held: u8| {
        let mut w = Writer::packet(ids::play_sb::PLAYER_INPUT);
        w.u8(held);
        bot.send(w);
    };
    keys(bot, 32);
    // под бортом вода, поэтому высаживает на крышу лодки
    play_until(bot, world, |w| {
        w.passengers.get(&boat).is_some_and(Vec::is_empty) && w.spawn[2] == ahead[2]
    });
    keys(bot, 0);
    give(bot, world, "diamond_sword");
    hit(bot, boat);
    play_until(bot, world, |w| !w.entities.contains_key(&boat));
    let item = report_id("minecraft:item", "minecraft:oak_boat");
    play_until(bot, world, |w| {
        let mut around = w.items.values().chain(w.inventory.iter().flatten());
        around.any(|s| s.0 == item)
    });
    duel.finish();
}

/// Забредшее в лодку существо садится в нее, а после поломки остается рядом.
#[test]
fn mobs_climb_into_boats() {
    let Some(mut duel) = Duel::start() else {
        return;
    };
    let at = arena(&mut duel);
    let Duel {
        bot,
        world,
        console,
        ..
    } = &mut duel;
    let spot = format!("{} {} {}", at[0] + 2.0, at[1], at[2]);
    assert!(console.run(&format!("summon oak_boat {spot}")));
    let boat = appeared(bot, world, "oak_boat");
    assert!(console.run(&format!("summon pig {spot}")));
    let pig = appeared(bot, world, "pig");
    play_until(bot, world, |w| w.passengers.get(&boat) == Some(&vec![pig]));
    assert!(console.run("give Striker diamond_sword"));
    play_until(bot, world, |w| holds(w, 36, "diamond_sword", 1));
    hit(bot, boat);
    play_until(bot, world, |w| {
        !w.entities.contains_key(&boat) && w.entities.contains_key(&pig)
    });
    duel.finish();
}

/// Молния заряжает громоотвод, чистит медь, превращает свинью, заряжает крипера и ранит.
#[test]
fn end_crystals_explode_and_are_placed() {
    let Some(mut duel) = Duel::start() else {
        return;
    };
    let at = arena(&mut duel);
    let Duel {
        bot,
        world,
        console,
        ..
    } = &mut duel;
    assert!(console.run("gamemode creative Striker"));
    world.game_events.clear();
    play_until(bot, world, |w| w.game_events.contains(&(3, 1.0)));
    let line = format!("summon end_crystal {} {} {}", at[0] + 3.0, at[1], at[2]);
    assert!(console.run(&line));
    let crystal = appeared(bot, world, "end_crystal");
    // у призванного подставка есть, луча нет
    play_until(bot, world, |w| w.data.get(&(crystal, 9)) == Some(&1));
    assert_eq!(world.data.get(&(crystal, 8)), Some(&0));

    // удар разбивает кристалл взрывом силы шесть
    world.blasts.clear();
    hit(bot, crystal);
    play_until(bot, world, |w| {
        !w.entities.contains_key(&crystal) && !w.blasts.is_empty()
    });
    assert_eq!(world.blasts[0].0, 6.0);

    // предметом кристалл ставится только на обсидиан или коренную породу
    stand_at(bot, [at[0] - 3.0, at[1], at[2]]);
    let [x, y, z] = at.map(|v| v.floor() as i32);
    let base = (x - 5, y - 1, z);
    assert!(console.run(&format!(
        "setblock {} {} {} obsidian",
        base.0, base.1, base.2
    )));
    play_until(bot, world, |w| w.blocks.contains_key(&base));
    creative_slot(
        bot,
        36,
        report_id("minecraft:item", "minecraft:end_crystal"),
        1,
    );
    std::thread::sleep(Duration::from_millis(300));
    click_top(bot, base, 3);
    let placed = appeared(bot, world, "end_crystal");
    // поставленный игроком стоит без подставки
    play_until(bot, world, |w| w.data.get(&(placed, 9)) == Some(&0));

    // снежок разбивает его издалека
    let item = report_id("minecraft:item", "minecraft:snowball");
    hold(bot, item);
    std::thread::sleep(Duration::from_millis(300));
    world.blasts.clear();
    let eye = [at[0] - 3.0, at[1] + 1.62, at[2]];
    let target = [
        f64::from(base.0) + 0.5,
        at[1] + 1.0,
        f64::from(base.2) + 0.5,
    ];
    use_at(bot, eye, target, 4);
    play_until(bot, world, |w| {
        !w.entities.contains_key(&placed) && !w.blasts.is_empty()
    });
    duel.finish();
}

#[test]
fn lightning_strikes_things() {
    let Some(mut duel) = Duel::start() else {
        return;
    };
    let at = arena(&mut duel);
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../reference/vanilla-data/reports/blocks.json"
    );
    let blocks: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    // первое состояние блока: у громоотвода вверх, сухое и под нужным сигналом
    let state = |name: &str, powered: Option<&str>| -> i32 {
        let states = blocks[name]["states"].as_array().unwrap();
        let fits = |s: &&serde_json::Value| {
            let is = |key: &str, value: &str| s["properties"][key] == value;
            powered.is_none_or(|v| {
                is("powered", v) && is("facing", "up") && is("waterlogged", "false")
            })
        };
        states.iter().find(fits).unwrap()["id"].as_i64().unwrap() as i32
    };
    let powered = state("minecraft:lightning_rod", Some("true"));
    let clean = state("minecraft:copper_block", None);
    let Duel {
        bot,
        world,
        console,
        ..
    } = &mut duel;
    let [x, y, z] = at.map(|v| v.floor() as i32);
    assert!(console.run("gamemode creative Striker"));
    let strike = |x: i32, y: i32, z: i32| {
        assert!(console.run(&format!("summon lightning_bolt {x} {y} {z}")));
    };

    let rod = (x + 6, y, z);
    assert!(console.run(&format!("setblock {} {y} {z} lightning_rod", rod.0)));
    strike(rod.0, y + 1, z);
    play_until(bot, world, |w| w.blocks.get(&rod) == Some(&powered));

    let copper = (x, y, z - 6);
    assert!(console.run(&format!("setblock {x} {y} {} oxidized_copper", copper.2)));
    strike(x, y + 1, copper.2);
    play_until(bot, world, |w| w.blocks.get(&copper) == Some(&clean));

    assert!(console.run(&format!("summon pig {x} {y} {}", z + 6)));
    let pig = appeared(bot, world, "pig");
    strike(x, y, z + 6);
    appeared(bot, world, "zombified_piglin");
    play_until(bot, world, |w| !w.entities.contains_key(&pig));

    assert!(console.run(&format!("summon creeper {} {y} {z}", x - 6)));
    let creeper = appeared(bot, world, "creeper");
    strike(x - 6, y, z);
    play_until(bot, world, |w| w.data.get(&(creeper, 17)) == Some(&1));

    assert!(console.run("gamemode survival Striker"));
    strike(x, y, z);
    play_until(bot, world, |w| w.health <= 15.0);
    duel.finish();
}

/// Состояния блока с этим значением свойства по отчету ванили.
fn block_states(block: &str, property: &str, value: &str) -> Vec<i32> {
    let data_dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../reference/vanilla-data");
    let path = std::path::Path::new(data_dir).join("reports/blocks.json");
    let blocks: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    let states = blocks[block]["states"].as_array().unwrap();
    states
        .iter()
        .filter(|s| s["properties"][property] == value)
        .map(|s| s["id"].as_i64().unwrap() as i32)
        .collect()
}

fn set_block_at(console: &column_server::Console, (x, y, z): (i32, i32, i32), block: &str) {
    assert!(console.run(&format!("setblock {x} {y} {z} {block}")));
}

/// Выдает предмет в первую ячейку пояса вместо всего, что было.
fn hand(
    console: &column_server::Console,
    bot: &mut Bot,
    world: &mut World,
    name: &str,
    count: i32,
) {
    console.run("clear Striker");
    assert!(console.run(&format!("give Striker {name} {count}")));
    play_until(bot, world, |w| holds(w, 36, name, count));
}

/// Вагонетка скатывается с разгонного рельса, давит датчик и зажигает лампу; в нее садятся,
/// едут и выходят, а удар мечом ее ломает.
#[test]
fn minecarts_ride_rails_and_press_detectors() {
    let Some(mut duel) = Duel::start() else {
        return;
    };
    let at = arena(&mut duel);
    let Duel {
        bot,
        world,
        console,
        ..
    } = &mut duel;
    let [x, y, z] = at.map(|v| v.floor() as i32);
    // камень за разгонным рельсом толкает вагонетку от себя, камень в конце ее держит
    set_block_at(console, (x, y, z + 1), "stone");
    set_block_at(console, (x, y - 1, z + 2), "redstone_block");
    set_block_at(console, (x, y, z + 2), "powered_rail");
    for dz in 3..6 {
        set_block_at(console, (x, y, z + dz), "rail");
    }
    set_block_at(console, (x, y, z + 6), "detector_rail");
    set_block_at(console, (x + 1, y, z + 6), "redstone_lamp");
    set_block_at(console, (x, y, z + 7), "stone");
    for dz in 2..6 {
        set_block_at(console, (x + 2, y, z + dz), "rail");
    }
    play_until(bot, world, |w| w.blocks.contains_key(&(x + 2, y, z + 5)));
    let lit = block_states("minecraft:redstone_lamp", "lit", "true");

    hand(console, bot, world, "minecart", 1);
    click_top(bot, (x, y, z + 2), 1);
    let cart = appeared(bot, world, "minecart");
    play_until(bot, world, |w| {
        let lamp = w.blocks.get(&(x + 1, y, z + 6));
        let far = w.entities.get(&cart).is_some_and(|p| p[2] > at[2] + 5.4);
        far && lamp.is_some_and(|b| lit.contains(b))
    });

    hand(console, bot, world, "minecart", 1);
    click_top(bot, (x + 2, y, z + 2), 2);
    let ridden = appeared(bot, world, "minecart");
    interact(bot, ridden);
    play_until(bot, world, |w| {
        w.passengers.get(&ridden).is_some_and(|p| p.len() == 1)
    });
    let keys = |bot: &mut Bot, held: u8| {
        let mut w = Writer::packet(ids::play_sb::PLAYER_INPUT);
        w.u8(held);
        bot.send(w);
    };
    // вперед по взгляду, то есть вдоль рельсов
    keys(bot, 1);
    play_until(bot, world, |w| {
        w.entities.get(&ridden).is_some_and(|p| p[2] > at[2] + 3.0)
    });
    keys(bot, 32);
    play_until(bot, world, |w| {
        w.passengers.get(&ridden).is_some_and(Vec::is_empty)
    });
    keys(bot, 0);
    let place = world.entities[&ridden];
    assert!(console.run(&format!(
        "tp Striker {} {} {}",
        place[0] - 2.0,
        at[1],
        place[2]
    )));
    play_until(bot, world, |w| w.spawn[2] == place[2]);
    stand_at(bot, world.spawn);
    hand(console, bot, world, "diamond_sword", 1);
    hit(bot, ridden);
    play_until(bot, world, |w| !w.entities.contains_key(&ridden));
    let item = report_id("minecraft:item", "minecraft:minecart");
    play_until(bot, world, |w| {
        let mut around = w.items.values().chain(w.inventory.iter().flatten());
        around.any(|s| s.0 == item)
    });
    duel.finish();
}

/// Вагонетка с сундуком открывается окном, воронка под рельсом тянет из нее, а вагонетка с
/// воронкой сама тянет из сундука над собой.
#[test]
fn cargo_minecarts_open_and_move_items() {
    let Some(mut duel) = Duel::start() else {
        return;
    };
    let at = arena(&mut duel);
    let Duel {
        bot,
        world,
        console,
        ..
    } = &mut duel;
    let [x, y, z] = at.map(|v| v.floor() as i32);
    set_block_at(console, (x, y - 2, z + 2), "chest");
    set_block_at(console, (x, y - 1, z + 2), "hopper[facing=down]");
    set_block_at(console, (x, y, z + 2), "rail");
    set_block_at(console, (x + 2, y, z + 2), "rail");
    set_block_at(console, (x + 2, y + 1, z + 2), "chest");
    play_until(bot, world, |w| {
        w.blocks.contains_key(&(x + 2, y + 1, z + 2))
    });
    let stone = report_id("minecraft:item", "minecraft:stone");

    hand(console, bot, world, "chest_minecart", 1);
    click_top(bot, (x, y, z + 2), 1);
    let cart = appeared(bot, world, "chest_minecart");
    hand(console, bot, world, "stone", 10);
    interact(bot, cart);
    play_until(bot, world, |w| w.window.len() == 63);
    click_slot(bot, world, 54, 0, 1);
    play_until(bot, world, |w| {
        w.window[54].is_none() && w.window[0].is_some_and(|s| s.0 == stone && s.1 < 10)
    });
    close_screen(bot, world);

    hand(console, bot, world, "stone", 3);
    click_top(bot, (x + 2, y + 1, z + 2), 2);
    // прежнее окно осталось в памяти клиента, ждать нужно открытия нового
    play_until(bot, world, |w| w.screen.is_some() && w.window.len() == 63);
    click_slot(bot, world, 54, 0, 1);
    play_until(bot, world, |w| w.window[0] == Some((stone, 3)));
    close_screen(bot, world);
    hand(console, bot, world, "hopper_minecart", 1);
    click_top(bot, (x + 2, y, z + 2), 3);
    let sucker = appeared(bot, world, "hopper_minecart");
    interact(bot, sucker);
    let menu = report_id("minecraft:menu", "minecraft:hopper");
    play_until(bot, world, |w| {
        w.screen.is_some_and(|s| s.1 == menu)
            && w.window.len() == 41
            && w.window[0] == Some((stone, 3))
    });
    duel.finish();
}

/// Активирующий рельс поджигает вагонетку с динамитом, а взрыв не трогает рельсы и опору.
#[test]
fn tnt_minecart_explodes_on_an_activator_rail() {
    let Some(mut duel) = Duel::start() else {
        return;
    };
    let at = arena(&mut duel);
    let Duel {
        bot,
        world,
        console,
        ..
    } = &mut duel;
    let [x, y, z] = at.map(|v| v.floor() as i32);
    assert!(console.run("gamemode creative Striker"));
    set_block_at(console, (x, y - 1, z + 4), "redstone_block");
    set_block_at(console, (x, y, z + 4), "activator_rail");
    play_until(bot, world, |w| w.blocks.contains_key(&(x, y, z + 4)));
    hand(console, bot, world, "tnt_minecart", 1);
    click_top(bot, (x, y, z + 4), 1);
    let cart = appeared(bot, world, "tnt_minecart");
    play_until(bot, world, |w| !w.entities.contains_key(&cart));
    play_until(bot, world, |w| {
        w.blocks.get(&(x + 1, y - 1, z + 4)) == Some(&0)
    });
    assert_ne!(world.blocks[&(x, y, z + 4)], 0);
    assert_ne!(world.blocks.get(&(x, y - 1, z + 4)), Some(&0));
    duel.finish();
}

/// Сундук в лодке открывается присевшему, а обычный щелчок сажает в нее.
#[test]
fn chest_boats_open_when_sneaking() {
    let Some(mut duel) = Duel::start() else {
        return;
    };
    let at = arena(&mut duel);
    let Duel {
        bot,
        world,
        console,
        ..
    } = &mut duel;
    let [x, y, z] = at.map(|v| v.floor() as i32);
    for (level, block) in [(y - 2, "stone"), (y - 1, "water")] {
        assert!(console.run(&format!(
            "fill {} {level} {} {} {level} {} {block}",
            x - 2,
            z + 2,
            x + 2,
            z + 5
        )));
    }
    play_until(bot, world, |w| w.blocks.contains_key(&(x, y - 1, z + 3)));
    hand(console, bot, world, "oak_chest_boat", 1);
    let eye = [at[0], at[1] + 1.62, at[2]];
    use_at(bot, eye, [at[0], at[1] - 0.12, at[2] + 3.0], 1);
    let boat = appeared(bot, world, "oak_chest_boat");
    let keys = |bot: &mut Bot, held: u8| {
        let mut w = Writer::packet(ids::play_sb::PLAYER_INPUT);
        w.u8(held);
        bot.send(w);
    };
    keys(bot, 32);
    interact_crouching(bot, boat, true);
    play_until(bot, world, |w| w.window.len() == 63);
    close_screen(bot, world);
    keys(bot, 0);
    interact(bot, boat);
    play_until(bot, world, |w| {
        w.passengers.get(&boat).is_some_and(|p| p.len() == 1)
    });
    // из седла тот же груз открывает клавиша инвентаря
    let mut w = Writer::packet(ids::play_sb::PLAYER_COMMAND);
    w.varint(0);
    w.varint(5);
    w.varint(0);
    bot.send(w);
    play_until(bot, world, |w| w.screen.is_some());
    duel.finish();
}

/// Дракон, призванный командой: части тела бьются отдельно, урон не по голове вчетверо слабее,
/// добитый сидя умирает на месте и оставляет опыт.
#[test]
fn a_summoned_ender_dragon_takes_less_damage_away_from_the_head() {
    let Some(mut duel) = Duel::start() else {
        return;
    };
    let [x, y, z] = arena(&mut duel);
    let Duel {
        bot,
        world,
        console,
        ..
    } = &mut duel;
    assert!(console.run("gamemode creative Striker"));
    assert!(console.run("give Striker diamond_sword"));
    play_until(bot, world, |w| {
        w.inventory.get(36).is_some_and(|s| s.is_some())
    });
    std::thread::sleep(Duration::from_millis(1200));

    // сидящий и осматривающийся стоит на месте, голова у него в шести блоках перед телом
    let summon = |health: &str| {
        let line = format!(
            "summon ender_dragon {x} {} {} {{DragonPhase:6{health}}}",
            y + 1.0,
            z + 6.0
        );
        assert!(console.run(&line));
    };
    summon("");
    let dragon = appeared(bot, world, "ender_dragon");
    play_until(bot, world, |w| {
        w.data.get(&(dragon, 9)) == Some(&200) && w.data.get(&(dragon, 16)) == Some(&6)
    });
    // за номером дракона идут номера частей: голова, шея, туловище
    hit(bot, dragon + 3);
    play_until(bot, world, |w| w.data.get(&(dragon, 9)) == Some(&197));
    std::thread::sleep(Duration::from_millis(1200));
    hit(bot, dragon + 1);
    play_until(bot, world, |w| w.data.get(&(dragon, 9)) == Some(&190));
    let hurt = report_id(
        "minecraft:sound_event",
        "minecraft:entity.ender_dragon.hurt",
    );
    play_until(bot, world, |w| {
        w.sounds.contains(&hurt) && w.damaged.iter().any(|d| d.0 == dragon)
    });
    assert!(console.run("kill @e[type=ender_dragon]"));
    play_until(bot, world, |w| !w.entities.contains_key(&dragon));

    // с двумя очками здоровья хватает одного удара
    std::thread::sleep(Duration::from_millis(1200));
    summon(",Health:2f");
    let dragon = appeared(bot, world, "ender_dragon");
    play_until(bot, world, |w| w.data.get(&(dragon, 9)) == Some(&2));
    hit(bot, dragon + 3);
    play_until(bot, world, |w| {
        w.statuses.contains(&(dragon, 3)) && w.data.get(&(dragon, 9)) == Some(&0)
    });
    // через десять секунд тело пропадает, оставив опыт
    appeared(bot, world, "experience_orb");
    play_until(bot, world, |w| !w.entities.contains_key(&dragon));

    duel.finish();
}

/// Бой в Краю: полоса босса, дракон над серединой, после победы открытый выход и яйцо.
#[test]
fn the_end_fight_shows_a_boss_bar_and_opens_the_exit() {
    // дракон кружит в шестидесяти блоках от середины, ближней дальности мало
    let Some(mut duel) = Duel::start_seeing(None, 8, None) else {
        return;
    };
    let blocks = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../reference/vanilla-data/reports/blocks.json"
    );
    let blocks: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(blocks).unwrap()).unwrap();
    let state = |name: &str| blocks[name]["states"][0]["id"].as_i64().unwrap() as i32;
    let (portal, egg) = (state("minecraft:end_portal"), state("minecraft:dragon_egg"));
    let Duel {
        bot,
        world,
        console,
        ..
    } = &mut duel;
    let mut w = Writer::packet(ids::play_sb::CLIENT_INFORMATION);
    w.string("ru_ru");
    w.i8(8);
    w.varint(0);
    w.bool(true);
    w.u8(0x7F);
    w.varint(1);
    w.bool(false);
    w.bool(true);
    w.varint(0);
    bot.send(w);
    assert!(console.run("gamemode creative Striker"));
    assert!(console.run("gamerule spawn_mobs false"));
    let [x, y, z] = world.spawn.map(|v| v.floor() as i32);
    assert!(console.run(&format!("setblock {x} {y} {z} end_portal")));
    assert!(console.run(&format!("tp Striker {x} {y} {z}")));
    play_until(bot, world, |w| {
        w.dimension == "minecraft:the_end" && !w.bosses.is_empty()
    });
    assert_eq!(world.bosses.values().copied().collect::<Vec<_>>(), [1.0]);

    // дракон появляется над серединой, когда арена загружена; консоль стоит в обычном мире,
    // поэтому по Краю игрок переносится своей командой
    assert!(console.run("op Striker"));
    answer(bot, world, "chat.type.admin");
    command(bot, "tp 0 100 0");
    let dragon = appeared(bot, world, "ender_dragon");
    play_until(bot, world, |w| w.data.get(&(dragon, 9)) == Some(&200));
    assert!(console.run("kill @e[type=ender_dragon]"));
    play_until(bot, world, |w| {
        w.bosses.is_empty()
            && w.blocks.values().any(|&s| s == portal)
            && w.blocks.values().any(|&s| s == egg)
    });

    duel.finish();
}

/// Четыре кристалла на подиуме воскрешают дракона: шипы перестраиваются, полоса возвращается.
#[test]
fn four_crystals_bring_the_dragon_back() {
    let Some(mut duel) = Duel::start_seeing(None, 8, None) else {
        return;
    };
    let blocks = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../reference/vanilla-data/reports/blocks.json"
    );
    let blocks: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(blocks).unwrap()).unwrap();
    let state = |name: &str| blocks[name]["states"][0]["id"].as_i64().unwrap() as i32;
    let portal = state("minecraft:end_portal");
    let crystal = report_id("minecraft:item", "minecraft:end_crystal");
    let Duel {
        bot,
        world,
        console,
        ..
    } = &mut duel;
    let mut w = Writer::packet(ids::play_sb::CLIENT_INFORMATION);
    w.string("ru_ru");
    w.i8(8);
    w.varint(0);
    w.bool(true);
    w.u8(0x7F);
    w.varint(1);
    w.bool(false);
    w.bool(true);
    w.varint(0);
    bot.send(w);
    assert!(console.run("gamemode creative Striker"));
    assert!(console.run("gamerule spawn_mobs false"));
    let [x, y, z] = world.spawn.map(|v| v.floor() as i32);
    assert!(console.run(&format!("setblock {x} {y} {z} end_portal")));
    assert!(console.run(&format!("tp Striker {x} {y} {z}")));
    play_until(bot, world, |w| {
        w.dimension == "minecraft:the_end" && !w.bosses.is_empty()
    });
    assert!(console.run("op Striker"));
    answer(bot, world, "chat.type.admin");
    command(bot, "tp 0 100 0");
    let first = appeared(bot, world, "ender_dragon");
    play_until(bot, world, |w| w.data.get(&(first, 9)) == Some(&200));
    command(bot, "kill @e[type=ender_dragon]");
    play_until(bot, world, |w| {
        w.bosses.is_empty() && w.blocks.values().any(|&s| s == portal)
    });
    let level = world.blocks.iter().find(|&(_, &s)| s == portal);
    let level = level.unwrap().0.1;

    let height = f64::from(level + 2);
    command(bot, &format!("tp 1 {} 1", level + 2));
    // щелчки до подтверждения переноса сервер не примет
    play_until(bot, world, |w| w.spawn[1] == height);
    creative_slot(bot, 36, crystal, 1);
    std::thread::sleep(Duration::from_millis(500));
    let mut placed = Vec::new();
    for (i, (dx, dz)) in [(3, 0), (-3, 0), (0, 3), (0, -3)].into_iter().enumerate() {
        click_top(bot, (dx, level, dz), 10 + i as i32);
        // новый кристалл узнается по месту: про кристаллы на шипах клиенту напоминают тоже
        let spot = (f64::from(dx) + 0.5, f64::from(dz) + 0.5);
        let here = |p: &[f64; 3]| (p[0], p[2]) == spot;
        play_until(bot, world, |w| w.entities.values().any(here));
        let found = world.entities.iter().find(|(_, p)| here(p));
        let id = *found.unwrap().0;
        placed.push(id);
    }
    // портал закрылся, а через полминуты дракон вернулся
    play_until(bot, world, |w| {
        w.blocks.iter().all(|(p, &s)| p.1 != level || s != portal)
    });
    play_until(bot, world, |w| !w.bosses.is_empty());
    assert_eq!(world.bosses.values().copied().collect::<Vec<_>>(), [1.0]);
    play_until(bot, world, |w| {
        placed.iter().all(|id| !w.entities.contains_key(id))
    });
    assert!(world.blasts.len() >= 14, "взрывов: {}", world.blasts.len());

    command(bot, "kill @e[type=ender_dragon]");
    play_until(bot, world, |w| {
        w.bosses.is_empty() && w.blocks.iter().any(|(p, &s)| p.1 == level && s == portal)
    });
    duel.finish();
}

/// Врата Края уносят на дальние острова и обратно, брошенный жемчуг тоже.
#[test]
fn end_gateways_carry_players_and_pearls() {
    let Some(mut duel) = Duel::start() else {
        return;
    };
    let blocks = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../reference/vanilla-data/reports/blocks.json"
    );
    let blocks: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(blocks).unwrap()).unwrap();
    let state = |name: &str| blocks[name]["states"][0]["id"].as_i64().unwrap() as i32;
    let gateway = state("minecraft:end_gateway");
    let pearl = report_id("minecraft:item", "minecraft:ender_pearl");
    let Duel {
        bot,
        world,
        console,
        ..
    } = &mut duel;
    assert!(console.run("gamemode creative Striker"));
    assert!(console.run("gamerule spawn_mobs false"));
    let [x, y, z] = world.spawn.map(|v| v.floor() as i32);
    assert!(console.run(&format!("setblock {x} {y} {z} end_portal")));
    assert!(console.run(&format!("tp Striker {x} {y} {z}")));
    play_until(bot, world, |w| w.dimension == "minecraft:the_end");
    assert!(console.run("op Striker"));
    answer(bot, world, "chat.type.admin");

    // в стороне от арены, чтобы дракон не мешал
    command(bot, "tp 0 90 196");
    // команда правит чанк только вместе с соседями
    let around =
        |w: &World, z: i32| (-1..=1).all(|x| (z - 1..=z + 1).all(|z| w.loaded.contains(&(x, z))));
    play_until(bot, world, |w| around(w, 12));
    command(bot, "setblock 0 90 200 end_gateway");
    play_until(bot, world, |w| {
        w.blocks.get(&(0, 90, 200)) == Some(&gateway)
    });
    // задержка портала после прибытия
    std::thread::sleep(Duration::from_millis(700));
    command(bot, "tp 0 90 200");
    play_until(bot, world, |w| w.spawn[2] > 768.0);
    let landed = world.spawn;
    let [ax, ay, az] = landed.map(|v| v.floor() as i32);
    play_until(bot, world, |w| {
        [-6, 6].iter().all(|dx| {
            [-6, 6]
                .iter()
                .all(|dz| w.packets.contains_key(&((ax + dx) >> 4, (az + dz) >> 4)))
        })
    });
    // под ногами остров, а рядом врата обратно
    let at = |x: i32, y: i32, z: i32| block_at(world, [x, y, z].map(f64::from), 0);
    assert_ne!(at(ax, ay - 1, az), 0, "прибыли не на остров: {landed:?}");
    let back = (-6..=6)
        .flat_map(|dx| (-6..=6).map(move |dz| (ax + dx, az + dz)))
        .flat_map(|(x, z)| (ay - 8..ay + 30).map(move |y| (x, y, z)))
        .find(|&(x, y, z)| at(x, y, z) == gateway)
        .expect("врата обратно");

    std::thread::sleep(Duration::from_millis(700));
    command(bot, &format!("tp {} {} {}", back.0, back.1, back.2));
    play_until(bot, world, |w| w.spawn[2] < 300.0);
    let home = world.spawn;
    assert!(
        home[0].abs() <= 6.0 && (home[2] - 200.5).abs() <= 6.0,
        "вернулись не к своим вратам: {home:?}"
    );

    // жемчуг, брошенный во врата, уносит хозяина туда же
    command(bot, "tp 0 120 227");
    play_until(bot, world, |w| around(w, 14));
    command(bot, "setblock 0 121 230 end_gateway");
    play_until(bot, world, |w| {
        w.blocks.get(&(0, 121, 230)) == Some(&gateway)
    });
    creative_slot(bot, 36, pearl, 1);
    std::thread::sleep(Duration::from_millis(300));
    use_at(bot, [0.5, 121.62, 227.5], [0.5, 121.6, 230.5], 7);
    play_until(bot, world, |w| w.spawn[2] > 768.0);

    duel.finish();
}

/// Туманное зелье оставляет облако, из облака дыхания и из воды набираются пузырьки.
#[test]
fn lingering_potions_leave_clouds_and_bottles_fill() {
    let Some(mut duel) = Duel::start() else {
        return;
    };
    let at = arena(&mut duel);
    let Duel {
        bot,
        world,
        console,
        ..
    } = &mut duel;
    let item = |name: &str| report_id("minecraft:item", name);
    let kind = report_id("minecraft:data_component_type", "minecraft:potion_contents");
    let mut contents = Writer::default();
    contents.bool(true);
    contents.varint(report_id("minecraft:potion", "minecraft:harming"));
    contents.bool(false);
    contents.varint(0);
    contents.bool(false);
    assert!(console.run("gamemode creative Striker"));
    play_until(bot, world, |w| w.game_events.contains(&(3, 1.0)));
    let lingering = item("minecraft:lingering_potion");
    creative_made(bot, 36, lingering, 1, &[(kind, &contents.into_vec())]);
    std::thread::sleep(Duration::from_millis(300));
    assert!(console.run("gamemode survival Striker"));
    play_until(bot, world, |w| w.game_events.contains(&(3, 0.0)));

    // под ноги: разбившись о пол, склянка оставляет облако, и оно ранит половиной вреда
    let eye = [at[0], at[1] + 1.62, at[2]];
    use_at(bot, eye, [at[0], at[1], at[2] + 0.1], 1);
    let cloud = appeared(bot, world, "area_effect_cloud");
    let dust = report_id("minecraft:particle_type", "minecraft:entity_effect");
    play_until(bot, world, |w| {
        w.data.get(&(cloud, 10)) == Some(&dust) && w.health == 17.0
    });

    // дыхание дракона: облако с его частицами и хозяином
    assert!(console.run("gamemode creative Striker"));
    let [x, y, z] = [at[0] + 6.0, at[1], at[2]];
    assert!(console.run(&format!("tp Striker {x} {y} {z}")));
    play_until(bot, world, |w| w.spawn == [x, y, z]);
    stand_at(bot, [x, y, z]);
    let breath = "custom_particle:{type:\"minecraft:dragon_breath\",power:1f}";
    let line = format!(
        "summon area_effect_cloud {x} {y} {z} {{{breath},Owner:[I;1,2,3,4],Radius:2f,Duration:600}}"
    );
    assert!(console.run(&line));
    appeared(bot, world, "area_effect_cloud");
    creative_slot(bot, 36, item("minecraft:glass_bottle"), 1);
    std::thread::sleep(Duration::from_millis(300));
    raise(bot, 2);
    let filled = item("minecraft:dragon_breath");
    play_until(bot, world, |w| {
        w.inventory.iter().flatten().any(|s| s.0 == filled)
    });

    // в стороне от облака пузырек набирает воду из источника
    let [wx, wy, wz] = [x - 12.0, y, z];
    assert!(console.run(&format!("tp Striker {wx} {wy} {wz}")));
    play_until(bot, world, |w| w.spawn == [wx, wy, wz]);
    stand_at(bot, [wx, wy, wz]);
    let water = (wx.floor() as i32, wy as i32, wz.floor() as i32 + 2);
    let line = format!("setblock {} {} {} water", water.0, water.1, water.2);
    assert!(console.run(&line));
    play_until(bot, world, |w| w.blocks.contains_key(&water));
    let eye = [wx, wy + 1.62, wz];
    use_at(bot, eye, [wx, wy + 0.5, wz + 2.0], 3);
    let potion = item("minecraft:potion");
    play_until(bot, world, |w| {
        w.inventory.iter().flatten().any(|s| s.0 == potion)
    });

    duel.finish();
}

/// `scoreboard`, `team`, `teammsg`, `trigger` и `bossbar`: ответы, пакеты и правила команды.
#[test]
fn scoreboard_team_and_bossbar_commands() {
    let Some(mut duel) = Duel::start() else {
        return;
    };
    let Duel {
        bot,
        world,
        foe,
        seen,
        foe_id,
        console,
        ..
    } = &mut duel;
    let victim = *foe_id;
    assert!(console.run("op Striker"));
    answer(bot, world, "chat.type.admin");
    let score = |w: &World, owner: &str, objective: &str| {
        w.scores.get(&(owner.to_string(), objective.to_string())).copied()
    };

    done(
        bot,
        world,
        "scoreboard objectives add deaths deathCount",
        "commands.scoreboard.objectives.add.success(",
    );
    done(
        bot,
        world,
        "scoreboard objectives setdisplay sidebar deaths",
        "commands.scoreboard.objectives.display.set(sidebar, deaths)",
    );
    play_until(foe, seen, |w| w.displayed.get(&1).is_some_and(|n| n == "deaths"));
    for (line, reply) in [
        ("scoreboard players set @s deaths 5", "commands.scoreboard.players.set.success.single("),
        ("scoreboard players add @s deaths 2", "commands.scoreboard.players.add.success.single(2, "),
        (
            "scoreboard players operation @s deaths *= @s deaths",
            "commands.scoreboard.players.operation.success.single(",
        ),
    ] {
        done(bot, world, line, reply);
    }
    play_until(foe, seen, |w| score(w, "Striker", "deaths") == Some(49));
    done(
        bot,
        world,
        "tag @a[scores={deaths=49}] add winner",
        "commands.tag.add.success.single(winner, Striker)",
    );
    done(
        bot,
        world,
        "scoreboard players get Victim deaths",
        "commands.scoreboard.players.get.null(deaths, ",
    );

    done(bot, world, "team add red", "commands.team.add.success(");
    done(bot, world, "team modify red color red", "commands.team.option.color.success(");
    done(bot, world, "team join red @a", "commands.team.join.success.multiple(2, ");
    play_until(foe, seen, |w| w.teams.len() == 2);
    done(
        bot,
        world,
        "team modify red friendlyFire false",
        "commands.team.option.friendlyfire.disabled(",
    );
    done(
        bot,
        world,
        "team modify red friendlyFire false",
        "commands.team.option.friendlyfire.alreadyDisabled",
    );
    done(bot, world, "tag @a[team=red] add red", "commands.tag.add.success.multiple(red, 2)");
    command(foe, "teammsg hello");
    answer(bot, world, "chat.type.team.text(");
    answer(foe, seen, "chat.type.team.sent(");
    // товарища по команде не ранить
    hit(bot, victim);
    let until = Instant::now() + Duration::from_secs(1);
    play_until(foe, seen, |_| Instant::now() > until);
    assert_eq!(seen.health, 20.0);

    done(
        bot,
        world,
        "scoreboard objectives add hp health",
        "commands.scoreboard.objectives.add.success(",
    );
    done(
        bot,
        world,
        "scoreboard objectives setdisplay list hp",
        "commands.scoreboard.objectives.display.set(list, hp)",
    );
    done(bot, world, "kill Victim", "commands.kill.success.single(Victim)");
    // здоровье записывается на тике игрока, а не в самой смерти
    play_until(bot, world, |w| {
        score(w, "Victim", "deaths") == Some(1) && score(w, "Victim", "hp") == Some(0)
    });
    done(
        bot,
        world,
        "scoreboard players get Victim deaths",
        "commands.scoreboard.players.get.success(Victim, 1, ",
    );
    done(
        bot,
        world,
        "scoreboard players get Victim hp",
        "commands.scoreboard.players.get.success(Victim, 0, ",
    );

    done(bot, world, "scoreboard objectives add go trigger", "commands.scoreboard.objectives.add");
    command(foe, "trigger go");
    answer(foe, seen, "commands.trigger.failed.unprimed");
    done(
        bot,
        world,
        "scoreboard players enable Victim go",
        "commands.scoreboard.players.enable.success.single(",
    );
    command(foe, "trigger go add 5");
    answer(foe, seen, "commands.trigger.add.success(");
    command(foe, "trigger go");
    answer(foe, seen, "commands.trigger.failed.unprimed");

    done(bot, world, "bossbar add test:bar \"Hello\"", "commands.bossbar.create.success(");
    done(bot, world, "bossbar set test:bar players @s", "commands.bossbar.set.players.success.some(");
    done(bot, world, "bossbar set test:bar value 50", "commands.bossbar.set.value.success(");
    play_until(bot, world, |w| {
        w.bosses.values().any(|&p| (p - 0.5).abs() < 0.001)
    });
    done(bot, world, "bossbar remove test:bar", "commands.bossbar.remove.success(");
    play_until(bot, world, |w| w.bosses.is_empty());

    done(bot, world, "team leave @a", "commands.team.leave.success.multiple(2)");
    done(bot, world, "team remove red", "commands.team.remove.success(");
    done(
        bot,
        world,
        "scoreboard objectives remove deaths",
        "commands.scoreboard.objectives.remove.success(",
    );
    done(
        bot,
        world,
        "scoreboard players set @s deaths 1",
        "arguments.objective.notFound(deaths)",
    );
    duel.finish();
}

/// `/execute` и `/data`: подкоманды, условия, `store` и чтение с записью данных.
#[test]
fn execute_and_data_commands() {
    let Some(mut duel) = Duel::start() else {
        return;
    };
    let Duel {
        bot,
        world,
        foe,
        seen,
        console,
        ..
    } = &mut duel;
    assert!(console.run("op Striker"));
    answer(bot, world, "chat.type.admin");

    // ветки от каждого из двух игроков
    command(bot, "execute as @a run say hello");
    play_until(bot, world, |w| {
        w.chat.iter().filter(|l| l.starts_with("chat.type.announcement(")).count() == 2
    });
    world.chat.clear();
    done(
        bot,
        world,
        "execute unless entity @e[type=cow] run tag @s add alone",
        "commands.tag.add.success.single(alone, Striker)",
    );
    done(
        bot,
        world,
        "execute if entity @a",
        "commands.execute.conditional.pass_count(2)",
    );
    done(
        bot,
        world,
        "execute unless entity @a",
        "commands.execute.conditional.fail_count(2)",
    );

    // блок и сундук над головой
    done(
        bot,
        world,
        "execute align xyz run setblock ~ ~3 ~ chest",
        "commands.setblock.success(",
    );
    done(
        bot,
        world,
        "execute if block ~ ~3 ~ chest",
        "commands.execute.conditional.pass",
    );
    done(
        bot,
        world,
        "execute if block ~ ~3 ~ stone",
        "commands.execute.conditional.fail",
    );
    done(
        bot,
        world,
        "data merge block ~ ~3 ~ {Items:[{Slot:0b,id:\"minecraft:stone\",count:7}]}",
        "commands.data.block.modified(",
    );
    done(
        bot,
        world,
        "execute if items block ~ ~3 ~ container.* stone",
        "commands.execute.conditional.pass_count(7)",
    );
    done(
        bot,
        world,
        "data get block ~ ~3 ~ Items[0].count",
        "commands.data.block.query(",
    );
    done(
        bot,
        world,
        "data get block ~ ~5 ~",
        "commands.data.block.invalid",
    );

    // хранилище и store
    done(
        bot,
        world,
        "data merge storage test:a {x:3,list:[1]}",
        "commands.data.storage.modified(test:a)",
    );
    done(
        bot,
        world,
        "data modify storage test:a list append value 2",
        "commands.data.storage.modified(test:a)",
    );
    done(
        bot,
        world,
        "execute store result storage test:a y int 2 run list",
        "commands.list.players(",
    );
    done(
        bot,
        world,
        "execute if data storage test:a {y:4,list:[2]}",
        "commands.execute.conditional.pass_count(1)",
    );
    done(
        bot,
        world,
        "scoreboard objectives add n dummy",
        "commands.scoreboard.objectives.add.success(",
    );
    done(
        bot,
        world,
        "execute store result score @s n run data get storage test:a x",
        "commands.data.storage.query(test:a, 3)",
    );
    done(
        bot,
        world,
        "execute if score @s n matches 3",
        "commands.execute.conditional.pass",
    );
    done(
        bot,
        world,
        "execute store success score @s n run data get storage test:a nothing",
        "arguments.nbtpath.nothing_found(nothing)",
    );
    done(
        bot,
        world,
        "execute if score @s n matches 0",
        "commands.execute.conditional.pass",
    );
    done(
        bot,
        world,
        "data remove storage test:a list",
        "commands.data.storage.modified(test:a)",
    );

    // данные существа; его позиция, поворот и исполнитель
    done(
        bot,
        world,
        "data get entity @s Health",
        "commands.data.entity.query(Striker, 20.0f)",
    );
    done(
        bot,
        world,
        "data merge entity @s {Health:1f}",
        "commands.data.entity.invalid",
    );
    done(
        bot,
        world,
        "execute summon cow run data merge entity @s {NoAI:1b,Tags:[\"made\"]}",
        "commands.data.entity.modified(entity.minecraft.cow)",
    );
    done(
        bot,
        world,
        "execute as @e[tag=made] at @s positioned ~ ~1 ~ run tp Victim ~ ~ ~",
        "commands.teleport.success.location.single(Victim, ",
    );
    done(
        bot,
        world,
        "execute as Victim at @s if entity @e[type=cow,distance=..2]",
        "commands.execute.conditional.pass_count(1)",
    );
    command(bot, "execute as Victim run say mine");
    answer(foe, seen, "chat.type.announcement(Victim, mine)");
    duel.finish();
}

/// Функции из набора данных: `function`, `return`, `schedule`, макросы, теги, предел длины
/// цепочки, `datapack` и `reload`.
#[test]
fn datapack_functions() {
    let dir = std::env::temp_dir().join(format!("column-functions-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let pack = dir.join("datapacks/test");
    let meta = r#"{"pack":{"description":"t","min_format":[107,1],"max_format":[107,1]}}"#;
    let pair = r#"{"values":["test:one","test:ten",{"id":"test:no","required":false}]}"#;
    let one = "# комментарий\nscoreboard players add #sum n \\\n    1\nreturn 1\n";
    let ten = "return run scoreboard players add #sum n 10\nscoreboard players add #sum n 1000\n";
    let files = [
        ("pack.mcmeta", meta),
        (
            "data/minecraft/tags/function/load.json",
            r#"{"values":["test:load"]}"#,
        ),
        (
            "data/minecraft/tags/function/tick.json",
            r#"{"values":["test:tick"]}"#,
        ),
        ("data/test/tags/function/pair.json", pair),
        (
            "data/test/function/load.mcfunction",
            "scoreboard objectives add n dummy",
        ),
        (
            "data/test/function/tick.mcfunction",
            "scoreboard players add #ticks n 1",
        ),
        ("data/test/function/one.mcfunction", one),
        ("data/test/function/ten.mcfunction", ten),
        (
            "data/test/function/add.mcfunction",
            "$scoreboard players add #sum n $(value)",
        ),
        (
            "data/test/function/loop.mcfunction",
            "scoreboard players add #loop n 1\nfunction test:loop",
        ),
        ("data/test/function/ping.mcfunction", "say ping"),
    ];
    for (name, text) in files {
        let path = pack.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    let Some(mut duel) = Duel::start_in(dir.clone()) else {
        return;
    };
    let Duel {
        bot,
        world,
        console,
        ..
    } = &mut duel;
    assert!(console.run("op Striker"));
    answer(bot, world, "chat.type.admin");
    let get = "commands.scoreboard.players.get.success";

    // макрос: без доводов не собирается
    done(
        bot,
        world,
        "function test:add {value:5}",
        "commands.function.scheduled.single(test:add)",
    );
    done(
        bot,
        world,
        "scoreboard players get #sum n",
        &format!("{get}(#sum, 5, "),
    );
    done(
        bot,
        world,
        "function test:add",
        "commands.function.instantiationFailure(test:add, ",
    );
    done(
        bot,
        world,
        "data merge storage test:args {value:2}",
        "commands.data.storage.modified(test:args)",
    );
    done(
        bot,
        world,
        "function test:add with storage test:args",
        "commands.function.scheduled.single(test:add)",
    );
    done(
        bot,
        world,
        "scoreboard players get #sum n",
        &format!("{get}(#sum, 7, "),
    );

    // тег из двух функций: итоги складываются, `return run` обрывает функцию
    done(
        bot,
        world,
        "execute store result score #r n run function #test:pair",
        "commands.function.result(test:ten, 18)",
    );
    done(
        bot,
        world,
        "scoreboard players get #r n",
        &format!("{get}(#r, 19, "),
    );
    done(
        bot,
        world,
        "execute if function test:one run say yes",
        "chat.type.announcement(Striker, yes)",
    );
    done(
        bot,
        world,
        "scoreboard players get #sum n",
        &format!("{get}(#sum, 19, "),
    );
    done(
        bot,
        world,
        "function test:missing",
        "arguments.function.unknown(test:missing)",
    );

    // предел длины цепочки: вызов и 49 с половиной кругов по две команды
    done(
        bot,
        world,
        "gamerule max_command_sequence_length 100",
        "commands.gamerule.set(",
    );
    done(
        bot,
        world,
        "function test:loop",
        "commands.function.scheduled.single(test:loop)",
    );
    done(
        bot,
        world,
        "scoreboard players get #loop n",
        &format!("{get}(#loop, 50, "),
    );

    // функции тика и отложенный вызов от имени сервера
    done(
        bot,
        world,
        "execute if score #ticks n matches 20..",
        "commands.execute.conditional.pass",
    );
    done(
        bot,
        world,
        "schedule function test:ping 10t",
        "commands.schedule.created.function(test:ping, 10, ",
    );
    answer(bot, world, "chat.type.announcement(Server, ping)");
    done(
        bot,
        world,
        "schedule clear test:ping",
        "commands.schedule.cleared.failure(test:ping)",
    );

    // наборы
    done(
        bot,
        world,
        "datapack list enabled",
        "commands.datapack.list.enabled.success(2, ",
    );
    done(
        bot,
        world,
        "datapack disable \"file/test\"",
        "commands.datapack.modify.disable(",
    );
    done(
        bot,
        world,
        "function test:one",
        "arguments.function.unknown(test:one)",
    );
    done(
        bot,
        world,
        "datapack enable \"file/test\"",
        "commands.datapack.modify.enable(",
    );
    done(bot, world, "reload", "commands.reload.success");
    done(
        bot,
        world,
        "function test:one",
        "commands.function.result(test:one, 1)",
    );
    done(
        bot,
        world,
        "datapack create more \"ещё\"",
        "commands.datapack.create.success(more)",
    );
    assert!(dir.join("datapacks/more/pack.mcmeta").is_file());
    duel.finish();
    let _ = std::fs::remove_dir_all(&dir);
}

/// `locate`: структуры, биомы и места для жителей.
#[test]
fn locate_finds_structures_biomes_and_places() {
    let Some(mut duel) = Duel::start() else {
        return;
    };
    let Duel {
        bot,
        world,
        console,
        ..
    } = &mut duel;
    assert!(console.run("op Striker"));
    answer(bot, world, "chat.type.admin");

    command(bot, "locate biome #minecraft:is_forest");
    let found = answer(bot, world, "commands.locate.biome.success(");
    assert!(found.contains("#minecraft:is_forest (minecraft:"), "{found}");
    command(bot, "locate structure #village");
    let found = answer(bot, world, "commands.locate.structure.success(");
    assert!(found.contains("#minecraft:village (minecraft:village_"), "{found}");
    command(bot, "locate structure minecraft:stronghold");
    let found = answer(bot, world, "commands.locate.structure.success(");
    assert!(found.contains("chat.coordinates("), "{found}");
    done(
        bot,
        world,
        "locate structure nothing",
        "commands.locate.structure.invalid(minecraft:nothing)",
    );
    done(
        bot,
        world,
        "locate biome minecraft:the_void",
        "commands.locate.biome.not_found(minecraft:the_void)",
    );
    done(
        bot,
        world,
        "execute align xyz run setblock ~3 ~ ~ composter",
        "commands.setblock.success(",
    );
    command(bot, "locate poi minecraft:farmer");
    let found = answer(bot, world, "commands.locate.poi.success(minecraft:farmer, ");
    assert!(found.ends_with(", 3)"), "{found}");
    // под `execute store` итог нужен сразу: ищется на месте, расстояние попадает в счет
    assert!(console.run("scoreboard objectives add far dummy"));
    command(
        bot,
        "execute store result score @s far run locate structure #village",
    );
    let found = answer(bot, world, "commands.locate.structure.success(");
    let distance = found.rsplit(", ").next().unwrap().trim_end_matches(')');
    command(bot, "scoreboard players get @s far");
    let got = answer(bot, world, "commands.scoreboard.players.get.success(");
    assert!(got.contains(&format!("Striker, {distance}, ")), "{found} {got}");
    duel.finish();
}

/// Брошенное око Края поднимается в сторону крепости, которую называет `locate`.
#[test]
fn an_ender_eye_flies_to_the_stronghold() {
    let Some(mut duel) = Duel::start() else {
        return;
    };
    let at = arena(&mut duel);
    let Duel {
        bot,
        world,
        console,
        ..
    } = &mut duel;
    assert!(console.run("op Striker"));
    command(bot, "locate structure minecraft:stronghold");
    let found = answer(bot, world, "commands.locate.structure.success(");
    let place = found.split("chat.coordinates(").nth(1).unwrap();
    let mut numbers = place.split([',', ')']).map(str::trim);
    let x: f64 = numbers.next().unwrap().parse().unwrap();
    let z: f64 = numbers.nth(1).unwrap().parse().unwrap();

    assert!(console.run("give Striker ender_eye"));
    play_until(bot, world, |w| holds(w, 36, "ender_eye", 1));
    let eye = [at[0], at[1] + 1.62, at[2]];
    // бросок в воздух: в рамку портала око бы не бросилось
    use_at(bot, eye, [at[0], at[1] + 30.0, at[2] + 4.0], 1);
    let flying = appeared(bot, world, "eye_of_ender");
    play_until(bot, world, |w| w.inventory.get(36) == Some(&None));
    let start = world.entities[&flying];
    play_until(bot, world, |w| {
        w.entities
            .get(&flying)
            .is_some_and(|p| (p[0] - start[0]).hypot(p[2] - start[2]) > 6.0)
    });
    let now = world.entities[&flying];
    let went = [now[0] - start[0], now[2] - start[2]];
    let aim = [x - start[0], z - start[2]];
    let dot = went[0] * aim[0] + went[1] * aim[1];
    let cosine = dot / went[0].hypot(went[1]) / aim[0].hypot(aim[1]);
    assert!(cosine > 0.99, "{went:?} {aim:?}");
    assert!(now[1] > start[1], "{start:?} {now:?}");
    // четыре секунды спустя око лопается или падает предметом
    play_until(bot, world, |w| !w.entities.contains_key(&flying));
    duel.finish();
}

/// Пустая карта в руке заполняется: сервер чертит местность вокруг и ставит значок игрока.
#[test]
fn a_held_map_is_drawn_around_the_player() {
    let Some(mut duel) = Duel::start() else {
        return;
    };
    let at = arena(&mut duel);
    let Duel {
        bot,
        world,
        console,
        ..
    } = &mut duel;
    assert!(console.run("give Striker map"));
    play_until(bot, world, |w| holds(w, 36, "map", 1));
    let eye = [at[0], at[1] + 1.62, at[2]];
    use_at(bot, eye, [at[0], at[1] + 30.0, at[2] + 4.0], 1);
    play_until(bot, world, |w| holds(w, 36, "filled_map", 1));
    // карта 128x128 блоков, игрок где-то на ней: значок и почерченные вокруг него пиксели
    let drawn = |w: &World| {
        w.maps.get(&0).is_some_and(|m| {
            let painted = m.colors.iter().filter(|&&c| c > 3).count();
            painted > 3000 && m.icons.iter().any(|i| i.0 == 0)
        })
    };
    play_until(bot, world, drawn);
    let sheet = &world.maps[&0];
    let (_, x, z) = *sheet.icons.iter().find(|i| i.0 == 0).unwrap();
    let pixel = |v: i8| (i32::from(v) / 2 + 64) as usize;
    assert!(sheet.colors[pixel(x) + pixel(z) * 128] > 3);
    duel.finish();
}

/// Картограф второй ступени продает карту к постройке: на ней метка цели и очертания берегов.
#[test]
fn a_cartographer_sells_a_map_to_a_structure() {
    let Some(mut duel) = Duel::start() else {
        return;
    };
    let at = arena(&mut duel);
    let Duel {
        bot,
        world,
        console,
        ..
    } = &mut duel;
    assert!(console.run("time set day"));
    let [x, y, z] = at.map(|v| v.floor() as i32);
    let item = |name: &str| report_id("minecraft:item", &format!("minecraft:{name}"));
    let summon = format!("summon villager {} {} {}", at[0] + 2.0, at[1], at[2]);
    assert!(console.run(&summon));
    let villager = appeared(bot, world, "villager");
    console.run("clear Striker");
    for _ in 0..3 {
        assert!(console.run("give Striker paper 64"));
    }
    play_until(bot, world, |w| holds(w, 38, "paper", 64));
    set_block_at(console, (x + 3, y, z), "cartography_table");
    let cartographer = report_id("minecraft:villager_profession", "minecraft:cartographer");
    play_until(bot, world, |w| {
        w.data.get(&(villager, 19)) == Some(&(cartographer * 10 + 1))
    });

    interact(bot, villager);
    play_until(bot, world, |w| w.screen.is_some() && !w.offers.is_empty());
    let paper = item("paper");
    let selling = world.offers.iter().position(|o| o.0.0 == paper).unwrap();
    // на одну закладку бумаги два обмена, опыта на вторую ступень хватает после пяти
    for done in [2, 4, 6] {
        let mut select = Writer::packet(ids::play_sb::SELECT_TRADE);
        select.varint(selling as i32);
        bot.send(select);
        play_until(bot, world, |w| w.window.get(2).is_some_and(Option::is_some));
        click_slot(bot, world, 2, 0, 1);
        play_until(bot, world, |w| w.offers[selling].2 >= done);
    }
    close_screen(bot, world);

    let filled = item("filled_map");
    let until = Instant::now() + Duration::from_secs(3);
    play_until(bot, world, |_| Instant::now() > until);
    world.offers.clear();
    bring_back(console, at);
    interact(bot, villager);
    play_until(bot, world, |w| w.offers.iter().any(|o| o.1.0 == filled));
    let buying = world.offers.iter().position(|o| o.1.0 == filled).unwrap();
    close_screen(bot, world);

    console.run("clear Striker");
    assert!(console.run("give Striker emerald 64"));
    assert!(console.run("give Striker compass 1"));
    play_until(bot, world, |w| holds(w, 37, "compass", 1));
    bring_back(console, at);
    interact(bot, villager);
    play_until(bot, world, |w| w.screen.is_some());
    let mut select = Writer::packet(ids::play_sb::SELECT_TRADE);
    select.varint(buying as i32);
    bot.send(select);
    let bought = Some((filled, 1));
    play_until(bot, world, |w| w.window.get(2) == Some(&bought));
    // в третью ячейку пояса
    click_slot(bot, world, 2, 0, 0);
    play_until(bot, world, |w| w.cursor == bought);
    click_slot(bot, world, 32, 0, 0);
    play_until(bot, world, |w| w.window.get(32) == Some(&bought));
    close_screen(bot, world);
    let mut held = Writer::packet(ids::play_sb::SET_CARRIED_ITEM);
    held.i16(2);
    bot.send(held);

    // метка цели (вид 8 и дальше: постройки и крестики) и бурые берега предпросмотра: в округе
    // этой деревни есть реки
    play_until(bot, world, |w| {
        w.maps.values().any(|m| {
            m.icons.iter().any(|i| i.0 >= 8)
                && m.colors.iter().any(|&c| c >> 2 == 15 || c >> 2 == 26)
        })
    });
    duel.finish();
}

/// Щелчок картой по баннеру ставит метку, картографический стол и верстак делают карту крупнее, а
/// в рамке на ней стоит метка рамки.
#[test]
fn maps_take_banners_frames_and_grow_on_tables() {
    let Some(mut duel) = Duel::start() else {
        return;
    };
    let at = arena(&mut duel);
    let Duel {
        bot,
        world,
        console,
        ..
    } = &mut duel;
    let [x, y, z] = at.map(|v| v.floor() as i32);
    let item = |name: &str| report_id("minecraft:item", &format!("minecraft:{name}"));
    let (filled, paper) = (item("filled_map"), item("paper"));
    let marked = |w: &World, map: i32, kind: i32| {
        let sheet = w.maps.get(&map);
        sheet.is_some_and(|m| m.icons.iter().any(|i| i.0 == kind))
    };
    assert!(console.run("give Striker map"));
    play_until(bot, world, |w| holds(w, 36, "map", 1));
    let eye = [at[0], at[1] + 1.62, at[2]];
    use_at(bot, eye, [at[0], at[1] + 30.0, at[2] + 4.0], 1);
    play_until(bot, world, |w| {
        holds(w, 36, "filled_map", 1) && marked(w, 0, 0)
    });

    // вид 10: белый баннер
    set_block_at(console, (x + 2, y, z), "white_banner");
    click_top(bot, (x + 2, y, z), 2);
    play_until(bot, world, |w| marked(w, 0, 10));

    let table = (x, y, z + 2);
    set_block_at(console, table, "cartography_table");
    assert!(console.run("give Striker paper 9"));
    play_until(bot, world, |w| holds(w, 37, "paper", 9));
    click_top(bot, table, 3);
    play_until(bot, world, |w| w.screen.is_some() && w.window.len() == 39);
    click_slot(bot, world, 30, 0, 1);
    play_until(bot, world, |w| w.window[0].is_some());
    click_slot(bot, world, 31, 0, 1);
    play_until(bot, world, |w| w.window[2] == Some((filled, 1)));
    click_slot(bot, world, 2, 0, 1);
    play_until(bot, world, |w| w.window[38] == Some((filled, 1)));
    close_screen(bot, world);
    play_until(bot, world, |w| w.maps.get(&1).is_some_and(|m| m.scale == 1));

    // восемь листов вокруг карты на верстаке
    let bench = (x, y, z - 2);
    set_block_at(console, bench, "crafting_table");
    click_top(bot, bench, 4);
    play_until(bot, world, |w| w.window.len() == 46);
    let held = world.window.iter().position(|s| *s == Some((paper, 8)));
    click_slot(bot, world, held.unwrap() as i16, 0, 0);
    play_until(bot, world, |w| w.cursor == Some((paper, 8)));
    for cell in [1, 2, 3, 4, 6, 7, 8, 9] {
        click_slot(bot, world, cell, 1, 0);
        play_until(bot, world, |w| w.window[cell as usize] == Some((paper, 1)));
    }
    click_slot(bot, world, 45, 0, 0);
    play_until(bot, world, |w| w.cursor == Some((filled, 1)));
    click_slot(bot, world, 5, 0, 0);
    play_until(bot, world, |w| w.window[0] == Some((filled, 1)));
    click_slot(bot, world, 0, 0, 1);
    play_until(bot, world, |w| w.window[45] == Some((filled, 1)));
    close_screen(bot, world);
    play_until(bot, world, |w| w.maps.get(&2).is_some_and(|m| m.scale == 2));

    // вид 1: метка рамки
    assert!(console.run("give Striker item_frame"));
    play_until(bot, world, |w| holds(w, 36, "item_frame", 1));
    click_top(bot, (x - 2, y - 1, z), 5);
    let frame = appeared(bot, world, "item_frame");
    hold_slot(bot, 8);
    interact(bot, frame);
    play_until(bot, world, |w| w.inventory[44].is_none() && marked(w, 2, 1));
    duel.finish();
}

/// Упоминается ли имя в теле пакета.
fn mentions(body: &[u8], name: &str) -> bool {
    body.windows(name.len()).any(|w| w == name.as_bytes())
}

/// Щелчок по рецепту в книге.
fn place_recipe(bot: &mut Bot, recipe: i32, all: bool) {
    let mut w = Writer::packet(ids::play_sb::PLACE_RECIPE);
    w.varint(0);
    w.varint(recipe);
    w.bool(all);
    bot.send(w);
}

/// Бревна открывают рецепт досок, верстак дает достижение; книга выкладывает рецепт на сетку.
#[test]
fn recipes_unlock_and_advancements_are_granted() {
    let dir = std::env::temp_dir().join(format!("column-advancements-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let Some(mut duel) = Duel::start_in(dir.clone()) else {
        return;
    };
    let Duel {
        bot,
        world,
        console,
        ..
    } = &mut duel;
    command(bot, "me ready");
    answer(bot, world, "chat.type.emote");

    let log = report_id("minecraft:item", "minecraft:oak_log");
    let planks = report_id("minecraft:item", "minecraft:oak_planks");
    assert!(console.run("give Striker oak_log 2"));
    play_until(bot, world, |w| {
        !w.unlocked.is_empty() && w.inventory.iter().flatten().any(|s| s.0 == log)
    });

    // корень дерева в чат не объявляется
    assert!(console.run("give Striker crafting_table"));
    play_until(bot, world, |w| {
        w.advances
            .iter()
            .any(|a| mentions(a, "minecraft:story/root"))
    });
    assert!(console.run("give Striker cobblestone"));
    let line = answer(bot, world, "chat.type.advancement.task");
    assert!(
        line.contains("advancements.story.mine_stone.title"),
        "{line}"
    );

    // вкладка дерева запоминается
    let mut w = Writer::packet(ids::play_sb::SEEN_ADVANCEMENTS);
    w.varint(0);
    w.string("minecraft:story/root");
    bot.send(w);
    play_until(bot, world, |w| w.tabs == 1);

    // остается один открытый рецепт: номер его записи известен клиенту
    assert!(console.run("recipe take Striker *"));
    world.unlocked.clear();
    assert!(console.run("recipe give Striker oak_planks"));
    play_until(bot, world, |w| !w.unlocked.is_empty());
    let mut r = Reader::new(&world.unlocked[0]);
    assert_eq!(r.varint().unwrap(), 1, "записей в пакете");
    let recipe = r.varint().unwrap();

    place_recipe(bot, recipe, false);
    play_until(bot, world, |w| {
        w.inventory[1] == Some((log, 1)) && w.inventory[0] == Some((planks, 4))
    });
    place_recipe(bot, recipe, true);
    play_until(bot, world, |w| w.inventory[1] == Some((log, 2)));
    send_click(bot, (0, world.own_state), 0, 0, 1);
    play_until(bot, world, |w| {
        let made = w.inventory[9..45].iter().flatten();
        w.inventory[1].is_none() && made.filter(|s| s.0 == planks).map(|s| s.1).sum::<i32>() == 8
    });
    // выложить больше нечем
    place_recipe(bot, recipe, false);
    play_until(bot, world, |w| w.ghosts == 1);

    assert!(console.run("advancement revoke Striker only minecraft:story/mine_stone"));
    assert!(console.run("advancement grant Striker only minecraft:story/mine_stone"));
    answer(bot, world, "chat.type.advancement.task");
    assert!(console.run("advancement grant Striker everything"));
    play_until(bot, world, |w| {
        w.advances
            .iter()
            .any(|a| mentions(a, "minecraft:end/levitate"))
    });

    // по правилу игры неоткрытое не крафтится; пояс начинается с ячейки 36
    assert!(console.run("recipe take Striker *"));
    assert!(console.run("gamerule minecraft:limited_crafting true"));
    assert!(console.run("clear Striker"));
    assert!(console.run("give Striker oak_log"));
    play_until(bot, world, |w| w.inventory[36] == Some((log, 1)));
    send_click(bot, (0, world.own_state), 1, 0, 2);
    play_until(bot, world, |w| w.inventory[1] == Some((log, 1)));
    assert_eq!(world.inventory[0], None);
    assert!(console.run("recipe give Striker oak_planks"));
    send_click(bot, (0, world.own_state), 1, 0, 2);
    play_until(bot, world, |w| w.inventory[1].is_none());
    send_click(bot, (0, world.own_state), 1, 0, 2);
    play_until(bot, world, |w| w.inventory[0] == Some((planks, 4)));

    duel.finish();
    let read = |folder: &str| {
        let mut files = std::fs::read_dir(dir.join(folder)).unwrap();
        files.find_map(|f| {
            let path = f.unwrap().path();
            let text = std::fs::read_to_string(&path).ok()?;
            text.contains("minecraft:story/root").then_some(text)
        })
    };
    let saved = read("players/advancements").expect("файл достижений");
    assert!(saved.contains("\"crafting_table\""), "{saved}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Счетчики растут от дел игрока, приходят по запросу, идут в цели табло и в файл мира.
#[test]
fn statistics_are_counted_sent_and_saved() {
    let dir = std::env::temp_dir().join(format!("column-stats-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let Some(mut duel) = Duel::start_in(dir.clone()) else {
        return;
    };
    let Duel {
        bot,
        world,
        console,
        ..
    } = &mut duel;
    command(bot, "me ready");
    answer(bot, world, "chat.type.emote");
    assert!(console.run("gamemode survival Striker"));
    assert!(console.run("scoreboard objectives add mined minecraft.mined:minecraft.dandelion"));
    assert!(console.run("scoreboard objectives setdisplay sidebar mined"));

    // цветок мгновенно ломается и подбирается с соседней клетки
    let [x, y, z] = world.spawn;
    let (cx, cy, cz) = (x.floor() as i32 + 1, y.floor() as i32, z.floor() as i32);
    // площадка, чтобы вещь не улетела вниз
    let (low, high) = ((cx - 1, cz - 1), (cx + 1, cz + 1));
    assert!(console.run(&format!(
        "fill {} {below} {} {} {below} {} dirt",
        low.0,
        low.1,
        high.0,
        high.1,
        below = cy - 1
    )));
    assert!(console.run(&format!("setblock {cx} {cy} {cz} dandelion")));
    let flower = report_id("minecraft:item", "minecraft:dandelion");
    play_until(bot, world, |w| !w.blocks.is_empty());
    stand_at(bot, world.spawn);
    mine(bot, 0, (cx, cy, cz), 1);
    let score = ("Striker".to_string(), "mined".to_string());
    play_until(bot, world, |w| w.scores.get(&score) == Some(&1));
    fetch(bot, world, flower);

    // прыжок: с земли вверх
    stand_at(bot, world.spawn);
    let mut w = Writer::packet(ids::play_sb::MOVE_PLAYER_POS);
    for v in [x, y + 0.4, z] {
        w.f64(v);
    }
    w.u8(0);
    bot.send(w);
    stand_at(bot, world.spawn);
    let held = world.inventory[36..45]
        .iter()
        .position(|s| s.is_some_and(|s| s.0 == flower))
        .expect("цветок в поясе");
    hold_slot(bot, held as i16);
    throw(bot, false);
    // консоль быстрее сети: ответ на свою команду значит, что выброс уже разобран
    command(bot, "me thrown");
    answer(bot, world, "chat.type.emote");
    assert!(console.run("kill Striker"));
    play_until(bot, world, |w| !w.deaths.is_empty());

    let mut w = Writer::packet(ids::play_sb::CLIENT_COMMAND);
    w.varint(1);
    bot.send(w);
    let kind = |name: &str| report_id("minecraft:stat_type", name);
    let custom = |name: &str| (kind("minecraft:custom"), report_id("minecraft:custom_stat", name));
    let block = report_id("minecraft:block", "minecraft:dandelion");
    play_until(bot, world, |w| !w.stats.is_empty());
    let stats = &world.stats;
    let value = |key: (i32, i32)| stats.get(&key).copied().unwrap_or(0);
    assert_eq!(value((kind("minecraft:mined"), block)), 1, "{stats:?}");
    assert_eq!(value((kind("minecraft:picked_up"), flower)), 1, "{stats:?}");
    assert_eq!(value((kind("minecraft:dropped"), flower)), 1, "{stats:?}");
    assert_eq!(value(custom("minecraft:drop")), 1, "{stats:?}");
    // подход к цветку с земли вверх тоже мог засчитаться прыжком
    assert!(value(custom("minecraft:jump")) > 0, "{stats:?}");
    assert_eq!(value(custom("minecraft:deaths")), 1, "{stats:?}");
    assert_eq!(value(custom("minecraft:time_since_death")), 0, "{stats:?}");
    assert!(value(custom("minecraft:play_time")) > 0, "{stats:?}");
    assert!(value(custom("minecraft:total_world_time")) > 0, "{stats:?}");

    duel.finish();
    // у второго игрока свой файл, нужен тот, где есть добыча
    let files = std::fs::read_dir(dir.join("players/stats")).unwrap();
    let saved = files
        .map(|file| std::fs::read_to_string(file.unwrap().path()).unwrap())
        .find(|text| text.contains("\"minecraft:mined\""))
        .expect("файл статистики");
    assert!(saved.contains("\"minecraft:leave_game\": 1"), "{saved}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Торт едят, в горшок сажают, котел наполняют и черпают, проигрыватель играет, тыкву режут.
#[test]
fn blocks_answer_clicks() {
    let dir = std::env::temp_dir().join(format!("column-clicks-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let Some(mut duel) = Duel::start_in(dir.clone()) else {
        return;
    };
    let Duel {
        bot,
        world,
        console,
        ..
    } = &mut duel;
    let data = concat!(env!("CARGO_MANIFEST_DIR"), "/../../reference/vanilla-data");
    let data = column_worldgen::data::DataDir::new(data);
    let blocks = column_worldgen::features::level::BlockData::load(&data).unwrap();
    let is = |world: &World, pos, block: &str| {
        world.blocks.get(&pos).is_some_and(|&state| {
            let state = u16::try_from(state).unwrap();
            blocks.reg.name(state) == format!("minecraft:{block}")
        })
    };
    let has = |world: &World, pos, name: &str, value: &str| {
        world.blocks.get(&pos).is_some_and(|&state| {
            let state = u16::try_from(state).unwrap();
            blocks.reg.property(state, name) == Some(value)
        })
    };
    let [x, y, z] = world.spawn.map(|v| v.floor() as i32);
    let at = (x + 2, y, z);
    play_until(bot, world, |w| !w.blocks.is_empty());
    stand_at(bot, world.spawn);
    assert!(console.run("gamemode survival Striker"));
    // еда нужна неполная, иначе торт не дается
    assert!(console.run("effect give Striker hunger 2 255"));
    // блок на земле рядом с игроком
    let prepare = |console: &column_server::Console, block: &str| {
        let below = y - 1;
        assert!(console.run(&format!("setblock {} {below} {z} dirt", at.0)));
        assert!(console.run(&format!("setblock {} {y} {z} {block}", at.0)));
    };
    // вещь в первой ячейке хотбара
    let hold = |console: &column_server::Console, bot: &mut Bot, world: &mut World, item: &str| {
        let number = report_id("minecraft:item", &format!("minecraft:{item}"));
        assert!(console.run("clear Striker"));
        assert!(console.run(&format!("give Striker {item}")));
        hold_slot(bot, 0);
        play_until(bot, world, |w| {
            w.inventory.get(36).and_then(|s| s.as_ref()).map(|s| s.0) == Some(number)
        });
    };
    let empty_hand = |console: &column_server::Console, bot: &mut Bot, world: &mut World| {
        assert!(console.run("clear Striker"));
        play_until(bot, world, |w| w.inventory.iter().all(Option::is_none));
    };
    let mut sequence = 0;
    let mut click = |bot: &mut Bot| {
        sequence += 1;
        click_top(bot, at, sequence);
    };

    // горшок: цветок внутрь и обратно
    empty_hand(console, bot, world);
    prepare(console, "flower_pot");
    hold(console, bot, world, "dandelion");
    play_until(bot, world, |w| is(w, at, "flower_pot"));
    click(bot);
    play_until(bot, world, |w| is(w, at, "potted_dandelion"));
    empty_hand(console, bot, world);
    click(bot);
    play_until(bot, world, |w| {
        is(w, at, "flower_pot") && w.inventory.iter().any(Option::is_some)
    });

    // компостер: торт поднимает уровень наверняка
    prepare(console, "composter");
    hold(console, bot, world, "cake");
    click(bot);
    play_until(bot, world, |w| has(w, at, "level", "1"));

    // котел: вылить ведро и набрать обратно
    prepare(console, "cauldron");
    hold(console, bot, world, "water_bucket");
    click(bot);
    play_until(bot, world, |w| {
        is(w, at, "water_cauldron") && has(w, at, "level", "3")
    });
    let water = report_id("minecraft:item", "minecraft:water_bucket");
    play_until(bot, world, |w| {
        w.inventory[36].as_ref().is_some_and(|s| s.0 != water)
    });
    click(bot);
    play_until(bot, world, |w| {
        is(w, at, "cauldron") && w.inventory[36].as_ref().is_some_and(|s| s.0 == water)
    });

    // проигрыватель: поставить пластинку и вынуть
    prepare(console, "jukebox");
    hold(console, bot, world, "music_disc_13");
    click(bot);
    play_until(bot, world, |w| has(w, at, "has_record", "true"));
    empty_hand(console, bot, world);
    click(bot);
    play_until(bot, world, |w| has(w, at, "has_record", "false"));

    // тыква под ножницами
    prepare(console, "pumpkin");
    hold(console, bot, world, "shears");
    click(bot);
    play_until(bot, world, |w| is(w, at, "carved_pumpkin"));

    // торт: кусок за щелчок
    empty_hand(console, bot, world);
    prepare(console, "cake");
    play_until(bot, world, |w| is(w, at, "cake") && has(w, at, "bites", "0"));
    std::thread::sleep(std::time::Duration::from_secs(1));
    click(bot);
    play_until(bot, world, |w| has(w, at, "bites", "1"));

    // свеча на целый торт и ягоды с куста
    prepare(console, "cake");
    hold(console, bot, world, "candle");
    play_until(bot, world, |w| has(w, at, "bites", "0"));
    click(bot);
    play_until(bot, world, |w| is(w, at, "candle_cake"));
    empty_hand(console, bot, world);
    prepare(console, "sweet_berry_bush[age=3]");
    play_until(bot, world, |w| has(w, at, "age", "3"));
    click(bot);
    play_until(bot, world, |w| has(w, at, "age", "1"));

    duel.finish();
    let _ = std::fs::remove_dir_all(&dir);
}

fn set_command(bot: &mut Bot, (x, y, z): (i32, i32, i32), line: &str, mode: i32, flags: u8) {
    let mut w = Writer::packet(ids::play_sb::SET_COMMAND_BLOCK);
    w.position(x, y, z);
    w.string(line);
    w.varint(mode);
    w.u8(flags);
    bot.send(w);
}

#[test]
fn command_blocks_run_chains_and_repeat() {
    let Some(mut duel) = Duel::start() else {
        return;
    };
    let Duel {
        bot,
        world,
        console,
        ..
    } = &mut duel;
    let [x, y, z] = world.spawn.map(|v| v.floor() as i32);
    stand_at(bot, world.spawn);
    assert!(console.run("op Striker"));
    assert!(console.run("gamemode creative Striker"));
    answer(bot, world, "gameMode.changed(gameMode.creative)");
    let ask = |bot: &mut Bot, world: &mut World, line: &str, start: &str| {
        command(bot, line);
        answer(bot, world, start)
    };
    let passed = "commands.execute.conditional.pass";
    // ряд командных блоков вдоль x, каждый со своей целью тремя блоками выше
    let at = |step: i32| (x + 2 + step, y, z);
    let above = |step: i32| format!("{} {} {z}", x + 2 + step, y + 3);
    let setblock = |step: i32, block: &str| {
        let (px, py, pz) = at(step);
        assert!(console.run(&format!("setblock {px} {py} {pz} {block}")));
    };
    for step in 0..7 {
        let block = match step {
            0 => "command_block[facing=east]",
            2 | 4 => "chain_command_block[facing=east,conditional=true]",
            _ => "chain_command_block[facing=east]",
        };
        setblock(step, block);
    }
    let place = |step: i32, block: &str| format!("setblock {} {block}", above(step));
    set_command(bot, at(0), &place(0, "stone"), 2, 1);
    set_command(bot, at(1), &place(1, "dirt"), 0, 1 | 4);
    set_command(bot, at(2), &place(2, "sand"), 0, 1 | 2 | 4);
    // проваливается: выше потолка мира
    set_command(bot, at(3), "setblock 0 -1000 0 stone", 0, 4);
    set_command(bot, at(4), &place(4, "glass"), 0, 2 | 4);
    set_command(bot, at(5), &place(5, "gravel"), 0, 4);
    // этот не запитан и не всегда активен
    set_command(bot, at(6), &place(6, "clay"), 0, 0);
    for _ in 0..7 {
        answer(bot, world, "advMode.setCommand.success");
    }

    // окно открывается данными блока
    click_top(bot, at(0), 1);
    play_until(bot, world, |w| {
        let key = (at(0).0, at(0).1, at(0).2);
        w.block_entities.get(&key).is_some_and(|(_, tag)| {
            tag.get("Command").and_then(Tag::as_str) == Some(place(0, "stone").as_str())
        })
    });

    let comparator = format!("{} {y} {}", at(0).0, z - 1);
    let support = format!("setblock {} {} {} dirt", at(0).0, y - 1, z - 1);
    assert!(console.run(&support));
    let line = format!("setblock {comparator} comparator[facing=south]");
    assert!(console.run(&line));
    assert!(console.run(&format!("setblock {} {y} {} redstone_block", at(0).0, z + 1)));
    for (step, block) in [(0, "stone"), (1, "dirt"), (2, "sand"), (5, "gravel")] {
        let check = format!("execute if block {} {block}", above(step));
        let started = Instant::now();
        loop {
            command(bot, &check);
            let said = answer(bot, world, "commands.execute.conditional.");
            if said.starts_with(passed) {
                break;
            }
            assert!(started.elapsed() < Duration::from_secs(20), "{block}: {said}");
            std::thread::sleep(Duration::from_millis(50));
        }
    }
    // условный после неудачного и ненастроенный на работу молчат
    for step in [4, 6] {
        let check = format!("execute if block {} air", above(step));
        ask(bot, world, &check, passed);
    }
    let (px, py, pz) = at(0);
    let data = format!("data get block {px} {py} {pz}");
    let said = ask(bot, world, &data, "commands.data.block.query");
    assert!(said.contains("SuccessCount: 1"), "{said}");
    assert!(said.contains("powered: 1b"), "{said}");
    assert!(said.contains("commands.setblock.success"), "{said}");

    // компаратор за блоком читает число удач
    let lit = format!("execute if block {comparator} comparator[powered=true]");
    let started = Instant::now();
    loop {
        command(bot, &lit);
        let said = answer(bot, world, "commands.execute.conditional.");
        if said.starts_with(passed) {
            break;
        }
        assert!(started.elapsed() < Duration::from_secs(20), "{said}");
        std::thread::sleep(Duration::from_millis(50));
    }

    // повторяющий работает каждый тик, пока всегда активен
    assert!(console.run("scoreboard objectives add n dummy"));
    let loops = (x + 2, y, z + 4);
    let line = format!("setblock {} {y} {} repeating_command_block", loops.0, loops.2);
    assert!(console.run(&line));
    set_command(bot, loops, "scoreboard players add #ticks n 1", 1, 4);
    answer(bot, world, "advMode.setCommand.success");
    let enough = "execute if score #ticks n matches 5..";
    let started = Instant::now();
    loop {
        command(bot, enough);
        let said = answer(bot, world, "commands.execute.conditional.");
        if said.starts_with(passed) {
            break;
        }
        assert!(started.elapsed() < Duration::from_secs(20), "{said}");
        std::thread::sleep(Duration::from_millis(50));
    }
    duel.finish();
}

#[test]
fn particle_and_attribute_commands() {
    let Some(mut duel) = Duel::start() else {
        return;
    };
    let Duel {
        bot,
        world,
        console,
        ..
    } = &mut duel;
    stand_at(bot, world.spawn);
    assert!(console.run("op Striker"));
    let ask = |bot: &mut Bot, world: &mut World, line: &str, start: &str| {
        command(bot, line);
        answer(bot, world, start)
    };
    let shown = "commands.particle.success";
    for particle in [
        "flame",
        "dust{color:[1.0,0.0,0.0],scale:2.0}",
        "dust_color_transition{from_color:255,to_color:65280,scale:0.5}",
        "entity_effect{color:[0.0,1.0,0.0,1.0]}",
        "block{block_state:{Name:\"minecraft:oak_log\",Properties:{axis:\"x\"}}}",
        "item{item:\"minecraft:stick\"}",
        "shriek{delay:5}",
        "vibration{destination:{type:\"block\",pos:[1,64,1]},arrival_in_ticks:10}",
        "trail{target:[0.0,64.0,0.0],color:255,duration:20}",
    ] {
        let line = format!("particle {particle} ~ ~1 ~ 0.2 0.2 0.2 0.0 4 force");
        let said = ask(bot, world, &line, shown);
        let name = particle.split('{').next().unwrap();
        assert!(said.contains(name), "{said}");
    }
    let far = "particle flame 1000 64 1000";
    ask(bot, world, far, "commands.particle.failed");

    let health = report_id("minecraft:attribute", "minecraft:max_health");
    let has = |world: &World, value: f64| {
        let mut own = world.attributes.iter();
        own.any(|(key, v)| key.1 == health && (v - value).abs() < 1.0e-6)
    };
    let set = "commands.attribute.base_value.set.success";
    ask(bot, world, "attribute @s max_health base set 30", set);
    play_until(bot, world, |w| has(w, 30.0));
    let add = "commands.attribute.modifier.add.success";
    let line = "attribute @s max_health modifier add test:more 0.5 add_multiplied_base";
    ask(bot, world, line, add);
    play_until(bot, world, |w| has(w, 45.0));
    ask(
        bot,
        world,
        line,
        "commands.attribute.failed.modifier_already_present",
    );
    let got = "commands.attribute.value.get.success";
    let said = ask(bot, world, "attribute @s max_health get", got);
    assert!(said.ends_with("45.0)"), "{said}");
    let got = "commands.attribute.modifier.value.get.success";
    let line = "attribute @s max_health modifier value get test:more";
    let said = ask(bot, world, line, got);
    assert!(said.ends_with("0.5)"), "{said}");
    let gone = "commands.attribute.modifier.remove.success";
    ask(bot, world, "attribute @s max_health modifier remove test:more", gone);
    play_until(bot, world, |w| has(w, 30.0));
    let back = "commands.attribute.base_value.reset.success";
    ask(bot, world, "attribute @s max_health base reset", back);
    play_until(bot, world, |w| has(w, 20.0));
    duel.finish();
}

#[test]
fn item_command_moves_stacks_between_blocks_and_players() {
    let Some(mut duel) = Duel::start() else {
        return;
    };
    let Duel {
        bot,
        world,
        console,
        ..
    } = &mut duel;
    let [x, y, z] = world.spawn.map(|v| v.floor() as i32);
    stand_at(bot, world.spawn);
    assert!(console.run("op Striker"));
    let ask = |bot: &mut Bot, world: &mut World, line: &str, start: &str| {
        command(bot, line);
        answer(bot, world, start)
    };
    let chest = format!("{} {y} {z}", x + 2);
    let stone = format!("{} {y} {z}", x + 3);
    let furnace = format!("{} {y} {z}", x + 4);
    let jukebox = format!("{} {y} {z}", x + 5);
    for (at, block) in [
        (&chest, "chest"),
        (&stone, "stone"),
        (&furnace, "furnace"),
        (&jukebox, "jukebox"),
    ] {
        assert!(console.run(&format!("setblock {at} {block}")));
    }
    let item = |name: &str| report_id("minecraft:item", name);
    let diamond = item("minecraft:diamond");
    let stick = item("minecraft:stick");
    let helmet = item("minecraft:diamond_helmet");
    let block_set = "commands.item.block.set.success";
    let player_set = "commands.item.entity.set.success.single";

    let line = format!("item replace block {chest} container.3 with diamond 5");
    let said = ask(bot, world, &line, block_set);
    assert!(said.contains("diamond"), "{said}");
    let line = "item replace entity @s hotbar.1 with stick 10";
    ask(bot, world, line, player_set);
    let line = "item replace entity @s armor.head with diamond_helmet";
    ask(bot, world, line, player_set);
    let line = format!("item replace entity @s weapon.offhand from block {chest} container.3");
    ask(bot, world, &line, player_set);
    play_until(bot, world, |w| {
        w.inventory.get(37) == Some(&Some((stick, 10)))
            && w.inventory.get(5) == Some(&Some((helmet, 1)))
            && w.inventory.get(45) == Some(&Some((diamond, 5)))
    });
    let line = format!("item replace block {chest} container.0 from entity @s hotbar.1");
    ask(bot, world, &line, block_set);
    let passed = "commands.execute.conditional.pass";
    let line = format!("execute if items block {chest} container.0 stick");
    ask(bot, world, &line, passed);
    // пустое место очищает цель
    let line = "item replace entity @s hotbar.1 from entity @s hotbar.8";
    ask(bot, world, line, player_set);
    play_until(bot, world, |w| w.inventory.get(37) == Some(&None));

    let line = format!("item replace block {furnace} container.2 with diamond 3");
    ask(bot, world, &line, block_set);
    let line = format!("execute if items block {furnace} container.2 diamond");
    ask(bot, world, &line, passed);
    let line = format!("item replace block {jukebox} container.0 with music_disc_cat");
    ask(bot, world, &line, block_set);
    let line = format!("execute if block {jukebox} jukebox[has_record=true]");
    ask(bot, world, &line, passed);

    let line = format!("item replace block {stone} container.0 with stick");
    ask(bot, world, &line, "commands.item.target.not_a_container");
    let line = format!("item replace entity @s hotbar.0 from block {stone} container.0");
    ask(bot, world, &line, "commands.item.source.not_a_container");
    let line = format!("item replace block {chest} container.40 with stick");
    ask(bot, world, &line, "commands.item.target.no_such_slot");
    let line = "item replace entity @s hotbar.0 with ender_pearl 64";
    ask(bot, world, line, "arguments.item.overstacked");
    let line = "item replace entity @s mob.inventory.0 with stick";
    ask(bot, world, line, "commands.item.target.no_changed.known_item");
    duel.finish();
}

#[test]
fn loot_command_gives_what_tables_roll() {
    let Some(mut duel) = Duel::start() else {
        return;
    };
    let Duel {
        bot,
        world,
        console,
        ..
    } = &mut duel;
    let [x, y, z] = world.spawn.map(|v| v.floor() as i32);
    stand_at(bot, world.spawn);
    assert!(console.run("op Striker"));
    let ask = |bot: &mut Bot, world: &mut World, line: &str, start: &str| {
        command(bot, line);
        answer(bot, world, start)
    };
    let chest = format!("{} {y} {z}", x + 2);
    let ore = format!("{} {y} {z}", x + 3);
    let stone = format!("{} {y} {z}", x + 4);
    let empty = format!("{} {} {z}", x + 4, y + 40);
    for (at, block) in [(&chest, "chest"), (&ore, "diamond_ore"), (&stone, "stone")] {
        assert!(console.run(&format!("setblock {at} {block}")));
    }
    let item = |name: &str| report_id("minecraft:item", name);
    let diamond = item("minecraft:diamond");
    let cobblestone = item("minecraft:cobblestone");
    let one = "commands.drop.success.single_with_table";
    let passed = "commands.execute.conditional.pass";

    let line = format!("loot give @s mine {ore} diamond_pickaxe");
    let said = ask(bot, world, &line, one);
    assert!(said.contains("minecraft:blocks/diamond_ore"), "{said}");
    play_until(bot, world, |w| {
        w.inventory.get(36) == Some(&Some((diamond, 1)))
    });
    // инструмент таблицу камня не волнует: булыжник выпадает и без кирки
    let line = format!("loot give @s mine {stone}");
    let said = ask(bot, world, &line, one);
    assert!(said.contains("cobblestone"), "{said}");
    let many = "commands.drop.success.multiple_with_table";

    let line = format!("loot replace entity @s hotbar.2 3 mine {stone} diamond_pickaxe");
    let said = ask(bot, world, &line, many);
    assert!(said.contains("(3, "), "{said}");
    play_until(bot, world, |w| {
        w.inventory.get(38) == Some(&Some((cobblestone, 1))) && w.inventory.get(39) == Some(&None)
    });
    let line = format!("loot insert {chest} mine {stone} diamond_pickaxe");
    ask(bot, world, &line, one);
    ask(bot, world, &line, one);
    let line = format!("execute if items block {chest} container.0 cobblestone");
    ask(bot, world, &line, passed);
    let line = format!("data get block {chest} Items[0].count");
    let said = ask(bot, world, &line, "commands.data.block.query");
    assert!(said.ends_with("2)"), "{said}");

    let line = format!("loot replace block {chest} container.5 loot chests/simple_dungeon");
    ask(bot, world, &line, "commands.drop.success.");
    let line = format!("loot replace block {chest} container.40 loot chests/simple_dungeon");
    ask(bot, world, &line, "commands.item.target.no_such_slot");
    let line = format!("loot spawn {chest} fish gameplay/fishing {ore}");
    ask(bot, world, &line, "commands.drop.success.single");
    let line = "loot give @s kill @s";
    let said = ask(bot, world, line, many);
    assert!(said.contains("minecraft:entities/player"), "{said}");
    assert!(console.run(&format!("summon cow {stone} {{NoAI:1b}}")));
    let line = "loot give @s kill @e[type=cow,limit=1]";
    let said = ask(bot, world, line, "commands.drop.success.");
    assert!(said.contains("minecraft:entities/cow"), "{said}");

    let line = format!("loot give @s mine {empty}");
    ask(bot, world, &line, "commands.drop.no_loot_table.block");
    let line = format!("loot insert {ore} mine {stone}");
    ask(bot, world, &line, "commands.item.target.not_a_container");
    duel.finish();
}

#[test]
fn tab_asks_the_server_for_suggestions() {
    let Some(mut duel) = Duel::start() else {
        return;
    };
    let Duel {
        bot,
        world,
        console,
        ..
    } = &mut duel;
    assert!(console.run("op Striker"));
    assert!(console.run("bossbar add test:bar \"Bar\""));
    assert!(console.run("scoreboard objectives add poll trigger"));
    assert!(console.run("scoreboard players enable Striker poll"));
    assert!(console.run("tag Striker add marked"));
    let mut transaction = 0;
    let mut ask = |bot: &mut Bot, world: &mut World, line: &str| {
        transaction += 1;
        let mut w = Writer::packet(ids::play_sb::COMMAND_SUGGESTION);
        w.varint(transaction);
        w.string(line);
        bot.send(w);
        let expected = transaction;
        play_until(bot, world, |w| {
            w.suggested.as_ref().is_some_and(|s| s.0 == expected)
        });
        let (_, start, length, words) = world.suggested.take().unwrap();
        (start, length, words)
    };
    let has = |words: &[String], word: &str| words.iter().any(|w| w == word);

    let (start, length, words) = ask(bot, world, "/bossbar remove ");
    assert_eq!((start, length), (16, 0));
    assert_eq!(words, ["test:bar"]);
    let (start, length, words) = ask(bot, world, "/bossbar remove ba");
    assert_eq!((start, length), (16, 2));
    assert_eq!(words, ["test:bar"]);
    let (_, _, words) = ask(bot, world, "/bossbar remove other");
    assert!(words.is_empty(), "{words:?}");
    let (start, _, words) = ask(bot, world, "/execute as @s run scoreboard players set ");
    assert_eq!(start, 42);
    assert!(has(&words, "Striker") && has(&words, "@a"), "{words:?}");
    let (start, length, words) = ask(bot, world, "/scoreboard players get Str");
    assert_eq!((start, length), (24, 3));
    assert_eq!(words, ["Striker"]);
    let (_, _, words) = ask(bot, world, "/trigger ");
    assert_eq!(words, ["poll"]);
    let (_, _, words) = ask(bot, world, "/tag @s remove ");
    assert_eq!(words, ["marked"]);
    let line = "/advancement grant @s only minecraft:story/mine_stone ";
    let (_, _, words) = ask(bot, world, line);
    assert_eq!(words, ["get_stone"]);
    let (_, _, words) = ask(bot, world, "/time set ");
    assert!(has(&words, "minecraft:noon"), "{words:?}");
    let (_, _, words) = ask(bot, world, "/deop ");
    assert!(has(&words, "Striker"), "{words:?}");
    let (_, _, words) = ask(bot, world, "/tick rate ");
    assert_eq!(words, ["20"]);
    duel.finish();
}

#[test]
fn locator_bar_shows_where_the_others_are() {
    let Some(mut duel) = Duel::start() else {
        return;
    };
    let Duel {
        bot,
        world,
        foe,
        console,
        ..
    } = &mut duel;
    assert!(console.run("op Striker"));
    let only = |w: &World| {
        assert!(w.marks.len() <= 1, "{:?}", w.marks);
        w.marks.values().next().cloned()
    };
    let kind = |w: &World, kind: i32| only(w).is_some_and(|m| m.kind == kind);
    play_until(bot, world, |w| kind(w, 1));
    let first = only(world).unwrap();
    assert_eq!(first.style, "minecraft:default");
    assert_eq!(first.color, None);

    assert!(console.run("execute as Victim at @s run tp @s ~1 ~ ~"));
    let moved = first.at[0] + 1;
    play_until(bot, world, |w| only(w).is_some_and(|m| m.at[0] == moved));
    // дальше 332 клеток остается только направление
    assert!(console.run("execute as Victim at @s run tp @s ~600 ~ ~"));
    play_until(bot, world, |w| kind(w, 3));
    assert!(console.run("tp Victim Striker"));
    play_until(bot, world, |w| kind(w, 1));

    // цвет команды, потом свой
    assert!(console.run("team add red"));
    assert!(console.run("team modify red color red"));
    assert!(console.run("team join red Victim"));
    let color = |w: &World| only(w).and_then(|m| m.color);
    play_until(bot, world, |w| color(w) == Some([0xFF, 0x55, 0x55]));
    command(bot, "waypoint modify Victim color hex 123456");
    play_until(bot, world, |w| color(w) == Some([0x12, 0x34, 0x56]));
    command(bot, "waypoint modify Victim style set test:flag");
    play_until(bot, world, |w| only(w).is_some_and(|m| m.style == "test:flag"));
    command(bot, "waypoint list");
    answer(bot, world, "commands.waypoint.list.success");

    assert!(console.run("gamerule locator_bar false"));
    play_until(bot, world, |w| w.marks.is_empty());
    assert!(console.run("gamerule locator_bar true"));
    play_until(bot, world, |w| w.marks.len() == 1);
    // присевшего и невидимого на полоске нет
    let keys = |foe: &mut Bot, held: u8| {
        let mut w = Writer::packet(ids::play_sb::PLAYER_INPUT);
        w.u8(held);
        foe.send(w);
    };
    keys(foe, 32);
    play_until(bot, world, |w| w.marks.is_empty());
    keys(foe, 0);
    play_until(bot, world, |w| w.marks.len() == 1);
    assert!(console.run("effect give Victim invisibility 100"));
    play_until(bot, world, |w| w.marks.is_empty());
    assert!(console.run("effect clear Victim"));
    play_until(bot, world, |w| w.marks.len() == 1);
    duel.finish();
}

/// Заряд ветра дергает рычаг и свечу, ничего не ломает и не ранит, а подброшенному им засчитывают
/// только то, что ниже места порыва. Пролом булавы обходит броню.
#[test]
fn wind_charges_push_blocks_and_spare_the_fall() {
    let Some(mut duel) = Duel::start() else {
        return;
    };
    let Duel {
        bot,
        world,
        foe,
        seen,
        foe_id,
        console,
        ..
    } = &mut duel;
    let [x, y, z] = world.spawn.map(|v| v.floor() as i32);
    let floor = y + 40;
    let (low, high) = ((x - 3, z - 3), (x + 3, z + 3));
    let stand = [
        f64::from(x) + 0.5,
        f64::from(floor + 1),
        f64::from(z) + 0.5,
    ];
    assert!(console.run(&format!(
        "fill {} {floor} {} {} {floor} {} stone",
        low.0, low.1, high.0, high.1
    )));
    let lever = (x + 1, floor + 1, z);
    let candle = (x - 1, floor + 1, z);
    assert!(console.run(&format!(
        "setblock {} {} {z} lever[face=floor]",
        lever.0, lever.1
    )));
    assert!(console.run(&format!(
        "setblock {} {} {z} candle[lit=true]",
        candle.0, candle.1
    )));
    assert!(console.run(&format!(
        "tp Striker {} {} {}",
        stand[0], stand[1], stand[2]
    )));
    play_until(bot, world, |w| {
        w.spawn == stand && w.blocks.contains_key(&lever) && w.blocks.contains_key(&candle)
    });
    let (pulled, lit) = (world.blocks[&lever], world.blocks[&candle]);
    assert!(console.run("give Striker wind_charge 2"));
    play_until(bot, world, |w| w.inventory.get(36).is_some_and(|s| s.is_some()));
    stand_at(bot, stand);

    let eye = [stand[0], stand[1] + 1.62, stand[2]];
    use_at(bot, eye, stand, 1);
    play_until(bot, world, |w| {
        w.blocks[&lever] != pulled && w.blocks[&candle] != lit
    });
    let pushed = |b: &(f32, i32, bool)| b.0 == 1.2 && b.2;
    assert!(world.blasts.iter().any(pushed), "{:?}", world.blasts);
    assert_eq!(world.health, 20.0);

    // четыре блока до места порыва даром, следующие пять уже с уроном
    for height in [4.0, 5.0] {
        move_to(bot, [stand[0], stand[1] + height, stand[2]]);
        stand_at(bot, stand);
    }
    play_until(bot, world, |w| w.health < 20.0);
    assert_eq!(world.health, 18.0);

    // алмазная броня держит три четверти удара булавы, пролом оставляет ей одну восьмую
    let struck = *foe_id;
    for (slot, piece) in [
        ("head", "helmet"),
        ("chest", "chestplate"),
        ("legs", "leggings"),
        ("feet", "boots"),
    ] {
        let line = format!("item replace entity Victim armor.{slot} with diamond_{piece}");
        assert!(console.run(&line));
    }
    assert!(console.run("item replace entity Striker hotbar.0 with mace"));
    assert!(console.run("enchant Striker minecraft:breach 4"));
    assert!(console.run("tp Victim Striker"));
    command(foe, "me ready");
    answer(foe, seen, "chat.type.emote");
    std::thread::sleep(Duration::from_secs(2));
    hit(bot, struck);
    play_until(foe, seen, |w| w.health < 20.0);
    assert!((seen.health - 14.84).abs() < 0.01, "{}", seen.health);

    // скорость душ: на песке душ быстрее, шаг на камень добавку снимает
    let speed = report_id("minecraft:attribute", "minecraft:movement_speed");
    assert!(console.run(&format!("setblock {x} {floor} {z} soul_sand")));
    assert!(console.run("item replace entity Victim hotbar.0 with diamond_boots"));
    assert!(console.run("enchant Victim minecraft:soul_speed 3"));
    let worn = "item replace entity Victim armor.feet from entity Victim hotbar.0";
    assert!(console.run(worn));
    assert!(console.run(&format!(
        "tp Victim {} {} {}",
        stand[0], stand[1], stand[2]
    )));
    stand_at(foe, stand);
    let quick = |w: &World, value: f64| {
        let found = w.attributes.get(&(struck, speed));
        found.is_some_and(|v| (v - value).abs() < 1e-6)
    };
    play_until(foe, seen, |w| quick(w, 0.1615));
    stand_at(foe, [stand[0], stand[1], stand[2] + 1.0]);
    play_until(foe, seen, |w| quick(w, 0.1));
    duel.finish();
}

/// Отладочная палка выбирает и меняет свойства блока, не ломая его; книга знаний открывает
/// рецепты, что в ней записаны, и тратится.
#[test]
fn debug_sticks_cycle_states_and_knowledge_books_teach() {
    let Some(mut duel) = Duel::start() else {
        return;
    };
    let Duel {
        bot,
        world,
        console,
        ..
    } = &mut duel;
    assert!(console.run("op Striker"));
    assert!(console.run("gamemode creative Striker"));
    let [x, y, z] = world.spawn.map(|v| v.floor() as i32);
    let stairs = (x + 2, y + 1, z);
    assert!(console.run(&format!(
        "setblock {} {} {} oak_stairs",
        stairs.0, stairs.1, stairs.2
    )));
    assert!(console.run("item replace entity Striker hotbar.0 with debug_stick"));
    play_until(bot, world, |w| {
        w.blocks.contains_key(&stairs) && w.inventory.get(36).is_some_and(|s| s.is_some())
    });
    let placed = world.blocks[&stairs];
    let said = |w: &World, line: &str| w.chat.iter().any(|l| l.starts_with(line));

    // левая кнопка берет первое свойство, правая листает его значения
    dig(bot, stairs, 1);
    play_until(bot, world, |w| {
        said(w, "item.minecraft.debug_stick.select(facing, north)")
    });
    click_top(bot, stairs, 2);
    play_until(bot, world, |w| {
        said(w, "item.minecraft.debug_stick.update(facing, south)") && w.blocks[&stairs] != placed
    });
    // следующее свойство: половина ступени
    dig(bot, stairs, 3);
    play_until(bot, world, |w| {
        said(w, "item.minecraft.debug_stick.select(half, bottom)")
    });
    let turned = world.blocks[&stairs];
    click_top(bot, stairs, 4);
    play_until(bot, world, |w| {
        said(w, "item.minecraft.debug_stick.update(half, top)") && w.blocks[&stairs] != turned
    });

    // книга с двумя рецептами кладется творческим щелчком
    let book = report_id("minecraft:item", "minecraft:knowledge_book");
    let recipes = report_id("minecraft:data_component_type", "minecraft:recipes");
    let names = Tag::List(
        ["minecraft:crafting_table", "minecraft:furnace"]
            .map(|n| Tag::String(n.to_string()))
            .to_vec(),
    );
    let mut list = Vec::new();
    column_nbt::write_network(&names, &mut list);
    let mut w = Writer::packet(ids::play_sb::SET_CREATIVE_MODE_SLOT);
    w.i16(36);
    w.varint(1);
    w.varint(book);
    w.varint(1);
    w.varint(0);
    w.varint(recipes);
    w.varint(list.len() as i32);
    w.bytes(&list);
    bot.send(w);
    let known = world.unlocked.len();
    let eye = [world.spawn[0], world.spawn[1] + 1.62, world.spawn[2]];
    use_at(bot, eye, [eye[0], eye[1], eye[2] + 2.0], 5);
    play_until(bot, world, |w| w.unlocked.len() > known);
    duel.finish();
}

/// Тыква на снегу и на железе оживает големом, третий череп на песке душ иссушителем.
#[test]
fn golems_and_the_wither_are_built_from_blocks() {
    let Some(mut duel) = Duel::start() else {
        return;
    };
    let Duel {
        bot,
        world,
        console,
        ..
    } = &mut duel;
    let [x, y, z] = world.spawn.map(|v| v.floor() as i32);
    let floor = y + 40;
    let stand = [
        f64::from(x) + 0.5,
        f64::from(floor + 1),
        f64::from(z) + 0.5,
    ];
    assert!(console.run(&format!(
        "fill {} {floor} {} {} {floor} {} obsidian",
        x - 6,
        z - 6,
        x + 6,
        z + 6
    )));
    assert!(console.run("gamemode creative Striker"));
    assert!(console.run(&format!(
        "tp Striker {} {} {}",
        stand[0], stand[1], stand[2]
    )));
    play_until(bot, world, |w| w.spawn == stand);
    stand_at(bot, stand);
    let set = |at: (i32, i32, i32), block: &str| {
        let line = format!("setblock {} {} {} {block}", at.0, at.1, at.2);
        assert!(console.run(&line), "{line}");
    };
    let alive = |w: &World, name: &str| {
        let kind = report_id("minecraft:entity_type", name);
        let found = w.kinds.iter().find(|&(_, &k)| k == kind);
        found.map(|(&id, _)| id)
    };

    // снежный голем: два снега и тыква; фигура разбирается, а под ним остается снежный след
    let feet = (x + 3, floor + 1, z);
    set(feet, "snow_block");
    set((feet.0, floor + 2, z), "snow_block");
    play_until(bot, world, |w| w.blocks.contains_key(&(x + 3, floor + 2, z)));
    let solid = world.blocks[&feet];
    set((feet.0, floor + 3, z), "carved_pumpkin");
    play_until(bot, world, |w| {
        alive(w, "minecraft:snow_golem").is_some()
            && w.blocks[&(x + 3, floor + 2, z)] == 0
            && w.blocks[&(x + 3, floor + 3, z)] == 0
    });
    play_until(bot, world, |w| w.blocks[&feet] != solid && w.blocks[&feet] != 0);

    // железный голем: буквой Т из железа; построенный игроком помечен этим
    set((x - 3, floor + 1, z), "iron_block");
    for side in [-1, 0, 1] {
        set((x - 3, floor + 2, z + side), "iron_block");
    }
    set((x - 3, floor + 3, z), "carved_pumpkin");
    play_until(bot, world, |w| {
        alive(w, "minecraft:iron_golem").is_some_and(|id| w.data.get(&(id, 16)) == Some(&1))
    });

    // иссушитель: два черепа командой ничего не будят, третий ставит игрок
    let base = z + 4;
    set((x, floor + 1, base), "soul_sand");
    for side in [-1, 0, 1] {
        set((x + side, floor + 2, base), "soul_sand");
    }
    set((x - 1, floor + 3, base), "wither_skeleton_skull");
    set((x + 1, floor + 3, base), "wither_skeleton_skull");
    play_until(bot, world, |w| w.blocks.contains_key(&(x + 1, floor + 3, base)));
    assert!(alive(world, "minecraft:wither").is_none());
    hold(bot, report_id("minecraft:item", "minecraft:wither_skeleton_skull"));
    click_top(bot, (x, floor + 2, base), 1);
    play_until(bot, world, |w| {
        alive(w, "minecraft:wither").is_some() && w.bosses.values().any(|&p| p > 0.05)
    });
    let wither = alive(world, "minecraft:wither").unwrap();
    assert!(world.data.contains_key(&(wither, 19)), "{:?}", world.data);
    // набор сил кончается взрывом, после него иссушитель стреляет черепами по големам
    play_until(bot, world, |w| w.blasts.iter().any(|b| b.0 == 7.0));
    play_until(bot, world, |w| alive(w, "minecraft:wither_skull").is_some());
    let star = report_id("minecraft:item", "minecraft:nether_star");
    assert!(console.run("kill @e[type=wither]"));
    play_until(bot, world, |w| {
        w.bosses.is_empty() && w.items.values().any(|&i| i == (star, 1))
    });
    duel.finish();
}

/// Достижения за дела: заряд якоря, топор по горящей лампе, голем и взгляд в трубу.
#[test]
fn deeds_grant_advancements() {
    let Some(mut duel) = Duel::start() else {
        return;
    };
    let at = arena(&mut duel);
    let Duel {
        bot,
        world,
        console,
        ..
    } = &mut duel;
    assert!(console.run("gamemode creative Striker"));
    let [x, y, z] = at.map(|v| v.floor() as i32);
    let granted = |bot: &mut Bot, world: &mut World, title: &str| {
        let line = answer(bot, world, "chat.type.advancement.");
        assert!(line.contains(title), "{title}: {line}");
    };
    let item = |name: &str| report_id("minecraft:item", &format!("minecraft:{name}"));
    let anchor = format!("setblock {} {y} {z} respawn_anchor[charges=3]", x + 2);
    assert!(console.run(&anchor));
    hold(bot, item("glowstone"));
    click_top(bot, (x + 2, y, z), 1);
    granted(bot, world, "advancements.nether.charge_respawn_anchor.title");

    // топор засчитывает лампу, какой она была до удара
    let bulb = "exposed_copper_bulb[lit=true]";
    assert!(console.run(&format!("setblock {} {y} {z} {bulb}", x - 2)));
    hold(bot, item("iron_axe"));
    click_top(bot, (x - 2, y, z), 2);
    granted(bot, world, "advancements.adventure.lighten_up.title");

    for (dx, dy) in [(0, 0), (0, 1), (-1, 1), (1, 1)] {
        let line = format!("setblock {} {} {} iron_block", x + dx, y + dy, z + 4);
        assert!(console.run(&line));
    }
    assert!(console.run(&format!("setblock {x} {} {} carved_pumpkin", y + 2, z + 4)));
    granted(bot, world, "advancements.adventure.summon_iron_golem.title");
    assert!(console.run("kill @e[type=iron_golem]"));

    // взгляд на восток, гаст там же
    let ghast = format!("summon ghast {} {} {}", at[0] + 12.0, at[1], at[2]);
    assert!(console.run(&ghast));
    spot(bot, world, "minecraft:ghast");
    hold(bot, item("spyglass"));
    let eye = [at[0], at[1] + 1.62, at[2]];
    use_at(bot, eye, [at[0] + 12.0, at[1] + 2.0, at[2]], 3);
    granted(bot, world, "advancements.adventure.spyglass_at_ghast.title");
    duel.finish();
}

/// Хранилище загорается при игроке, берет ключ и выдает награду один раз.
#[test]
fn vaults_reward_each_player_once() {
    let Some(mut duel) = Duel::start() else {
        return;
    };
    let at = arena(&mut duel);
    let Duel {
        bot,
        world,
        console,
        ..
    } = &mut duel;
    let [x, y, z] = at.map(|v| v.floor() as i32);
    let vault = (x + 2, y, z);
    assert!(console.run(&format!("setblock {} {y} {z} vault", vault.0)));
    play_until(bot, world, |w| w.blocks.contains_key(&vault));
    let dormant = world.blocks[&vault];
    play_until(bot, world, |w| w.blocks[&vault] != dormant);
    let open = world.blocks[&vault];
    // в выживании предмет дает только сервер
    assert!(console.run("give Striker trial_key"));
    let key = report_id("minecraft:item", "minecraft:trial_key");
    play_until(bot, world, |w| w.inventory.get(36) == Some(&Some((key, 1))));
    click_top(bot, vault, 1);
    let line = answer(bot, world, "chat.type.advancement.");
    assert!(
        line.contains("advancements.adventure.under_lock_and_key.title"),
        "{line}"
    );
    appeared(bot, world, "item");
    // получивший награду не в счет, и без других игроков хранилище гаснет
    play_until(bot, world, |w| w.blocks[&vault] == dormant);
    assert_ne!(open, dormant);
    duel.finish();
}

/// Спавнер испытаний выпускает существ, а после их гибели выдает награду.
#[test]
fn trial_spawners_reward_the_victors() {
    let Some(mut duel) = Duel::start() else {
        return;
    };
    let at = arena(&mut duel);
    let Duel {
        bot,
        world,
        console,
        ..
    } = &mut duel;
    let [x, y, z] = at.map(|v| v.floor() as i32);
    assert!(console.run("gamerule spawn_mobs true"));
    assert!(console.run("difficulty normal"));
    // иначе наградой сошла бы гнилая плоть
    assert!(console.run("gamerule mob_drops false"));
    assert!(console.run("effect give Striker resistance infinite 4"));
    let cage = (x + 5, y, z);
    assert!(console.run(&format!("setblock {} {y} {z} trial_spawner", cage.0)));
    play_until(bot, world, |w| w.blocks.contains_key(&cage));
    let empty = world.blocks[&cage];
    let config = "minecraft:trial_chamber/melee/zombie/normal";
    assert!(console.run(&format!(
        "data merge block {} {y} {z} {{normal_config:\"{config}\"}}",
        cage.0
    )));
    // ждет игрока, увидел его и выпускает зомби
    play_until(bot, world, |w| w.blocks[&cage] != empty);
    let zombie = report_id("minecraft:entity_type", "minecraft:zombie");
    let item = report_id("minecraft:entity_type", "minecraft:item");
    let until = Instant::now() + Duration::from_secs(50);
    while !world.kinds.values().any(|&k| k == item) {
        assert!(Instant::now() < until, "награды нет");
        play_until(bot, world, |w| {
            w.kinds.values().any(|&k| k == zombie || k == item)
        });
        world.kinds.retain(|_, k| *k != zombie);
        console.run("kill @e[type=zombie]");
    }
    duel.finish();
}

/// Зомби в воде становится утопленником, паук травит, козы дают козленка, снежного голема
/// стригут, железного чинят, а из зараженного камня лезет чешуйница.
#[test]
fn nature_takes_its_course() {
    let Some(mut duel) = Duel::start() else {
        return;
    };
    let at = arena(&mut duel);
    let Duel {
        bot,
        world,
        console,
        ..
    } = &mut duel;
    let [x, y, z] = at.map(|v| v.floor() as i32);
    assert!(console.run("difficulty hard"));
    assert!(console.run("gamerule mob_drops false"));
    assert!(console.run("effect give Striker resistance infinite 4"));
    let summon = |name: &str, dx: f64, nbt: &str| {
        let line = format!("summon {name} {} {} {} {nbt}", at[0] + dx, at[1], at[2]);
        assert!(console.run(line.trim_end()));
    };

    summon("zombie", 4.0, "{DrownedConversionTime:20}");
    spot(bot, world, "minecraft:drowned");
    assert!(console.run("kill @e[type=drowned]"));

    // паук нападает только в темноте
    assert!(console.run("time set midnight"));
    summon("cave_spider", 2.0, "");
    let poison = report_id("minecraft:mob_effect", "minecraft:poison");
    play_until(bot, world, |w| w.effects.keys().any(|k| k.1 == poison));
    assert!(console.run("kill @e[type=cave_spider]"));
    assert!(console.run("effect clear Striker minecraft:poison"));
    assert!(console.run("time set day"));

    assert!(console.run("give Striker wheat 2"));
    play_until(bot, world, |w| holds(w, 36, "wheat", 2));
    summon("goat", 2.0, "");
    let first = spot(bot, world, "minecraft:goat");
    summon("goat", 2.5, "");
    let kind = report_id("minecraft:entity_type", "minecraft:goat");
    let goats = |w: &World| {
        let seen = w.kinds.iter().filter(|(_, k)| **k == kind);
        seen.map(|(&id, _)| id).collect::<Vec<i32>>()
    };
    play_until(bot, world, |w| goats(w).len() == 2);
    let second = goats(world).into_iter().find(|&id| id != first).unwrap();
    interact(bot, first);
    interact(bot, second);
    play_until(bot, world, |w| goats(w).len() == 3);
    assert!(console.run("kill @e[type=goat]"));

    assert!(console.run("clear Striker"));
    assert!(console.run("give Striker shears"));
    play_until(bot, world, |w| holds(w, 36, "shears", 1));
    summon("snow_golem", 2.0, "");
    let snowman = spot(bot, world, "minecraft:snow_golem");
    interact(bot, snowman);
    appeared(bot, world, "item");

    assert!(console.run("clear Striker"));
    assert!(console.run("give Striker iron_ingot"));
    play_until(bot, world, |w| holds(w, 36, "iron_ingot", 1));
    summon("iron_golem", 3.0, "{PlayerCreated:1b}");
    let golem = spot(bot, world, "minecraft:iron_golem");
    assert!(console.run("damage @e[type=iron_golem,limit=1] 50"));
    interact(bot, golem);
    play_until(bot, world, |w| w.inventory.get(36) == Some(&None));

    assert!(console.run("effect give Striker haste infinite 255"));
    let stone = (x + 1, y, z);
    assert!(console.run(&format!("setblock {} {y} {z} infested_stone", stone.0)));
    play_until(bot, world, |w| w.blocks.contains_key(&stone));
    mine(bot, 0, stone, 11);
    spot(bot, world, "minecraft:silverfish");
    duel.finish();
}

/// Треска плавает, уходит в ведро и выливается обратно; кальмар тоже живет в воде.
#[test]
fn fish_swim_and_ride_in_buckets() {
    let Some(mut duel) = Duel::start() else {
        return;
    };
    let at = arena(&mut duel);
    let Duel {
        bot,
        world,
        console,
        ..
    } = &mut duel;
    let [x, y, z] = at.map(|v| v.floor() as i32);
    // бассейн по колено в двух блоках перед игроком
    let fill = |a: [i32; 3], b: [i32; 3], with: &str| {
        let line = format!(
            "fill {} {} {} {} {} {} {with}",
            a[0], a[1], a[2], b[0], b[1], b[2]
        );
        assert!(console.run(&line));
    };
    fill([x + 1, y, z - 3], [x + 6, y + 1, z + 3], "stone");
    fill([x + 2, y, z - 2], [x + 5, y + 1, z + 2], "water");
    let start = [f64::from(x) + 3.5, f64::from(y) + 0.5, f64::from(z) + 0.5];
    let line = format!("summon cod {} {} {}", start[0], start[1], start[2]);
    assert!(console.run(&line));
    let cod = spot(bot, world, "minecraft:cod");
    play_until(bot, world, |w| {
        w.entities.get(&cod).is_some_and(|p| {
            (p[0] - start[0]).hypot(p[2] - start[2]) > 0.3
        })
    });
    assert!(console.run("give Striker water_bucket"));
    play_until(bot, world, |w| holds(w, 36, "water_bucket", 1));
    interact(bot, cod);
    play_until(bot, world, |w| holds(w, 36, "cod_bucket", 1));
    let kind = report_id("minecraft:entity_type", "minecraft:cod");
    world.kinds.retain(|_, k| *k != kind);
    // выливает на бортик у ног
    let eye = [at[0], at[1] + 1.62, at[2]];
    let rim = [f64::from(x) + 1.5, f64::from(y) + 2.0, f64::from(z) + 0.5];
    use_at(bot, eye, rim, 5);
    spot(bot, world, "minecraft:cod");
    play_until(bot, world, |w| holds(w, 36, "bucket", 1));
    let line = format!("summon squid {} {} {}", start[0], start[1], start[2]);
    assert!(console.run(&line));
    spot(bot, world, "minecraft:squid");
    duel.finish();
}

/// Фантом пикирует, пуля шалкера поднимает в воздух, страж жжет лучом, бриз бьет порывом.
#[test]
fn distant_foes_reach_the_player() {
    let Some(mut duel) = Duel::start() else {
        return;
    };
    let at = arena(&mut duel);
    let Duel {
        bot,
        world,
        console,
        ..
    } = &mut duel;
    assert!(console.run("difficulty normal"));
    assert!(console.run("time set midnight"));
    assert!(console.run("gamerule mob_drops false"));
    let summon = |name: &str, dx: f64, dy: f64| {
        let line = format!("summon {name} {} {} {}", at[0] + dx, at[1] + dy, at[2]);
        assert!(console.run(&line));
    };
    let heal = |bot: &mut Bot, world: &mut World| {
        assert!(console.run("kill @e[type=!player]"));
        assert!(console.run("effect clear Striker"));
        assert!(console.run("effect give Striker instant_health 1 4"));
        move_to(bot, at);
        play_until(bot, world, |w| w.health >= 20.0);
    };

    summon("phantom", 4.0, 8.0);
    play_until(bot, world, |w| w.health < 20.0);
    heal(bot, world);

    summon("shulker", 6.0, 0.0);
    let levitation = report_id("minecraft:mob_effect", "minecraft:levitation");
    play_until(bot, world, |w| w.effects.keys().any(|k| k.1 == levitation));
    heal(bot, world);

    summon("guardian", 6.0, 0.0);
    play_until(bot, world, |w| w.health < 20.0);
    heal(bot, world);

    summon("breeze", 7.0, 0.0);
    play_until(bot, world, |w| w.health < 20.0);
    duel.finish();
}

/// Свинью седлают и ведут морковкой на удочке, лошадь садят под себя и приручают.
#[test]
fn saddled_animals_carry_the_player() {
    let Some(mut duel) = Duel::start() else {
        return;
    };
    let at = arena(&mut duel);
    let Duel {
        bot,
        world,
        console,
        ..
    } = &mut duel;
    let input = |bot: &mut Bot, keys: u8| {
        let mut w = Writer::packet(ids::play_sb::PLAYER_INPUT);
        w.u8(keys);
        bot.send(w);
    };
    let summon = |name: &str, dx: f64, nbt: &str| {
        let line = format!("summon {name} {} {} {} {nbt}", at[0] + dx, at[1], at[2]);
        assert!(console.run(line.trim_end()));
    };
    assert!(console.run("give Striker saddle"));
    play_until(bot, world, |w| holds(w, 36, "saddle", 1));
    summon("pig", 2.0, "{NoAI:1b}");
    let pig = spot(bot, world, "minecraft:pig");
    interact(bot, pig);
    play_until(bot, world, |w| {
        w.gear.get(&(pig, 7)).is_some_and(Option::is_some)
    });
    interact(bot, pig);
    play_until(bot, world, |w| {
        w.passengers.get(&pig).is_some_and(|p| p.len() == 1)
    });
    assert!(console.run("give Striker carrot_on_a_stick"));
    play_until(bot, world, |w| holds(w, 36, "carrot_on_a_stick", 1));
    let ahead = [at[0] + 3.0, at[1], at[2]];
    let mut w = Writer::packet(ids::play_sb::MOVE_VEHICLE);
    for v in ahead {
        w.f64(v);
    }
    w.f32(0.0);
    w.f32(0.0);
    w.bool(true);
    bot.send(w);
    input(bot, 32);
    play_until(bot, world, |w| {
        w.passengers.get(&pig).is_some_and(Vec::is_empty)
    });
    input(bot, 0);
    // свинья там, куда ее привели
    assert!(console.run("op Striker"));
    answer(bot, world, "chat.type.admin");
    let there = format!(
        "entity @e[type=pig,x={},y={},z={},distance=..0.5]",
        ahead[0], ahead[1], ahead[2]
    );
    comes_true(bot, world, &there);
    assert!(console.run("kill @e[type=pig]"));

    assert!(console.run("clear Striker"));
    move_to(bot, at);
    summon("horse", 2.0, "{Temper:100,NoAI:1b}");
    let horse = spot(bot, world, "minecraft:horse");
    interact(bot, horse);
    // смирившись, показывает сердечки
    play_until(bot, world, |w| w.statuses.contains(&(horse, 7)));
    input(bot, 32);
    play_until(bot, world, |w| {
        w.passengers.get(&horse).is_some_and(Vec::is_empty)
    });
    duel.finish();
}

/// Пиглин меняется на слиток и не трогает одетого в золото, а в обычном мире зомбируется.
#[test]
fn piglins_barter_and_turn_in_the_overworld() {
    let Some(mut duel) = Duel::start() else {
        return;
    };
    let at = arena(&mut duel);
    let Duel {
        bot,
        world,
        console,
        ..
    } = &mut duel;
    assert!(console.run("difficulty normal"));
    assert!(console.run("item replace entity Striker armor.head with golden_helmet"));
    assert!(console.run("give Striker gold_ingot"));
    play_until(bot, world, |w| holds(w, 36, "gold_ingot", 1));
    let line = format!("summon piglin {} {} {}", at[0] + 3.0, at[1], at[2]);
    assert!(console.run(&line));
    let piglin = spot(bot, world, "minecraft:piglin");
    interact(bot, piglin);
    play_until(bot, world, |w| w.inventory.get(36) == Some(&None));
    appeared(bot, world, "item");
    assert!(world.health >= 20.0);
    spot(bot, world, "minecraft:zombified_piglin");
    // признак детеныша у пиглина лежит в своем поле: его разбирает проверка пакетов
    let line = format!(
        "summon piglin {} {} {} {{IsBaby:1b}}",
        at[0] - 3.0,
        at[1],
        at[2]
    );
    assert!(console.run(&line));
    spot(bot, world, "minecraft:piglin");
    duel.finish();
}

/// Два накормленных жителя при свободной кровати заводят младенца.
#[test]
fn fed_villagers_have_a_child() {
    let Some(mut duel) = Duel::start() else {
        return;
    };
    let at = arena(&mut duel);
    let Duel {
        bot,
        world,
        console,
        ..
    } = &mut duel;
    let [x, y, z] = at.map(|v| v.floor() as i32);
    for dz in [-3, 0, 3] {
        assert!(console.run(&format!(
            "setblock {} {y} {} red_bed[facing=east,part=head]",
            x + 6,
            z + dz
        )));
    }
    assert!(console.run("time set noon"));
    let villager = report_id("minecraft:entity_type", "minecraft:villager");
    let line = format!("summon villager {} {} {} {{FoodLevel:12b}}", at[0] + 3.0, at[1], at[2]);
    assert!(console.run(&line));
    assert!(console.run(&line));
    let crowd = |w: &World| w.kinds.values().filter(|&&k| k == villager).count();
    play_until(bot, world, |w| crowd(w) == 3);
    duel.finish();
}

/// Бродячий торговец показывает покупки, редкости и обычный товар.
#[test]
fn wandering_trader_offers_his_wares() {
    let Some(mut duel) = Duel::start() else {
        return;
    };
    let at = arena(&mut duel);
    let Duel {
        bot,
        world,
        console,
        ..
    } = &mut duel;
    let line = format!("summon wandering_trader {} {} {}", at[0] + 2.0, at[1], at[2]);
    assert!(console.run(&line));
    let trader = spot(bot, world, "minecraft:wandering_trader");
    interact(bot, trader);
    play_until(bot, world, |w| w.offers.len() >= 7);
    duel.finish();
}

/// Мир одного биома: кругом равнины, а вид мира переживает перезапуск с другой настройкой.
#[test]
fn single_biome_worlds_remember_their_kind() {
    let data_dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../reference/vanilla-data");
    if !std::path::Path::new(data_dir).join("data").is_dir() {
        eprintln!("reference/vanilla-data не найден, тест пропущен");
        return;
    }
    let dir = std::env::temp_dir().join(format!("column-kind-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    for kind in [
        column_worldgen::dimension::WorldType::SingleBiome("plains"),
        column_worldgen::dimension::WorldType::Normal,
    ] {
        let server = Server::bind(Config {
            address: "127.0.0.1:0".into(),
            data_dir: data_dir.into(),
            seed: Some(7),
            view_distance: VIEW,
            world_type: kind,
            world_dir: Some(dir.clone()),
            ..Config::default()
        })
        .unwrap();
        let address = server.address();
        let console = server.console();
        let running = std::thread::spawn(move || server.run());
        let mut bot = Bot::join(address, "Mapper");
        bot.expect(ids::play_cb::LOGIN);
        let mut world = new_world();
        play_until(&mut bot, &mut world, |w| !w.loaded.is_empty());
        assert!(console.run("op Mapper"));
        answer(&mut bot, &mut world, "chat.type.admin");
        // биом далеко от начала координат тоже равнины
        assert!(console.run("forceload add 4000 4000"));
        assert!(console.run("forceload add -9000 700"));
        comes_true(&mut bot, &mut world, "biome 4000 70 4000 minecraft:plains");
        comes_true(&mut bot, &mut world, "biome -9000 70 700 minecraft:plains");
        assert!(console.run("stop"));
        running.join().unwrap().unwrap();
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// Дурное знамение у жителя становится предзнаменованием, а оно набегом с полосой и волной.
#[test]
fn bad_omen_in_a_village_calls_a_raid() {
    let Some(mut duel) = Duel::start() else {
        return;
    };
    let at = arena(&mut duel);
    let Duel {
        bot,
        world,
        console,
        ..
    } = &mut duel;
    let omen = report_id("minecraft:mob_effect", "minecraft:raid_omen");
    assert!(console.run("difficulty normal"));
    let line = format!("summon villager {} {} {} {{NoAI:1b}}", at[0] + 5.0, at[1], at[2]);
    assert!(console.run(&line));
    spot(bot, world, "minecraft:villager");
    assert!(console.run("effect give Striker bad_omen 100"));
    play_until(bot, world, |w| w.effects.keys().any(|k| k.1 == omen));
    // не ждать все 30 секунд
    assert!(console.run("effect clear Striker"));
    assert!(console.run("effect give Striker raid_omen 1"));
    play_until(bot, world, |w| !w.bosses.is_empty());
    assert!(console.run("effect give Striker resistance 100 4"));
    // волна встает поодаль, за прорисовкой
    assert!(console.run("op Striker"));
    answer(bot, world, "chat.type.admin");
    comes_true(bot, world, "entity @e[type=pillager]");
    duel.finish();
}

/// Слабому зомби-жителю дают золотое яблоко, а долечившийся становится жителем.
#[test]
fn zombie_villagers_can_be_cured() {
    let Some(mut duel) = Duel::start() else {
        return;
    };
    let at = arena(&mut duel);
    let Duel {
        bot,
        world,
        console,
        ..
    } = &mut duel;
    assert!(console.run("difficulty normal"));
    assert!(console.run("effect give Striker resistance 100 4"));
    let weak = "active_effects:[{id:\"minecraft:weakness\",duration:2000}]";
    let line = format!(
        "summon zombie_villager {} {} {} {{NoAI:1b,{weak}}}",
        at[0] + 2.0,
        at[1],
        at[2]
    );
    assert!(console.run(&line));
    let sick = spot(bot, world, "minecraft:zombie_villager");
    assert!(console.run("give Striker golden_apple"));
    play_until(bot, world, |w| holds(w, 36, "golden_apple", 1));
    interact(bot, sick);
    play_until(bot, world, |w| w.inventory.get(36) == Some(&None));
    // почти долеченный: ждать пять минут незачем
    assert!(console.run("kill @e[type=zombie_villager]"));
    let line = format!(
        "summon zombie_villager {} {} {} {{NoAI:1b,ConversionTime:40}}",
        at[0] + 2.0,
        at[1],
        at[2]
    );
    assert!(console.run(&line));
    spot(bot, world, "minecraft:villager");
    duel.finish();
}

/// Команды и ответы по RCON, статус по query.
#[test]
fn rcon_and_query_answer_like_vanilla() {
    use std::io::{Read, Write};
    use std::net::{TcpStream, UdpSocket};

    let data_dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../reference/vanilla-data");
    if !std::path::Path::new(data_dir).join("data").is_dir() {
        eprintln!("reference/vanilla-data не найден, тест пропущен");
        return;
    }
    let free = || {
        let socket = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        socket.local_addr().unwrap().port()
    };
    let (rcon, query) = (free(), free());
    let server = Server::bind(Config {
        address: "127.0.0.1:0".into(),
        data_dir: data_dir.into(),
        seed: Some(12345),
        view_distance: VIEW,
        simulation_distance: 2,
        motd: "Тихий дом".into(),
        rcon: Some((rcon, "пароль".into())),
        query: Some(query),
        ..Config::default()
    })
    .unwrap();
    let console = server.console();
    let running = std::thread::spawn(move || server.run());

    let talk = |stream: &mut TcpStream, id: i32, kind: i32, body: &str| {
        let mut out = (body.len() as i32 + 10).to_le_bytes().to_vec();
        out.extend(id.to_le_bytes());
        out.extend(kind.to_le_bytes());
        out.extend(body.as_bytes());
        out.extend([0, 0]);
        stream.write_all(&out).unwrap();
        let mut answer = [0u8; 1500];
        let read = stream.read(&mut answer).unwrap();
        let id = i32::from_le_bytes(answer[4..8].try_into().unwrap());
        let text = String::from_utf8(answer[12..read - 2].to_vec()).unwrap();
        (id, text)
    };
    let mut stream = TcpStream::connect(("127.0.0.1", rcon)).unwrap();
    assert_eq!(talk(&mut stream, 7, 3, "не тот").0, -1);
    assert_eq!(talk(&mut stream, 8, 2, "seed").0, -1);
    assert_eq!(talk(&mut stream, 9, 3, "пароль").0, 9);
    let (id, text) = talk(&mut stream, 10, 2, "seed");
    assert_eq!(id, 10);
    assert!(text.contains("12345"), "{text}");

    let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
    socket.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    socket.connect(("127.0.0.1", query)).unwrap();
    let mut answer = [0u8; 1500];
    socket.send(&[0xfe, 0xfd, 9, 1, 2, 3, 4]).unwrap();
    let read = socket.recv(&mut answer).unwrap();
    assert_eq!(answer[..5], [9, 1, 2, 3, 4]);
    let challenge: i32 = std::str::from_utf8(&answer[5..read - 1])
        .unwrap()
        .parse()
        .unwrap();
    let mut ask = vec![0xfe, 0xfd, 0, 1, 2, 3, 4];
    ask.extend(challenge.to_be_bytes());
    socket.send(&ask).unwrap();
    let read = socket.recv(&mut answer).unwrap();
    let fields: Vec<_> = answer[5..read].split(|&b| b == 0).collect();
    assert_eq!(fields[0], "Тихий дом".as_bytes());
    assert_eq!(fields[1], b"SMP");
    assert_eq!(fields[3], b"0");

    assert!(console.run("stop"));
    running.join().unwrap().unwrap();
}

/// Котел тушит горящего, эндермит недолговечен, чешуйница будит соседей из камня.
#[test]
fn cauldrons_endermites_and_silverfish() {
    let Some(mut duel) = Duel::start() else {
        return;
    };
    let at = arena(&mut duel);
    let Duel {
        bot,
        world,
        console,
        ..
    } = &mut duel;
    let [x, y, z] = at.map(|v| v.floor() as i32);
    let run = |line: String| assert!(console.run(&line));
    run("time set midnight".into());
    run("op Striker".into());
    answer(bot, world, "chat.type.admin");

    run(format!("setblock {} {y} {z} water_cauldron[level=3]", x + 3));
    // середина клетки берется из `at`: у отрицательных координат "z.5" это другая клетка
    let cz = at[2];
    run(format!("summon zombie {}.5 {y} {cz} {{NoAI:1b,Fire:200s}}", x + 3));
    let lowered = format!("block {} {y} {z} water_cauldron[level=2]", x + 3);
    comes_true(bot, world, &lowered);

    run(format!(
        "summon endermite {}.5 {y} {cz} {{NoAI:1b,Lifetime:2390}}",
        x - 3
    ));
    comes_true(bot, world, "entity @e[type=zombie]");
    for _ in 0..100 {
        world.chat.clear();
        command(bot, "execute unless entity @e[type=endermite]");
        play_until(bot, world, |w| !w.chat.is_empty());
        if world.chat[0].starts_with("commands.execute.conditional.pass") {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(world.chat[0].starts_with("commands.execute.conditional.pass"));

    // иначе чешуйница может сама уйти в каменный пол еще до удара
    let [west, east, north, south, floor] = [x - 6, x + 6, z - 6, z + 6, y - 1];
    run(format!(
        "fill {west} {floor} {north} {east} {floor} {south} obsidian"
    ));
    let stone = format!("{x} {y} {}", z + 4);
    run(format!("setblock {stone} infested_stone"));
    run(format!("summon silverfish {} {y} {cz}", at[0]));
    comes_true(bot, world, "entity @e[type=silverfish]");
    run("damage @e[type=silverfish,limit=1] 1 minecraft:magic".into());
    comes_true(bot, world, &format!("block {stone} air"));
    duel.finish();
}

/// Вещи и мобы уходят в Нижний мир через портал.
#[test]
fn items_and_mobs_cross_nether_portals() {
    let Some(mut duel) = Duel::start() else {
        return;
    };
    let at = arena(&mut duel);
    let Duel {
        bot,
        world,
        console,
        ..
    } = &mut duel;
    let [x, y, z] = at.map(|v| v.floor() as i32);
    let run = |line: String| assert!(console.run(&line));
    run("op Striker".into());
    answer(bot, world, "chat.type.admin");
    let px = x + 4;
    run(format!("fill {} {} {z} {} {} {z} obsidian", px, y - 1, px + 3, y + 3));
    run(format!(
        "fill {} {y} {z} {} {} {z} nether_portal[axis=x]",
        px + 1,
        px + 2,
        y + 2
    ));
    let inside = format!("{}.5 {y} {}", px + 1, at[2]);
    run(format!("summon item {inside} {{Item:{{id:\"minecraft:diamond\",count:1}}}}"));
    run(format!("summon pig {inside} {{NoAI:1b}}"));
    let there = "minecraft:the_nether run execute if entity @e[type=pig,distance=0..]";
    let mut crossed = false;
    for _ in 0..300 {
        world.chat.clear();
        command(bot, &format!("execute in {there}"));
        play_until(bot, world, |w| !w.chat.is_empty());
        if world.chat[0].starts_with("commands.execute.conditional.pass") {
            crossed = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(crossed, "свинья не дошла: {:?}", world.chat);
    // вещь команды не видят: игрок переносится к свинье и подбирает ее у выхода
    assert!(console.run("clear Striker"));
    let follow = "run tp Striker @e[type=pig,limit=1,distance=0..]";
    command(bot, &format!("execute in minecraft:the_nether {follow}"));
    play_until(bot, world, |w| holds(w, 36, "diamond", 1));
    duel.finish();
}

/// Овцу красят, с грибной коровы берут суп и стригут, броненосца чистят кистью.
#[test]
fn dyes_bowls_shears_and_brushes_work_on_mobs() {
    let Some(mut duel) = Duel::start() else {
        return;
    };
    let at = arena(&mut duel);
    let Duel {
        bot,
        world,
        console,
        ..
    } = &mut duel;
    let use_on = |bot: &mut Bot, world: &mut World, item: &str, kind: &str| {
        assert!(console.run("kill @e[type=!player]"));
        assert!(console.run("clear Striker"));
        let line = format!(
            "summon {kind} {} {} {} {{NoAI:1b}}",
            at[0] + 2.0,
            at[1],
            at[2]
        );
        assert!(console.run(&line));
        let id = spot(bot, world, &format!("minecraft:{kind}"));
        assert!(console.run(&format!("give Striker {item}")));
        play_until(bot, world, |w| holds(w, 36, item, 1));
        interact(bot, id);
        id
    };
    use_on(bot, world, "red_dye", "sheep");
    play_until(bot, world, |w| w.inventory.get(36) == Some(&None));
    let cow = use_on(bot, world, "bowl", "mooshroom");
    play_until(bot, world, |w| holds(w, 36, "mushroom_stew", 1));
    assert!(console.run("clear Striker"));
    assert!(console.run("give Striker shears"));
    play_until(bot, world, |w| holds(w, 36, "shears", 1));
    interact(bot, cow);
    spot(bot, world, "minecraft:cow");
    use_on(bot, world, "brush", "armadillo");
    appeared(bot, world, "item");
    duel.finish();
}

/// Болотника стригут на два гриба, стоящий страж колет ударившего рукой.
#[test]
fn bogged_are_sheared_and_guardians_have_thorns() {
    let Some(mut duel) = Duel::start() else {
        return;
    };
    let at = arena(&mut duel);
    let Duel {
        bot,
        world,
        console,
        ..
    } = &mut duel;
    assert!(console.run("kill @e[type=!player]"));
    let beside = format!("{} {} {}", at[0] + 2.0, at[1], at[2]);
    assert!(console.run(&format!("summon bogged {beside} {{NoAI:1b}}")));
    let bogged = spot(bot, world, "minecraft:bogged");
    assert!(console.run("clear Striker"));
    assert!(console.run("give Striker shears"));
    play_until(bot, world, |w| holds(w, 36, "shears", 1));
    interact(bot, bogged);
    appeared(bot, world, "item");
    assert!(console.run("kill @e[type=!player]"));
    assert!(console.run(&format!("summon guardian {beside} {{NoAI:1b}}")));
    let guardian = spot(bot, world, "minecraft:guardian");
    let full = world.health;
    hit(bot, guardian);
    play_until(bot, world, |w| w.health < full);
    duel.finish();
}

/// Прирученные лошадь и осел, накормленные золотом, приносят мула.
#[test]
fn a_horse_and_a_donkey_breed_a_mule() {
    let Some(mut duel) = Duel::start() else {
        return;
    };
    let at = arena(&mut duel);
    let Duel {
        bot,
        world,
        console,
        ..
    } = &mut duel;
    assert!(console.run("kill @e[type=!player]"));
    let beside = format!("{} {} {}", at[0] + 2.0, at[1], at[2]);
    let mut pair = Vec::new();
    for kind in ["horse", "donkey"] {
        assert!(console.run(&format!("summon {kind} {beside} {{Tame:1b}}")));
        pair.push(spot(bot, world, &format!("minecraft:{kind}")));
    }
    assert!(console.run("clear Striker"));
    assert!(console.run("give Striker golden_carrot 2"));
    play_until(bot, world, |w| holds(w, 36, "golden_carrot", 2));
    for id in pair {
        interact(bot, id);
    }
    spot(bot, world, "minecraft:mule");
    duel.finish();
}

/// `tellraw` подставляет счет в компонент `score`.
#[test]
fn tellraw_shows_scores() {
    let Some(mut duel) = Duel::start() else {
        return;
    };
    let Duel {
        bot,
        world,
        console,
        ..
    } = &mut duel;
    assert!(console.run("scoreboard objectives add coins dummy"));
    assert!(console.run("scoreboard players set Striker coins 741"));
    let score = r#"{score:{name:"*",objective:"coins"}}"#;
    assert!(console.run(&format!("tellraw Striker [\"coins: \",{score}]")));
    play_until(bot, world, |w| {
        w.chat.iter().any(|line| line.contains("741"))
    });
    duel.finish();
}

/// Убитый капитан дозора оставляет зловещую бутыль.
#[test]
fn a_patrol_captain_leaves_an_ominous_bottle() {
    let Some(mut duel) = Duel::start() else {
        return;
    };
    let at = arena(&mut duel);
    let Duel {
        bot,
        world,
        console,
        ..
    } = &mut duel;
    assert!(console.run("kill @e[type=!player]"));
    let beside = format!("{} {} {}", at[0] + 4.0, at[1], at[2]);
    assert!(console.run(&format!("summon pillager {beside} {{PatrolLeader:1b,NoAI:1b}}")));
    spot(bot, world, "minecraft:pillager");
    assert!(console.run("clear Striker"));
    assert!(console.run("kill @e[type=pillager]"));
    assert!(console.run(&format!("tp Striker {beside}")));
    play_until(bot, world, |w| holds(w, 36, "ominous_bottle", 1));
    duel.finish();
}

/// Защита точки появления: пока есть операторы, прочие не ломают блоки у спавна.
#[test]
fn spawn_protection_stops_ordinary_players() {
    let Some(mut duel) = Duel::guarded() else {
        return;
    };
    let at = arena(&mut duel);
    let Duel {
        bot,
        world,
        console,
        ..
    } = &mut duel;
    let [x, y, z] = at.map(|v| v.floor() as i32);
    let spot = format!("{} {y} {z}", x + 2);
    assert!(console.run("op Victim"));
    assert!(console.run("gamemode creative Striker"));
    assert!(console.run(&format!("setblock {spot} stone")));
    answer(bot, world, "gameMode.changed");
    dig(bot, (x + 2, y, z), 1);
    // ответ на `list` приходит после того, как удар по блоку разобран
    command(bot, "list");
    answer(bot, world, "commands.list");
    assert!(console.run("op Striker"));
    answer(bot, world, "chat.type.admin");
    comes_true(bot, world, &format!("block {spot} minecraft:stone"));
    dig(bot, (x + 2, y, z), 2);
    comes_true(bot, world, &format!("block {spot} minecraft:air"));
    duel.finish();
}

/// Команды видят, читают, переносят и убирают вещи, лодки и стойки.
#[test]
fn commands_reach_items_and_other_entities() {
    let Some(mut duel) = Duel::start() else {
        return;
    };
    let at = arena(&mut duel);
    let Duel {
        bot,
        world,
        console,
        ..
    } = &mut duel;
    let beside = format!("{} {} {}", at[0] + 3.0, at[1], at[2]);
    assert!(console.run("kill @e[type=!player]"));
    assert!(console.run("clear Striker"));
    assert!(console.run("op Striker"));
    answer(bot, world, "chat.type.admin");
    let item = "{Item:{id:\"minecraft:diamond\",count:1},PickupDelay:40}";
    assert!(console.run(&format!("summon item {beside} {item}")));
    comes_true(
        bot,
        world,
        "entity @e[type=item,nbt={Item:{id:\"minecraft:diamond\"}}]",
    );
    comes_true(
        bot,
        world,
        "dimension minecraft:overworld unless entity @e[type=item,nbt={Item:{id:\"minecraft:stick\"}}]",
    );
    command(bot, "data get entity @e[type=item,limit=1] Item.id");
    answer(bot, world, "commands.data.entity.query");
    assert!(console.run("tp @e[type=item] Striker"));
    play_until(bot, world, |w| holds(w, 36, "diamond", 1));
    assert!(console.run(&format!("summon armor_stand {beside}")));
    assert!(console.run(&format!("summon oak_boat {beside}")));
    comes_true(bot, world, "entity @e[type=oak_boat]");
    assert!(console.run("kill @e[type=!player]"));
    comes_true(
        bot,
        world,
        "dimension minecraft:overworld unless entity @e[type=!player,distance=0..]",
    );
    duel.finish();
}

/// `/setblock` и `/fill` кладут данные из фигурных скобок в блок-сущность.
#[test]
fn setblock_and_fill_take_block_data() {
    let Some(mut duel) = Duel::start() else {
        return;
    };
    let at = arena(&mut duel);
    let Duel {
        bot,
        world,
        console,
        ..
    } = &mut duel;
    let [x, y, z] = [at[0].floor() as i32 + 2, at[1] as i32, at[2].floor() as i32];
    assert!(console.run("op Striker"));
    answer(bot, world, "chat.type.admin");
    let diamonds = "chest{Items:[{Slot:0b,id:\"minecraft:diamond\",count:3}]}";
    assert!(console.run(&format!("setblock {x} {y} {z} {diamonds}")));
    let first = format!("items block {x} {y} {z} container.0 minecraft:diamond");
    comes_true(bot, world, &first);
    // тот же сундук с другими данными: блок не меняется, а данные меняются
    let sticks = "chest{Items:[{Slot:0b,id:\"minecraft:stick\",count:1}]}";
    command(bot, &format!("setblock {x} {y} {z} {sticks}"));
    answer(bot, world, "commands.setblock.success");
    command(bot, &format!("setblock {x} {y} {z} {sticks}"));
    answer(bot, world, "commands.setblock.failed");
    let other = z + 2;
    command(bot, &format!("fill {x} {y} {z} {x} {y} {other} {diamonds}"));
    answer(bot, world, "commands.fill.success");
    comes_true(bot, world, &first);
    let last = format!("items block {x} {y} {other} container.0 minecraft:diamond");
    comes_true(bot, world, &last);
    duel.finish();
}

/// Плоский мир из `server.properties`: слои под ногами, свой биом, и настройки переживают
/// перезапуск. В пресете по умолчанию стоят деревни.
#[test]
fn flat_worlds_are_built_of_layers() {
    let data_dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../reference/vanilla-data");
    if !std::path::Path::new(data_dir).join("data").is_dir() {
        eprintln!("reference/vanilla-data не найден, тест пропущен");
        return;
    }
    let dir = std::env::temp_dir().join(format!("column-flat-{}", std::process::id()));
    let custom = "generator-settings={\"layers\":[{\"block\":\"bedrock\",\"height\":1},\
                  {\"block\":\"stone\",\"height\":5},{\"block\":\"minecraft:sand\",\"height\":1}],\
                  \"biome\":\"minecraft:desert\"}\nlevel-type=flat\n";
    let layered: &[&str] = &[
        "block 3 -64 3 bedrock",
        "block 3 -59 3 stone",
        "block 40 -58 40 sand",
        "block 3 -57 3 air",
        "biome 3 -58 3 desert",
    ];
    let preset: &[&str] = &[
        "block 3 -64 3 bedrock",
        "block 3 -62 3 dirt",
        "biome 3 -61 3 plains",
    ];
    // (новый мир, строки настроек, что должно быть в мире)
    let runs = [
        (true, "level-type=minecraft\\:flat\n", preset),
        (true, custom, layered),
        (false, "", layered),
    ];
    for (fresh, properties, expected) in runs {
        if fresh {
            let _ = std::fs::remove_dir_all(&dir);
        }
        let mut config = Config {
            address: "127.0.0.1:0".into(),
            data_dir: data_dir.into(),
            seed: Some(7),
            view_distance: VIEW,
            world_dir: Some(dir.clone()),
            ..Config::default()
        };
        let text = format!("online-mode=false\n{properties}");
        assert_eq!(config.apply_properties(&text).unwrap(), Vec::<String>::new());
        let server = Server::bind(config).unwrap();
        let address = server.address();
        let console = server.console();
        let stopper = server.stopper();
        let running = std::thread::spawn(move || server.run());
        let mut bot = Bot::join(address, "Mapper");
        bot.expect(ids::play_cb::LOGIN);
        let mut world = new_world();
        world.flat = true;
        play_until(&mut bot, &mut world, |w| !w.loaded.is_empty());
        assert!(console.run("op Mapper"));
        answer(&mut bot, &mut world, "chat.type.admin");
        for condition in expected {
            comes_true(&mut bot, &mut world, condition);
        }
        if properties.contains("minecraft\\:flat") {
            world.chat.clear();
            command(&mut bot, "locate structure #minecraft:village");
            answer(&mut bot, &mut world, "commands.locate.structure.success");
        }
        drop(bot);
        stopper.stop();
        running.join().unwrap().unwrap();
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// `give` с компонентами: они на предмете, видны командам и доезжают до клиента.
#[test]
fn items_are_given_with_components() {
    let Some(mut duel) = Duel::start() else {
        return;
    };
    let Duel {
        bot,
        world,
        console,
        ..
    } = &mut duel;
    assert!(console.run("op Striker"));
    answer(bot, world, "chat.type.admin");
    command(
        bot,
        "give Striker diamond_sword[custom_name='Клинок',lore=['раз','два'],\
         enchantments={sharpness:5},damage=3,unbreakable={}]",
    );
    answer(bot, world, "commands.give.success.single");
    command(bot, "give Striker stone[max_stack_size=1] 3");
    answer(bot, world, "commands.give.success.single");
    command(bot, "give Striker bread[!food]");
    answer(bot, world, "commands.give.success.single");
    command(bot, "item replace entity Striker hotbar.8 with potion[potion_contents='healing']");
    answer(bot, world, "commands.item");
    command(
        bot,
        "give Striker leather_helmet[dyed_color=255,rarity='epic',item_model='stone',\
         custom_data={a:1},enchantment_glint_override=true,\
         custom_model_data={floats:[1.5f],flags:[true],strings:['x'],colors:[[1f,0f,0f]]}]",
    );
    answer(bot, world, "commands.give.success.single");
    command(bot, "give Striker enchanted_book[stored_enchantments={mending:1},lore=[{text:'x'}]]");
    answer(bot, world, "commands.give.success.single");
    for stored in [
        "{components:{\"minecraft:damage\":3,\"minecraft:enchantments\":{\"minecraft:sharpness\":5}}}",
        "{id:\"minecraft:diamond_sword\",components:{\"minecraft:custom_name\":\"Клинок\"}}",
        "{Slot:2b,id:\"minecraft:stone\",count:1}",
        "{id:\"minecraft:bread\",components:{\"!minecraft:food\":{}}}",
        "{Slot:8b,components:{\"minecraft:potion_contents\":{potion:\"minecraft:healing\"}}}",
    ] {
        comes_true(bot, world, &format!("data entity Striker Inventory[{stored}]"));
    }
    world.chat.clear();
    command(bot, "give Striker stone[nonsense=1]");
    answer(bot, world, "arguments.item.component.unknown");
    command(bot, "give Striker stone[damage=-1]");
    answer(bot, world, "arguments.item.component.malformed");
}

/// Поклажа: на ослика вешают сундук, на лошадь броню; окно открывается приседом, ячейки
/// слушаются щелчков, а с погибшим все выпадает.
#[test]
fn donkeys_carry_chests_and_horses_wear_armor() {
    let Some(mut duel) = Duel::start() else {
        return;
    };
    let at = arena(&mut duel);
    let Duel {
        bot,
        world,
        console,
        ..
    } = &mut duel;
    assert!(console.run("op Striker"));
    answer(bot, world, "chat.type.admin");
    let place = format!("{} {} {}", at[0] + 2.0, at[1], at[2]);
    assert!(console.run(&format!("summon donkey {place} {{Tame:1b,NoAI:1b}}")));
    let donkey = appeared(bot, world, "donkey");
    command(bot, "item replace entity Striker weapon.mainhand with chest");
    answer(bot, world, "commands.item");
    interact(bot, donkey);
    comes_true(bot, world, "data entity @e[type=donkey,limit=1] {ChestedHorse:1b}");

    // окно: седло, тело, 15 ячеек сундука и свой инвентарь
    command(bot, "give Striker diamond 5");
    answer(bot, world, "commands.give.success.single");
    interact_crouching(bot, donkey, true);
    play_until(bot, world, |w| {
        w.screen.is_some_and(|s| s.1 == 5) && w.window.len() == 53
    });
    click_slot(bot, world, 44, 0, 1);
    comes_true(
        bot,
        world,
        "data entity @e[type=donkey,limit=1] {Items:[{Slot:0b,id:\"minecraft:diamond\",count:5}]}",
    );
    close_screen(bot, world);
    assert!(console.run("kill @e[type=donkey]"));
    comes_true(bot, world, "entity @e[type=item,nbt={Item:{id:\"minecraft:diamond\"}}]");

    let place = format!("{} {} {}", at[0] - 2.0, at[1], at[2]);
    assert!(console.run(&format!("summon horse {place} {{Tame:1b,NoAI:1b}}")));
    let horse = appeared(bot, world, "horse");
    command(bot, "item replace entity Striker weapon.mainhand with diamond_horse_armor");
    answer(bot, world, "commands.item");
    interact(bot, horse);
    play_until(bot, world, |w| {
        w.gear.get(&(horse, 6)).is_some_and(Option::is_some)
    });
    comes_true(
        bot,
        world,
        "data entity @e[type=horse,limit=1] {equipment:{body:{id:\"minecraft:diamond_horse_armor\"}}}",
    );
    // в окне лошади без сундука броню снимают щелчком
    interact_crouching(bot, horse, true);
    play_until(bot, world, |w| {
        w.screen.is_some_and(|s| s.1 == 0) && w.window.len() == 38 && w.window[1].is_some()
    });
    click_slot(bot, world, 1, 0, 0);
    play_until(bot, world, |w| {
        w.gear.get(&(horse, 6)).is_some_and(Option::is_none)
    });
    close_screen(bot, world);
}

/// Ульи: пчела выходит из гнезда и приносит мед, летит обратно, а на грабителя без дыма
/// бросается и жалит.
#[test]
fn bees_live_in_nests_and_defend_their_honey() {
    let Some(mut duel) = Duel::start() else {
        return;
    };
    let at = arena(&mut duel);
    let Duel {
        bot,
        world,
        console,
        ..
    } = &mut duel;
    assert!(console.run("op Striker"));
    answer(bot, world, "chat.type.admin");
    assert!(console.run("time set 6000"));
    assert!(console.run("weather clear"));
    assert!(console.run("difficulty normal"));
    assert!(console.run("gamemode survival Striker"));

    let [x, y, z] = at.map(|v| v.floor() as i32);
    let nest = format!("{} {} {}", x + 3, y, z);
    assert!(console.run(&format!(
        "setblock {nest} bee_nest[facing=south]{{bees:[{{entity_data:{{id:\"minecraft:bee\",\
         HasNectar:1b}},ticks_in_hive:2390,min_ticks_in_hive:2400}}]}}"
    )));
    appeared(bot, world, "bee");
    comes_true(bot, world, &format!("block {nest} bee_nest[honey_level=1]"));

    // усталая пчела возвращается в свое гнездо
    assert!(console.run("kill @e[type=bee]"));
    let home = format!("[{},{},{}]", x + 3, y, z);
    assert!(console.run(&format!(
        "summon bee {} {} {} {{HasNectar:1b,hive_pos:[I;{}]}}",
        x + 3,
        y,
        z + 2,
        &home[1..home.len() - 1]
    )));
    comes_true(bot, world, &format!("data block {nest} bees[0]"));

    // полный улей стригут без костра: пчелы вылетают злыми
    assert!(console.run(&format!("setblock {nest} air")));
    let hive = (x + 2, y, z);
    assert!(console.run(&format!(
        "setblock {} {} {} beehive[facing=south,honey_level=5]{{bees:[{{entity_data:{{id:\
         \"minecraft:bee\"}},ticks_in_hive:0,min_ticks_in_hive:600}}]}}",
        hive.0, hive.1, hive.2
    )));
    comes_true(
        bot,
        world,
        &format!("data block {} {} {} bees[0]", hive.0, hive.1, hive.2),
    );
    assert!(console.run("kill @e[type=item]"));
    assert!(console.run("kill @e[type=bee]"));
    command(bot, "item replace entity Striker weapon.mainhand with shears");
    answer(bot, world, "commands.item");
    click_top(bot, hive, 7);
    comes_true(bot, world, "entity @e[type=item,nbt={Item:{id:\"minecraft:honeycomb\"}}]");
    comes_true(bot, world, "entity @e[type=bee]");
    comes_true(bot, world, "entity @e[type=bee,nbt={HasStung:1b}]");
}

/// У лошадей свои здоровье, скорость и прыжок: они записаны в существе и уходят клиенту.
#[test]
fn horses_are_born_with_their_own_gait() {
    let Some(mut duel) = Duel::start() else {
        return;
    };
    let at = arena(&mut duel);
    let Duel {
        bot,
        world,
        console,
        ..
    } = &mut duel;
    assert!(console.run("op Striker"));
    answer(bot, world, "chat.type.admin");
    let place = format!("{} {} {}", at[0] + 2.0, at[1], at[2]);
    assert!(console.run(&format!("summon horse {place}")));
    appeared(bot, world, "horse");
    comes_true(
        bot,
        world,
        "data entity @e[type=horse,limit=1] attributes[{id:\"minecraft:jump_strength\"}]",
    );
    assert!(console.run("kill @e[type=horse]"));
    assert!(console.run(&format!(
        "summon donkey {place} {{attributes:[{{id:\"minecraft:max_health\",base:21.0d}},{{id:\
         \"minecraft:movement_speed\",base:0.3d}},{{id:\"minecraft:jump_strength\",base:\
         0.9d}}]}}"
    )));
    appeared(bot, world, "donkey");
    comes_true(
        bot,
        world,
        "data entity @e[type=donkey,limit=1] attributes[{id:\"minecraft:movement_speed\",base:0.3d}]",
    );
}

/// Морковка на удочке подгоняет оседланную свинью под седоком и стирается.
#[test]
fn a_carrot_on_a_stick_hurries_the_pig() {
    let Some(mut duel) = Duel::start() else {
        return;
    };
    let at = arena(&mut duel);
    let Duel {
        bot,
        world,
        console,
        ..
    } = &mut duel;
    assert!(console.run("op Striker"));
    answer(bot, world, "chat.type.admin");
    assert!(console.run("gamemode survival Striker"));
    let place = format!("{} {} {}", at[0] + 2.0, at[1], at[2]);
    assert!(console.run(&format!("summon pig {place} {{NoAI:1b}}")));
    let pig = appeared(bot, world, "pig");
    command(bot, "item replace entity Striker weapon.mainhand with saddle");
    answer(bot, world, "commands.item");
    interact(bot, pig);
    play_until(bot, world, |w| {
        w.gear.get(&(pig, 7)).is_some_and(Option::is_some)
    });
    command(
        bot,
        "item replace entity Striker weapon.mainhand with carrot_on_a_stick",
    );
    answer(bot, world, "commands.item");
    interact(bot, pig);
    let mut use_item = Writer::packet(ids::play_sb::USE_ITEM);
    use_item.varint(0);
    use_item.varint(1);
    use_item.f32(0.0);
    use_item.f32(0.0);
    // щелчок в воздух, пока сидишь верхом
    let mounted = Instant::now() + Duration::from_secs(1);
    play_until(bot, world, |_| Instant::now() > mounted);
    bot.send(use_item);
    comes_true(
        bot,
        world,
        "entity @a[name=Striker,nbt={SelectedItem:{components:{\"minecraft:damage\":7}}}]",
    );
}
