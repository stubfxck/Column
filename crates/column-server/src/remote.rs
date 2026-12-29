//! Управление по RCON и статус по query, как у выделенного сервера ванили (`RconClient`,
//! `QueryThreadGs4`).

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{SyncSender, sync_channel};
use std::time::{Duration, Instant};

use crate::GAME_VERSION;
use crate::connection::Event;

const AUTH: i32 = 3;
const COMMAND: i32 = 2;
const AUTH_REPLY: i32 = 2;
const REPLY: i32 = 0;
/// Ответ длиннее этого уходит несколькими пакетами.
const CHUNK: usize = 4096;
/// Длиннее запроса RCON не бывает.
const REQUEST: usize = 1460;

/// Что сервер рассказывает о себе по query.
pub(crate) struct About {
    pub motd: String,
    pub map: String,
    pub host: SocketAddr,
    pub max_players: u32,
}

pub(crate) fn serve_rcon(listener: TcpListener, password: String, events: SyncSender<Event>) {
    let password = Arc::new(password);
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(stream) = stream else {
                continue;
            };
            let password = password.clone();
            let events = events.clone();
            std::thread::spawn(move || {
                let _ = talk(stream, &password, &events);
            });
        }
    });
}

fn talk(mut stream: TcpStream, password: &str, events: &SyncSender<Event>) -> std::io::Result<()> {
    let mut authed = false;
    let mut buffer = [0u8; REQUEST];
    loop {
        let read = stream.read(&mut buffer)?;
        let Some((id, kind, body)) = request(&buffer[..read]) else {
            return Ok(());
        };
        match kind {
            AUTH => {
                authed = !password.is_empty() && body == password;
                send(&mut stream, if authed { id } else { -1 }, AUTH_REPLY, "")?;
            }
            COMMAND if authed => {
                let (reply, answer) = sync_channel(1);
                if events.send(Event::Remote(body, reply)).is_err() {
                    return Ok(());
                }
                let answer = answer.recv_timeout(Duration::from_secs(30));
                respond(&mut stream, id, &answer.unwrap_or_default())?;
            }
            COMMAND => send(&mut stream, -1, AUTH_REPLY, "")?,
            other => respond(&mut stream, id, &format!("Unknown request {other:x}"))?,
        }
    }
}

/// Номер, вид и строка запроса; `None`, если длина не сходится.
fn request(data: &[u8]) -> Option<(i32, i32, String)> {
    let number = |at: usize| Some(i32::from_le_bytes(data.get(at..at + 4)?.try_into().ok()?));
    if data.len() < 10 || usize::try_from(number(0)?).ok()? != data.len() - 4 {
        return None;
    }
    let body = &data[12..];
    let end = body.iter().position(|&b| b == 0).unwrap_or(body.len());
    Some((
        number(4)?,
        number(8)?,
        String::from_utf8_lossy(&body[..end]).into_owned(),
    ))
}

fn respond(stream: &mut TcpStream, id: i32, mut answer: &str) -> std::io::Result<()> {
    loop {
        let mut cut = answer.len().min(CHUNK);
        while !answer.is_char_boundary(cut) {
            cut -= 1;
        }
        send(stream, id, REPLY, &answer[..cut])?;
        answer = &answer[cut..];
        if answer.is_empty() {
            return Ok(());
        }
    }
}

fn send(stream: &mut TcpStream, id: i32, kind: i32, body: &str) -> std::io::Result<()> {
    let mut out = Vec::with_capacity(body.len() + 14);
    out.extend((body.len() as i32 + 10).to_le_bytes());
    out.extend(id.to_le_bytes());
    out.extend(kind.to_le_bytes());
    out.extend(body.as_bytes());
    out.extend([0, 0]);
    stream.write_all(&out)
}

const HANDSHAKE: u8 = 9;
const STATUS: u8 = 0;
/// Сколько держится собранный список игроков.
const ROSTER: Duration = Duration::from_secs(5);
/// Сколько живет выданный вызов.
const CHALLENGE: Duration = Duration::from_secs(30);

