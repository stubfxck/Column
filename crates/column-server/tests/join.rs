//! Клиент-бот проходит весь путь настоящего клиента по сети: статус, вход, настройка, чанки,
//! движение, чат. После перезапуска сервер отдает тот же мир с диска.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{BufReader, Write};
use std::net::{SocketAddr, TcpStream};
use std::time::Duration;

use column_protocol::wire::{Reader, Writer};
use column_protocol::{PROTOCOL_VERSION, frame, ids};
use column_server::{Config, GAME_VERSION, Server};

const VIEW: i32 = 3;

struct Bot {
    input: BufReader<TcpStream>,
    output: TcpStream,
    threshold: Option<usize>,
    /// Стадия протокола: под ней пакет попадает в файл `PACKET_DUMP` для проверки кодеками ванили.
    phase: &'static str,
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
        dump(self.phase, &packet);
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

/// Дописывает пакет в файл из переменной `PACKET_DUMP`, если она задана.
fn dump(phase: &str, packet: &[u8]) {
    let Ok(path) = std::env::var("PACKET_DUMP") else {
        return;
    };
    let hex: String = packet.iter().map(|b| format!("{b:02x}")).collect();
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .expect("файл пакетов");
    writeln!(file, "{phase} {hex}").expect("запись пакета");
}

/// Чанки, видимые из `center` при дальности [`VIEW`].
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
fn parse_chunk(body: &[u8]) -> (i32, i32) {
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
    for _ in 0..24 {
        blocks += i32::from(sections.i16().unwrap());
        sections.i16().unwrap();
        container(&mut sections, 4096, 8);
        biomes.extend(container(&mut sections, 64, 3));
    }
    assert_eq!(sections.remaining(), 0);
    // Номер 0 это badlands: в мире с этим зерном у точки входа их нет.
    assert!(
        biomes.iter().any(|&b| b != 0),
        "биомы чанка {pos:?} потерялись"
    );
    assert!(blocks > 4096, "в чанке {pos:?} почти нет блоков");
    for _ in 0..r.varint().unwrap() {
        r.u8().unwrap();
        r.i16().unwrap();
        r.varint().unwrap();
        assert_eq!(r.u8().unwrap(), 0);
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

struct World {
    loaded: BTreeSet<(i32, i32)>,
    center: (i32, i32),
    spawn: [f64; 3],
    chat: Vec<String>,
    info_updates: usize,
    /// Чанков в незавершенном пакете.
    in_batch: i32,
    /// Последний присланный пакет каждого чанка.
    packets: BTreeMap<(i32, i32), Vec<u8>>,
}

/// Читает пакеты игры, отвечая на них как клиент, пока `done` не станет истинным.
fn play_until(bot: &mut Bot, world: &mut World, done: impl Fn(&World) -> bool) {
    while !done(world) {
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
            cb::CHUNK_BATCH_START => world.in_batch = 0,
            cb::LEVEL_CHUNK_WITH_LIGHT => {
                let pos = parse_chunk(&body);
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
                // строка NBT: тип, длина, байты
                assert_eq!(r.u8().unwrap(), 8);
                let len = usize::from(r.u16().unwrap());
                let text = String::from_utf8(r.take(len).unwrap().to_vec()).unwrap();
                world.chat.push(text);
            }
            cb::PLAYER_INFO_UPDATE => world.info_updates += 1,
            cb::DISCONNECT => panic!("сервер отключил"),
            _ => {}
        }
    }
}

fn new_world() -> World {
    World {
        loaded: BTreeSet::new(),
        center: (i32::MAX, i32::MAX),
        spawn: [0.0; 3],
        chat: Vec::new(),
        info_updates: 0,
        in_batch: 0,
        packets: BTreeMap::new(),
    }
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
        motd: "проверка".into(),
        ..Config::default()
    };
    let server = Server::bind(config.clone()).unwrap();
    let address = server.address();
    let stopper = server.stopper();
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
    let mut world = new_world();
    let spawn_view = visible((0, 0));
    play_until(&mut first, &mut world, |w| {
        w.loaded.len() == spawn_view.len()
    });
    assert_eq!(world.center, (0, 0));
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
    let moved = visible((3, 0));
    play_until(&mut first, &mut world, |w| w.loaded == moved);
    assert_eq!(world.center, (3, 0));

    // второй игрок видит тот же мир, а первый узнает о нем
    let mut second = Bot::join(address, "Friend");
    second.expect(ids::play_cb::LOGIN);
    let mut other = new_world();
    play_until(&mut second, &mut other, |w| {
        w.loaded.len() == spawn_view.len()
    });
    assert_eq!(other.loaded, spawn_view);
    let mut w = Writer::packet(ids::play_sb::CHAT);
    w.string("привет");
    second.send(w);
    play_until(&mut first, &mut world, |w| {
        w.chat.iter().any(|line| line == "<Friend> привет")
    });
    assert!(world.chat.iter().any(|line| line.starts_with("Friend")));
    assert!(world.info_updates >= 2);

    drop(first);
    play_until(&mut second, &mut other, |w| {
        w.chat.iter().any(|line| line == "Bot выходит")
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
    let running = std::thread::spawn(move || server.run());
    let mut again = Bot::join(address, "Bot");
    assert_eq!(again.expect(ids::play_cb::LOGIN), login);
    let mut reloaded = new_world();
    play_until(&mut again, &mut reloaded, |w| {
        w.loaded.len() == spawn_view.len()
    });
    assert_eq!(reloaded.spawn, spawn);
    for (pos, packet) in &reloaded.packets {
        assert!(
            seen[pos] == *packet,
            "чанк {pos:?} изменился после перезапуска"
        );
    }
    drop(again);
    stopper.stop();
    running.join().unwrap().unwrap();
    std::fs::remove_dir_all(&world_dir).unwrap();
}
