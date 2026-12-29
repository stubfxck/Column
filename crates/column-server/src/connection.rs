//! Одно соединение: поток чтения ведет рукопожатие, статус, вход и настройку, а в игре разбирает
//! пакеты и отдает их тику; поток записи кодирует кадры и чанки.

use std::io::{self, BufReader, BufWriter, Write};
use std::net::{Shutdown, TcpStream};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{self, Receiver, Sender, SyncSender, TryRecvError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::auth::{self, Sealed, Sealing, Secret};
use column_protocol::clientbound::{configuration, login, status};
use column_protocol::serverbound::{self, Configuration, Login, Play, Status};
use column_protocol::text::Text;
use column_protocol::{GAME_VERSION, PROTOCOL_VERSION, frame};
use column_worldgen::md5;
use column_worldgen::nbt::Tag;
use serde_json::Value;

use crate::Shared;
use crate::chunk::CachedChunk;

/// Сколько ждать очередной пакет до игры и в игре.
const LOGIN_TIMEOUT: Duration = Duration::from_secs(30);
const PLAY_TIMEOUT: Duration = Duration::from_secs(60);

pub enum Out {
    /// Пакет без кадра.
    Packet(Vec<u8>),
    /// Несколько пакетов без кадров разом.
    Packets(Vec<Vec<u8>>),
    Chunk(Arc<CachedChunk>),
    /// С этого места кадры сжимаются.
    Compression(usize),
    /// С этого места поток шифруется.
    Encrypt(Secret),
    Close,
}

/// Очередь потока записи. Ошибки отправки не важны: значит, соединение уже закрыто.
#[derive(Clone)]
pub struct Outbox(Sender<Out>);

impl Outbox {
    pub fn packet(&self, packet: Vec<u8>) {
        let _ = self.0.send(Out::Packet(packet));
    }

    pub fn packets(&self, packets: Vec<Vec<u8>>) {
        let _ = self.0.send(Out::Packets(packets));
    }

    pub fn chunk(&self, chunk: Arc<CachedChunk>) {
        let _ = self.0.send(Out::Chunk(chunk));
    }

    /// Закрывает соединение после всего, что уже в очереди.
    pub fn close(&self) {
        let _ = self.0.send(Out::Close);
    }
}

/// Игрок, прошедший настройку.
pub struct Joined {
    pub id: u64,
    pub name: String,
    pub uuid: u128,
    pub ip: String,
    pub settings: Settings,
    pub out: Outbox,
}

/// Сообщения тику от потоков соединений.
pub enum Event {
    Join(Joined),
    Play(u64, Play),
    Left(u64),
    /// Строка команды с консоли.
    Console(String),
    /// Команда по RCON: ответ нужен обратно.
    Remote(String, SyncSender<String>),
    /// Имена вошедших, для query.
    Roster(SyncSender<Vec<String>>),
    Shutdown,
}

fn invalid(what: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, what.into())
}

const DECLINED: i32 = 1;
const ACCEPTED: i32 = 3;
const DOWNLOADED: i32 = 4;

/// `UUID.nameUUIDFromBytes("OfflinePlayer:" + name)`.
pub fn offline_uuid(name: &str) -> u128 {
    name_uuid(format!("OfflinePlayer:{name}").as_bytes())
}

/// `UUID.nameUUIDFromBytes`.
pub(crate) fn name_uuid(bytes: &[u8]) -> u128 {
    let mut hash = md5(bytes);
    hash[6] = (hash[6] & 0x0F) | 0x30;
    hash[8] = (hash[8] & 0x3F) | 0x80;
    u128::from_be_bytes(hash)
}

fn session_id(id: u64) -> u128 {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    u128::from_be_bytes(md5(format!("{now}:{id}").as_bytes()))
}