pub(crate) fn serve_query(
    socket: UdpSocket,
    about: About,
    events: SyncSender<Event>,
    stopping: Arc<AtomicBool>,
) {
    std::thread::spawn(move || {
        let mut challenges: HashMap<SocketAddr, (i32, [u8; 4], Instant)> = HashMap::new();
        let mut buffer = [0u8; REQUEST];
        let mut drawn = seed();
        // как у ванили, список игроков обновляется не чаще раза в пять секунд
        let mut cached: Option<(Instant, Vec<String>)> = None;
        let _ = socket.set_read_timeout(Some(Duration::from_millis(500)));
        while !stopping.load(Ordering::Acquire) {
            let Ok((length, from)) = socket.recv_from(&mut buffer) else {
                continue;
            };
            challenges.retain(|_, c| c.2.elapsed() < CHALLENGE);
            let data = &buffer[..length];
            if length < 7 || data[0] != 0xfe || data[1] != 0xfd {
                continue;
            }
            let ident = [data[3], data[4], data[5], data[6]];
            let answer = match data[2] {
                HANDSHAKE => {
                    drawn = scramble(drawn);
                    let challenge = (drawn >> 40) as i32;
                    challenges.insert(from, (challenge, ident, Instant::now()));
                    let mut out = vec![HANDSHAKE];
                    out.extend(ident);
                    put(&mut out, &challenge.to_string());
                    out
                }
                STATUS => {
                    let given = data.get(7..11).and_then(|b| b.try_into().ok());
                    let known = challenges.get(&from);
                    let Some((_, ident, _)) = known.filter(|c| given == Some(c.0.to_be_bytes()))
                    else {
                        continue;
                    };
                    let stale = cached.as_ref().is_none_or(|c| c.0.elapsed() >= ROSTER);
                    if stale {
                        cached = Some((Instant::now(), roster(&events)));
                    }
                    let players = cached.as_ref().map_or(&[][..], |c| &c.1);
                    if length == 15 {
                        full(*ident, &about, players)
                    } else {
                        basic(*ident, &about, players.len())
                    }
                }
                _ => continue,
            };
            let _ = socket.send_to(&answer, from);
        }
    });
}

fn roster(events: &SyncSender<Event>) -> Vec<String> {
    let (reply, answer) = sync_channel(1);
    if events.send(Event::Roster(reply)).is_err() {
        return Vec::new();
    }
    let answer = answer.recv_timeout(Duration::from_secs(5));
    answer.unwrap_or_default()
}

fn seed() -> u64 {
    std::time::UNIX_EPOCH
        .elapsed()
        .map_or(1, |t| t.as_nanos() as u64)
}

fn scramble(state: u64) -> u64 {
    state.wrapping_mul(0x5851_f42d_4c95_7f2d).wrapping_add(1)
}

fn put(out: &mut Vec<u8>, text: &str) {
    out.extend(text.as_bytes());
    out.push(0);
}

fn basic(ident: [u8; 4], about: &About, players: usize) -> Vec<u8> {
    let mut out = vec![STATUS];
    out.extend(ident);
    for text in [
        about.motd.as_str(),
        "SMP",
        &about.map,
        &players.to_string(),
        &about.max_players.to_string(),
    ] {
        put(&mut out, text);
    }
    out.extend(about.host.port().to_le_bytes());
    put(&mut out, &about.host.ip().to_string());
    out
}

fn full(ident: [u8; 4], about: &About, players: &[String]) -> Vec<u8> {
    let mut out = vec![STATUS];
    out.extend(ident);
    put(&mut out, "splitnum");
    out.extend([128, 0]);
    for (key, value) in [
        ("hostname", about.motd.clone()),
        ("gametype", "SMP".into()),
        ("game_id", "MINECRAFT".into()),
        ("version", GAME_VERSION.into()),
        ("plugins", String::new()),
        ("map", about.map.clone()),
        ("numplayers", players.len().to_string()),
        ("maxplayers", about.max_players.to_string()),
        ("hostport", about.host.port().to_string()),
        ("hostip", about.host.ip().to_string()),
    ] {
        put(&mut out, key);
        put(&mut out, &value);
    }
    out.extend([0, 1]);
    put(&mut out, "player_");
    out.push(0);
    for name in players {
        put(&mut out, name);
    }
    out.push(0);
    out
}
