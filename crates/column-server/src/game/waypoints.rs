//! Полоска локатора (`ServerWaypointManager`): игрок видит, в какой стороне остальные.

use std::collections::BTreeMap;

use column_protocol::clientbound::play::{self, Waypoint};
use column_worldgen::nbt::Tag;
use column_worldgen::service::ChunkPos;

use super::dimensions::Dimensions;
use super::survival;
use crate::rules::Rule;
use crate::tracking::is_visible;

/// Дальше этого приходит только направление.
const FAR: f32 = 332.0;
/// Поворот, ради которого шлют новое направление: полградуса.
const TURN: f32 = 0.008_726_646;
const DEFAULT_STYLE: &str = "minecraft:default";
/// Цвета `TeamColor` по порядку имен.
pub(super) const TEAM_RGB: [i32; 16] = [
    0x000000, 0x0000AA, 0x00AA00, 0x00AAAA, 0xAA0000, 0xAA00AA, 0xFFAA00, 0xAAAAAA, 0x555555,
    0x5555FF, 0x55FF55, 0x55FFFF, 0xFF5555, 0xFF55FF, 0xFFFF55, 0xFFFFFF,
];
/// Черную команду на темной полоске не видно, поэтому значок светлее.
const BLACK_TEAM: i32 = -13_619_152;

const TRACK: i32 = 0;
const UNTRACK: i32 = 1;
const UPDATE: i32 = 2;

/// Свой значок игрока (`locator_bar_icon`).
#[derive(Clone, Default, PartialEq)]
pub struct Icon {
    pub style: Option<String>,
    pub color: Option<i32>,
}

impl Icon {
    pub fn load(data: &Tag) -> Self {
        let own = data.get("locator_bar_icon");
        let field = |name: &str| own.and_then(|t| t.get(name));
        let style = field("style").and_then(Tag::as_str);
        Self {
            style: style.filter(|&s| s != DEFAULT_STYLE).map(str::to_string),
            color: field("color").and_then(Tag::as_int),
        }
    }

    /// Обычный значок не записывается.
    pub fn save(&self) -> Option<Tag> {
        if *self == Self::default() {
            return None;
        }
        let style = self.style.as_deref().unwrap_or(DEFAULT_STYLE);
        let mut fields = vec![("style".to_string(), Tag::String(style.into()))];
        if let Some(color) = self.color {
            fields.push(("color".to_string(), Tag::Int(color)));
        }
        Some(Tag::Compound(fields))
    }
}

/// Что получатель знает о месте источника.
#[derive(Clone, Copy)]
enum Seen {
    Block([i32; 3]),
    Chunk(ChunkPos),
    Angle(f32),
}

impl Seen {
    fn packet(self) -> Waypoint {
        match self {
            Self::Block(at) => Waypoint::Block(at),
            Self::Chunk((x, z)) => Waypoint::Chunk(x, z),
            Self::Angle(angle) => Waypoint::Angle(angle),
        }
    }
}

struct Link {
    game: usize,
    uuid: u128,
    icon: Icon,
    seen: Seen,
}

/// Кто кого видит: ключ это получатель и источник.
#[derive(Default)]
pub struct Waypoints {
    links: BTreeMap<(u64, u64), Link>,
}

/// Игрок как участник полоски.
pub(super) struct Walker {
    pub(super) id: u64,
    pub(super) game: usize,
    uuid: u128,
    position: [f64; 3],
    pub(super) block: [i32; 3],
    spectator: bool,
    pub(super) transmit: f64,
    receive: f64,
    center: ChunkPos,
    view: i32,
    icon: Icon,
}

impl Walker {
    fn chunk(&self) -> ChunkPos {
        (self.block[0] >> 4, self.block[2] >> 4)
    }

    fn distance(&self, other: &Self) -> f32 {
        let squared: f32 = (0..3)
            .map(|i| {
                let gap = (self.position[i] - other.position[i]) as f32;
                gap * gap
            })
            .sum();
        squared.sqrt()
    }

    fn sees_chunk(&self, chunk: ChunkPos) -> bool {
        is_visible(self.center, self.view, chunk)
    }

    /// Направление на источник так, как его ждет клиент.
    fn bearing(&self, source: &Self) -> f32 {
        let dx = self.position[0] - source.position[0];
        let dz = self.position[2] - source.position[2];
        dx.atan2(-dz) as f32
    }

    /// `doesSourceIgnoreReceiver`.
    fn ignores(&self, source: &Self, distance: f32) -> bool {
        if source.transmit <= 0.0 || self.receive <= 0.0 {
            return true;
        }
        let range = source.transmit.min(self.receive);
        !self.spectator && (source.spectator || f64::from(distance) >= range)
    }

    /// Каким соединение начинается.
    fn look(&self, source: &Self, distance: f32) -> Seen {
        if distance > FAR {
            Seen::Angle(self.bearing(source))
        } else if !self.sees_chunk(source.chunk()) {
            Seen::Chunk(source.chunk())
        } else {
            Seen::Block(source.block)
        }
    }