fn write_loop(stream: &TcpStream, queue: &Receiver<Out>, shared: &Shared) -> io::Result<()> {
    let mut w = BufWriter::with_capacity(64 * 1024, Sealing::new(stream));
    let mut threshold = None;
    loop {
        let message = match queue.try_recv() {
            Ok(m) => m,
            Err(TryRecvError::Empty) => {
                w.flush()?;
                match queue.recv() {
                    Ok(m) => m,
                    Err(_) => break,
                }
            }
            Err(TryRecvError::Disconnected) => break,
        };
        match message {
            Out::Packet(p) => w.write_all(&frame::encode(&p, threshold))?,
            Out::Packets(packets) => {
                for p in packets {
                    w.write_all(&frame::encode(&p, threshold))?;
                }
            }
            Out::Chunk(c) => {
                let threshold = threshold.ok_or_else(|| invalid("чанк до включения сжатия"))?;
                w.write_all(c.frame(&shared.encoder, &shared.world.blocks, threshold))?;
            }
            Out::Compression(t) => threshold = Some(t),
            Out::Encrypt(secret) => {
                w.flush()?;
                w.get_mut().seal_with(&secret);
            }
            Out::Close => break,
        }
    }
    w.flush()
}

/// Ведет соединение до его конца.
pub fn serve(
    stream: TcpStream,
    id: u64,
    shared: &Arc<Shared>,
    events: &SyncSender<Event>,
) -> io::Result<()> {
    stream.set_nodelay(true)?;
    stream.set_read_timeout(Some(LOGIN_TIMEOUT))?;
    stream.set_write_timeout(Some(LOGIN_TIMEOUT))?;
    let (sender, queue) = mpsc::channel();
    let write_half = stream.try_clone()?;
    let writer_shared = Arc::clone(shared);
    std::thread::Builder::new()
        .name(format!("net-out-{id}"))
        .spawn(move || {
            // Ошибка записи значит, что клиент ушел; поток чтения увидит это после shutdown.
            let _ = write_loop(&write_half, &queue, &writer_shared);
            let _ = write_half.shutdown(Shutdown::Both);
        })?;
    let out = Outbox(sender);
    let mut input = BufReader::new(Sealed::new(stream.try_clone()?));

    let ip = stream.peer_addr()?.ip().to_string();
    let first = frame::read(&mut input, None)?;
    let hello = serverbound::handshake(&first).map_err(invalid)?;
    match hello.next {
        1 => server_status(&mut input, &out, shared),
        2 | 3 => {
            let Some((name, uuid, threshold)) =
                log_in(&mut input, &out, shared, id, hello.protocol, &ip)?
            else {
                out.close();
                return Ok(());
            };
            let settings = configure(&mut input, &out, shared, threshold)?;
            stream.set_read_timeout(Some(PLAY_TIMEOUT))?;
            let joined = Joined {
                id,
                name,
                uuid,
                ip,
                settings,
                out: out.clone(),
            };
            if events.send(Event::Join(joined)).is_err() {
                return Ok(());
            }
            let result = play(&mut input, id, events, threshold);
            let _ = events.send(Event::Left(id));
            result
        }
        other => Err(invalid(format!("неизвестное намерение {other}"))),
    }
}

fn server_status(input: &mut BufReader<Sealed>, out: &Outbox, shared: &Shared) -> io::Result<()> {
    // Запрос и пинг приходят по одному разу; после пинга соединение закрывается.
    for _ in 0..2 {
        let packet = frame::read(input, None)?;
        match serverbound::status(&packet).map_err(invalid)? {
            Status::Request => {
                if !shared.config.status {
                    break;
                }
                let json = serde_json::json!({
                    "version": { "name": GAME_VERSION, "protocol": PROTOCOL_VERSION },
                    "players": {
                        "max": shared.config.max_players,
                        "online": shared.online.load(Ordering::Relaxed),
                    },
                    "description": { "text": shared.config.motd },
                });
                out.packet(status::response(&json.to_string()));
            }
            Status::Ping(time) => {
                out.packet(status::pong(time));
                break;
            }
        }
    }
    out.close();
    Ok(())
}

