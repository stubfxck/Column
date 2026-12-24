//! Общее у лодок и вагонеток: кто в них сидит и что о них знают клиенты.

use std::collections::{BTreeMap, BTreeSet};

use column_protocol::clientbound::play::{self, EntityData};
use column_worldgen::nbt::Tag;

use super::mobs::{Mob, Mobs};
use super::{Game, Player, chunk_of};
use crate::placement::Pos;

/// На сколько точка посадки игрока выше его ног (`Avatar.DEFAULT_VEHICLE_ATTACHMENT`).
pub(super) const PLAYER_SEAT: f64 = 0.6;

/// Кто сидит: игрок по номеру соединения или существо по номеру сущности.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Rider {
    Player(u64),
    Mob(i32),
}

/// Существа среди седоков.
pub(super) fn mob_riders(riders: &[Rider]) -> impl Iterator<Item = i32> {
    riders.iter().filter_map(|r| match *r {
        Rider::Mob(id) => Some(id),
        Rider::Player(_) => None,
    })
}

/// Что о транспорте уже разослано.
#[derive(Default)]
pub(super) struct Seen {
    pub watchers: BTreeSet<u64>,
    /// Кому уже сказано, что такой-то сидит: зритель и седок.
    shown: BTreeSet<(u64, Rider)>,
    /// Последний разосланный список седоков.
    listed: Vec<i32>,
    sent: ([f64; 3], f32),
    /// Данные сущности сменились.
    pub changed: bool,
}

impl Seen {
    pub(super) fn forget(&mut self, viewer: u64) {
        self.watchers.remove(&viewer);
        let gone = Rider::Player(viewer);
        self.shown.retain(|&(v, r)| v != viewer && r != gone);
    }
}

/// Как транспорт выглядит сейчас.
pub(super) struct Look<'a> {
    pub id: i32,
    pub uuid: u128,
    /// Номер вида сущности.
    pub kind: i32,
    pub position: [f64; 3],
    pub velocity: [f64; 3],
    pub yaw: f32,
    pub on_ground: bool,
    /// Дальше этого по горизонтали не показывают.
    pub range: f64,
    pub data: &'a [EntityData],
    pub riders: &'a [Rider],
    /// Игрок, что двигает транспорт сам: ему положение не шлют.
    pub driver: Option<u64>,
}

/// Забирает из записи пассажиров: кого сервер знает, тех он посадит сам.
pub(super) fn take_passengers(record: &mut Vec<(String, Tag)>) -> Vec<Tag> {
    let found = record.iter().position(|f| f.0 == "Passengers");
    match found.map(|at| record.remove(at).1) {
        Some(Tag::List(list)) => list,
        _ => Vec::new(),
    }
}

/// Возвращает в запись пассажиров, которых посадить не вышло.
pub(super) fn keep_passengers(record: &mut Vec<(String, Tag)>, left: Vec<Tag>) {
    if !left.is_empty() {
        record.push(("Passengers".into(), Tag::List(left)));
    }
}

/// Дописывает в запись транспорта поворот, незнакомые поля и седоков `aboard`.
pub(super) fn with_record(
    mut tag: Tag,
    yaw: f32,
    record: &[(String, Tag)],
    mut aboard: Vec<Tag>,
) -> Tag {
    if let Tag::Compound(fields) = &mut tag {
        for (name, value) in fields.iter_mut() {
            if name == "Rotation" {
                *value = Tag::List(vec![Tag::Float(yaw), Tag::Float(0.0)]);
            }
        }
        for (name, value) in record {
            // незнакомые пассажиры из чужого мира едут вместе со своими
            match value {
                Tag::List(kept) if name == "Passengers" => aboard.extend(kept.iter().cloned()),
                _ => fields.push((name.clone(), value.clone())),
            }
        }
        if !aboard.is_empty() {
            fields.push(("Passengers".into(), Tag::List(aboard)));
        }
    }
    tag
}

/// Досылает зрителям отличия: появление, пропажу, ход, данные и седоков.
pub(super) fn show(
    players: &BTreeMap<u64, Player>,
    mobs: &Mobs,
    limit: i32,
    slot_sent: impl Fn(&Player, column_worldgen::service::ChunkPos) -> bool,
    look: &Look,
    seen: &mut Seen,
) {
    let chunk = chunk_of(look.position);
    let riders: Vec<i32> = look
        .riders
        .iter()
        .filter_map(|&rider| match rider {
            Rider::Player(p) => players.get(&p).map(|p| p.entity_id),
            Rider::Mob(m) => Some(m),
        })
        .collect();
    let now: BTreeSet<u64> = players
        .iter()
        .filter(|(_, p)| {
            let range = look
                .range
                .min(f64::from(p.view_distance.clamp(2, limit) * 16));
            let dx = p.position[0] - look.position[0];
            let dz = p.position[2] - look.position[2];
            !p.won && slot_sent(p, chunk) && dx * dx + dz * dz <= range * range
        })
        .map(|(&viewer, _)| viewer)
        .collect();
    for viewer in seen.watchers.difference(&now) {
        if let Some(other) = players.get(viewer) {
            other.out.packet(play::remove_entities(&[look.id]));
        }
    }
    // кто из зрителей уже видит седоков: раньше этого садить их некого
    let shown: BTreeSet<(u64, Rider)> = now
        .iter()
        .flat_map(|&viewer| {
            look.riders.iter().filter_map(move |&rider| {
                let visible = match rider {
                    Rider::Player(p) => {
                        p == viewer
                            || players
                                .get(&p)
                                .is_some_and(|p| p.watchers.contains(&viewer))
                    }
                    Rider::Mob(m) => mobs.get(&m).is_some_and(|m| m.watchers.contains(&viewer)),
                };
                visible.then_some((viewer, rider))
            })
        })
        .collect();
    let moved = seen.sent != (look.position, look.yaw);
    for viewer in &now {
        let Some(other) = players.get(viewer) else {
            continue;
        };
        let known = seen.watchers.contains(viewer);
        if !known {
            other.out.packet(play::add_entity(&play::AddEntity {
                entity_id: look.id,
                uuid: look.uuid,
                kind: look.kind,
                position: look.position,
                velocity: look.velocity,
                pitch: 0,
                yaw: super::entities::angle(look.yaw),
                head_yaw: 0,
                data: 0,
            }));
        }
        if known && moved && look.driver != Some(*viewer) {
            other.out.packet(play::entity_position_sync(
                look.id,
                look.position,
                look.velocity,
                (look.yaw, 0.0),
                look.on_ground,
            ));
        }
        if !known || seen.changed {
            other.out.packet(play::set_entity_data(look.id, look.data));
        }
        let span = (*viewer, Rider::Player(0))..=(*viewer, Rider::Mob(i32::MAX));
        let fresh = shown.range(span.clone());
        let told = seen.shown.range(span);
        // список меняется у всех, а новому зрителю седока шлется, когда тот ему виден
        if (known && seen.listed != riders) || !fresh.eq(told) {
            other.out.packet(play::set_passengers(look.id, &riders));
        }
    }
    seen.shown = shown;
    seen.listed = riders;
    seen.sent = (look.position, look.yaw);
    seen.watchers = now;
    seen.changed = false;
}