    /// Соединение этого вида больше не годится и заводится заново.
    fn broken(&self, seen: Seen, source: &Self, distance: f32) -> bool {
        match seen {
            Seen::Angle(_) => self.sees_chunk(source.chunk()) || distance <= FAR,
            Seen::Block(last) => {
                (0..3)
                    .map(|i| last[i].abs_diff(source.block[i]))
                    .sum::<u32>()
                    > 1
            }
            Seen::Chunk(last) => {
                let now = source.chunk();
                let moved = last.0.abs_diff(now.0).max(last.1.abs_diff(now.1));
                moved > 1 || self.sees_chunk(last)
            }
        }
    }

    /// Новые сведения для того же вида, если есть что сказать.
    fn changed(&self, seen: Seen, source: &Self) -> Option<Seen> {
        match seen {
            Seen::Angle(last) => {
                let now = self.bearing(source);
                ((now - last).abs() > TURN).then_some(Seen::Angle(now))
            }
            Seen::Block(last) => (last != source.block).then_some(Seen::Block(source.block)),
            Seen::Chunk(last) => (last != source.chunk()).then(|| Seen::Chunk(source.chunk())),
        }
    }
}

fn packet(operation: i32, uuid: u128, icon: &Icon, at: Waypoint) -> Vec<u8> {
    let style = icon.style.as_deref().unwrap_or(DEFAULT_STYLE);
    play::waypoint(operation, uuid, style, icon.color, at)
}

fn gone(uuid: u128) -> Vec<u8> {
    packet(UNTRACK, uuid, &Icon::default(), Waypoint::Gone)
}

impl Dimensions<'_, '_> {
    pub(super) fn walkers(&self) -> Vec<Walker> {
        let limit = self.shared.config.view_distance;
        let mut walkers = Vec::new();
        for (game, state) in self.games.iter().enumerate() {
            for (&id, player) in &state.players {
                // присевшего не видно: его дальность умножается на ноль
                let crouching = player.sneaking && !player.flying && player.riding.is_none();
                let transmit = if crouching {
                    0.0
                } else {
                    state.attribute(player, "minecraft:waypoint_transmit_range")
                };
                let mut icon = player.icon.clone();
                icon.color = icon.color.or_else(|| {
                    let board = self.shared.scoreboard.lock().expect("табло");
                    let named = board.team_of(&player.name)?.color?;
                    let rgb = TEAM_RGB[named];
                    Some(if rgb == 0 { BLACK_TEAM } else { rgb })
                });
                walkers.push(Walker {
                    id,
                    game,
                    uuid: player.uuid,
                    position: player.position,
                    block: player.position.map(|v| v.floor() as i32),
                    spectator: player.game_mode == survival::SPECTATOR,
                    transmit,
                    receive: state.attribute(player, "minecraft:waypoint_receive_range"),
                    center: player.tracker.center(),
                    view: player.view_distance.clamp(2, limit.max(2)),
                    icon,
                });
            }
        }
        walkers
    }

    /// Раз в тик приводит метки у всех к тому, что есть.
    pub(super) fn update_waypoints(&mut self) {
        let players: usize = self.games.iter().map(|g| g.players.len()).sum();
        if players < 2 && self.waypoints.links.is_empty() {
            return;
        }
        let walkers = if self.shared.rules.on(Rule::LocatorBar) {
            self.walkers()
        } else {
            Vec::new()
        };
        let mut old = std::mem::take(&mut self.waypoints.links);
        for receiver in &walkers {
            let mut out = Vec::new();
            for source in &walkers {
                if source.id == receiver.id || source.game != receiver.game {
                    continue;
                }
                let key = (receiver.id, source.id);
                let distance = receiver.distance(source);
                if receiver.ignores(source, distance) {
                    continue;
                }
                let kept = old.get(&key).filter(|link| {
                    link.game == receiver.game && !receiver.broken(link.seen, source, distance)
                });
                let seen = match kept {
                    Some(link) if link.icon == source.icon => {
                        let next = receiver.changed(link.seen, source);
                        if let Some(next) = next {
                            out.push(packet(UPDATE, source.uuid, &source.icon, next.packet()));
                        }
                        next.unwrap_or(link.seen)
                    }
                    _ => {
                        let seen = receiver.look(source, distance);
                        out.push(packet(TRACK, source.uuid, &source.icon, seen.packet()));
                        seen
                    }
                };
                old.remove(&key);
                self.waypoints.links.insert(
                    key,
                    Link {
                        game: receiver.game,
                        uuid: source.uuid,
                        icon: source.icon.clone(),
                        seen,
                    },
                );
            }
            if let Some(player) = self.games[receiver.game].players.get(&receiver.id) {
                for packet in out {
                    player.out.packet(packet);
                }
            }
        }
        // кто пропал из виду или ушел
        for ((receiver, _), link) in old {
            let found = self.games.iter().find_map(|g| g.players.get(&receiver));
            if let Some(player) = found {
                player.out.packet(gone(link.uuid));
            }
        }
    }

    /// Забывает метки этого источника: в следующий тик они придут заново.
    pub(super) fn forget_waypoint(&mut self, source: u64) {
        let games = &self.games;
        self.waypoints.links.retain(|&(receiver, from), link| {
            if from != source {
                return true;
            }
            let found = games.iter().find_map(|g| g.players.get(&receiver));
            if let Some(player) = found {
                player.out.packet(gone(link.uuid));
            }
            false
        });
    }
}