/// Вход. С `online-mode` соединение шифруется, а игрока подтверждает сервер сессий. `None`, если
/// игроку отказано.
fn log_in(
    input: &mut BufReader<Sealed>,
    out: &Outbox,
    shared: &Shared,
    id: u64,
    protocol: i32,
    ip: &str,
) -> io::Result<Option<(String, u128, usize)>> {
    let refuse = |reason: Text| {
        out.packet(login::disconnect(&json(&reason.tag()).to_string()));
        Ok(None)
    };
    let packet = frame::read(input, None)?;
    let Login::Hello { name, .. } = serverbound::login(&packet).map_err(invalid)? else {
        return Err(invalid("ожидалось приветствие"));
    };
    if protocol != PROTOCOL_VERSION {
        return refuse(format!("Нужна версия {GAME_VERSION}").into());
    }
    if name.is_empty() || !name.bytes().all(|b| b.is_ascii_graphic()) {
        return refuse("Недопустимое имя".into());
    }
    let (name, uuid, properties) = match &shared.keys {
        None => {
            let uuid = offline_uuid(&name);
            (name, uuid, Vec::new())
        }
        Some(keys) => match verify(input, out, shared, keys, &name, ip)? {
            Ok(found) => (found.name, found.uuid, found.properties),
            Err(reason) => return refuse(reason),
        },
    };
    let (op, bypasses) = {
        let ops = shared.ops.lock().expect("список операторов");
        (ops.contains(uuid), ops.bypasses_limit(uuid))
    };
    let refused = shared.access.lock().expect("списки").refusal(uuid, ip, op);
    if let Some(reason) = refused {
        return refuse(reason);
    }
    let full = shared.online.load(Ordering::Relaxed) >= shared.config.max_players as usize;
    if full && !bypasses {
        let key = "multiplayer.disconnect.server_full";
        return refuse(Text::translate(key, Vec::new()));
    }
    let threshold = shared.config.compression;
    out.packet(login::compression(threshold as i32));
    let _ = out.0.send(Out::Compression(threshold));
    out.packet(login::finished(uuid, &name, &properties, session_id(id)));
    let mut profiles = shared.profiles.lock().expect("профили");
    profiles.insert(uuid, properties);
    drop(profiles);
    loop {
        let packet = frame::read(input, Some(threshold))?;
        match serverbound::login(&packet).map_err(invalid)? {
            Login::Acknowledged => return Ok(Some((name, uuid, threshold))),
            Login::Other(_) => {}
            Login::Hello { .. } | Login::Key { .. } => {
                return Err(invalid("пакет входа не по порядку"));
            }
        }
    }
}

/// Шифрует соединение и спрашивает сервер сессий; `Err` с причиной отказа игроку.
fn verify(
    input: &mut BufReader<Sealed>,
    out: &Outbox,
    shared: &Shared,
    keys: &auth::Keys,
    name: &str,
    ip: &str,
) -> io::Result<Result<auth::Profile, Text>> {
    let token = auth::token()?;
    out.packet(login::encryption_request(&keys.public, &token, true));
    let packet = frame::read(input, None)?;
    let Login::Key {
        secret,
        token: answer,
    } = serverbound::login(&packet).map_err(invalid)?
    else {
        return Err(invalid("ожидался ключ шифрования"));
    };
    if keys.decrypt(&answer).as_deref() != Some(&token[..]) {
        return Err(invalid("проверочные байты не сошлись"));
    }
    let secret: Secret = keys
        .decrypt(&secret)
        .and_then(|secret| secret.try_into().ok())
        .ok_or_else(|| invalid("секрет соединения не расшифрован"))?;
    let _ = out.0.send(Out::Encrypt(secret));
    input.get_mut().open_with(&secret);
    let hash = auth::session_hash("", &secret, &keys.public);
    let address = shared.config.prevent_proxy.then_some(ip);
    let answer = auth::has_joined(&shared.config.session_host, name, &hash, address);
    let refusal = |key: &str| Text::translate(key, Vec::new());
    Ok(match answer {
        Ok(Some(profile)) => Ok(profile),
        Ok(None) => {
            eprintln!("{name}: учетная запись не подтверждена");
            Err(refusal("multiplayer.disconnect.unverified_username"))
        }
        Err(e) => {
            eprintln!("сервер сессий недоступен: {e}");
            Err(refusal("multiplayer.disconnect.authservers_down"))
        }
    })
}