impl Game<'_> {
    /// Отмечает слезшим и ставит существо на `landing`; обратно оно какое-то время не садится.
    /// Игрока переносит тот, кто его ссадил.
    pub(super) fn put_ashore(&mut self, rider: Rider, landing: [f64; 3]) {
        match rider {
            Rider::Player(id) => {
                if let Some(player) = self.players.get_mut(&id) {
                    player.riding = None;
                }
            }
            Rider::Mob(entity) => {
                let Some(mut mob) = self.mobs.remove(&entity) else {
                    return;
                };
                mob.riding = None;
                mob.boarding = 60;
                mob.seat_at(landing, mob.yaw());
                self.mobs.insert(entity, mob);
            }
        }
    }

    /// Сдвиг лодки или вагонетки за тик.
    pub(super) fn vehicle_motion(&self, vehicle: i32) -> [f64; 3] {
        let cart = self.carts.get(&vehicle).map(|c| c.motion.velocity);
        cart.or_else(|| self.boats.get(&vehicle).map(|b| b.velocity()))
            .unwrap_or_default()
    }

    /// Выбивает существо, взятое из списка, из лодки или вагонетки.
    pub(super) fn throw_off(&mut self, entity: i32, mob: &mut Mob) {
        let Some(vehicle) = mob.riding.take() else {
            return;
        };
        mob.boarding = 60;
        let gone = Rider::Mob(entity);
        if let Some(cart) = self.carts.get_mut(&vehicle) {
            cart.riders.retain(|&r| r != gone);
            cart.seen.changed = true;
            self.sync_cart(vehicle);
        } else if let Some(boat) = self.boats.get_mut(&vehicle) {
            boat.empty_seat(gone);
            self.sync_boat(vehicle);
        }
    }

    /// Транспорт выгружается вместе с чанком: седоки уходят с ним.
    pub(super) fn leave_vehicle(
        &mut self,
        entity: i32,
        riders: &[Rider],
        watchers: &BTreeSet<u64>,
    ) {
        for &rider in riders {
            match rider {
                Rider::Player(p) => {
                    if let Some(player) = self.players.get_mut(&p) {
                        player.riding = None;
                    }
                }
                Rider::Mob(m) => {
                    if let Some(mob) = self.mobs.remove(&m) {
                        self.send_to_all(&mob.watchers, &play::remove_entities(&[m]));
                    }
                }
            }
        }
        self.send_to_all(watchers, &play::remove_entities(&[entity]));
    }

    /// `getBlockFloorHeight`: на какой высоте клетки можно стоять.
    pub(super) fn floor_of(&self, (x, y, z): Pos) -> Option<f64> {
        let data = &self.shared.world.blocks;
        let top = |pos: Pos| {
            let boxes = data.collision.boxes(self.block(pos), pos);
            boxes.iter().map(|b| b[4]).reduce(f64::max)
        };
        let height = top((x, y, z)).or_else(|| Some(top((x, y - 1, z))? - 1.0))?;
        (height < 1.0).then_some(height)
    }

    /// Седок едет вместе с транспортом: чанки грузятся вокруг игрока.
    pub(super) fn carry(&mut self, rider: Rider, position: [f64; 3], yaw: f32) {
        let id = match rider {
            Rider::Player(id) => id,
            Rider::Mob(entity) => {
                // место в сетке меняется только переносом
                if let Some(mut mob) = self.mobs.remove(&entity) {
                    mob.seat_at(position, yaw);
                    self.mobs.insert(entity, mob);
                }
                return;
            }
        };
        let Some(player) = self.players.get_mut(&id) else {
            return;
        };
        let moved = chunk_of(position) != chunk_of(player.position);
        player.position = position;
        player.vitals.fall = 0.0;
        if moved {
            // как при ходьбе: чанки по новому месту уходят сразу
            self.update_view(id);
            if let Some(player) = self.players.get_mut(&id) {
                let batch = player.tracker.next_batch_now();
                super::send_batch(player, &self.slots, &batch);
            }
        }
    }
}