/// Компонент для пакета отказа во входе: там он идет текстом JSON, а не NBT.
fn json(tag: &Tag) -> Value {
    match tag {
        Tag::String(text) => text.as_str().into(),
        &Tag::Byte(flag) => (flag != 0).into(),
        &Tag::Int(number) => number.into(),
        Tag::List(items) => items.iter().map(json).collect(),
        Tag::Compound(fields) => fields
            .iter()
            .map(|(name, value)| (name.clone(), json(value)))
            .collect::<serde_json::Map<_, _>>()
            .into(),
        _ => Value::Null,
    }
}

/// Настройки клиента, нужные в игре.
pub struct Settings {
    pub view_distance: i32,
    /// Видимые слои скина.
    pub skin_parts: u8,
    /// `HumanoidArm`: 0 левая, 1 правая.
    pub main_hand: i32,
}

/// Стадия настройки: набор данных, реестры, теги.
fn configure(
    input: &mut BufReader<Sealed>,
    out: &Outbox,
    shared: &Shared,
    threshold: usize,
) -> io::Result<Settings> {
    out.packet(configuration::brand("Column"));
    out.packet(configuration::enabled_features(&["minecraft:vanilla"]));
    out.packet(configuration::select_known_packs(&[(
        "minecraft",
        "core",
        GAME_VERSION,
    )]));
    let mut settings = Settings {
        view_distance: shared.config.view_distance,
        skin_parts: 0,
        main_hand: 1,
    };
    loop {
        let packet = frame::read(input, Some(threshold))?;
        match serverbound::configuration(&packet).map_err(invalid)? {
            Configuration::ClientInformation(info) => {
                settings = Settings {
                    view_distance: i32::from(info.view_distance),
                    skin_parts: info.skin_parts,
                    main_hand: info.main_hand,
                };
            }
            Configuration::SelectKnownPacks(packs) => {
                let known = packs
                    .iter()
                    .any(|(ns, pack, v)| ns == "minecraft" && pack == "core" && v == GAME_VERSION);
                if !known {
                    let reason = format!("Нужен набор данных клиента {GAME_VERSION}");
                    out.packet(configuration::disconnect(&reason));
                    return Err(invalid("клиент без набора minecraft:core"));
                }
                for p in &shared.registries.packets {
                    out.packet(p.clone());
                }
                match &shared.config.resource_pack {
                    Some(pack) => out.packet(pack.packet()),
                    None => out.packet(configuration::finish()),
                }
            }
            Configuration::ResourcePack(action) => {
                let Some(pack) = &shared.config.resource_pack else {
                    continue;
                };
                if action == DECLINED && pack.required {
                    let reason = "multiplayer.requiredTexturePrompt.disconnect";
                    out.packet(configuration::disconnect_translated(reason));
                    return Err(invalid("клиент отказался от набора ресурсов"));
                }
                // принят и скачан это еще не конец
                if action != ACCEPTED && action != DOWNLOADED {
                    out.packet(configuration::finish());
                }
            }
            Configuration::Finish => return Ok(settings),
            Configuration::KeepAlive(_) | Configuration::Other(_) => {}
        }
    }
}

fn play(
    input: &mut BufReader<Sealed>,
    id: u64,
    events: &SyncSender<Event>,
    threshold: usize,
) -> io::Result<()> {
    loop {
        let packet = frame::read(input, Some(threshold))?;
        let packet = serverbound::play(&packet).map_err(invalid)?;
        // Концы тиков и прочее неразобранное тику не нужны.
        if matches!(packet, Play::Other(_) | Play::TickEnd) {
            continue;
        }
        if events.send(Event::Play(id, packet)).is_err() {
            return Ok(());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offline_uuid_matches_java() {
        // UUID.nameUUIDFromBytes("OfflinePlayer:Notch".getBytes(UTF_8))
        assert_eq!(
            offline_uuid("Notch"),
            0xb50a_d385_829d_3141_a216_7e7d_7539_ba7f
        );
    }
}
