//! Игроки друг для друга: появление и исчезновение, движение, голова, поза, вещи в руках и взмахи,
//! по правилам `ServerEntity` и `ChunkMap.TrackedEntity`.

use std::collections::BTreeSet;

use column_protocol::clientbound::play::{self, EntityData};
use column_protocol::item::ItemStack;

use super::{Game, Player, actions, chunk_of};
use crate::items::Stack;
use crate::placement::Pos;

/// Дальность, с которой виден игрок (`EntityType.PLAYER`), в блоках.
const RANGE: i32 = 32 * 16;
/// Движение игрока рассылается раз в два тика (`updateInterval`).
const INTERVAL: i64 = 2;
/// После стольких рассылок смещениями место передается целиком.
const RESYNC_AFTER: u32 = 400;
/// Квадрат наименьшего смещения, о котором стоит сообщать.
const TOLERANCE: f64 = 7.629_394_5e-6;
const ON_FIRE: u8 = 0x01;
const CROUCHING: u8 = 0x02;
const SPRINTING: u8 = 0x08;
const GLIDING: u8 = 0x80;
const POSE_STANDING: i32 = 0;
const POSE_GLIDING: i32 = 1;
const POSE_SLEEPING: i32 = 2;
const POSE_SPINNING: i32 = 4;
const POSE_CROUCHING: i32 = 5;
/// Погибшего зрители видят еще столько тиков (`tickDeath`).
const DYING: u32 = 20;
/// `HumanoidArm.RIGHT`, значение по умолчанию.
const RIGHT_HAND: i32 = 1;

/// Вещи на игроке по порядку `EquipmentSlot`: главная и вторая рука, ступни, ноги, грудь, голова.
pub(super) type Gear = [Option<Stack>; 6];

/// Что об игроке уже разослано: зрители получают отличия от этого, новый зритель все сразу.
pub(super) struct Sent {
    position: [f64; 3],
    yaw: u8,
    pitch: u8,
    on_ground: bool,
    flags: u8,
    pose: i32,
    bed: Option<Pos>,
    skin_parts: u8,
    main_hand: i32,
    living: u8,
    health: f32,
    haze: super::effects::Haze,
    gear: Gear,
    since_sync: u32,
}

impl Sent {
    pub(super) fn new(position: [f64; 3], skin_parts: u8, main_hand: i32) -> Self {
        Self {
            position,
            yaw: 0,
            pitch: 0,
            on_ground: false,
            flags: 0,
            pose: POSE_STANDING,
            bed: None,
            skin_parts,
            main_hand,
            living: 0,
            health: 20.0,
            haze: (Vec::new(), false),
            gear: std::array::from_fn(|_| None),
            since_sync: 0,
        }
    }
}

/// `Mth.packDegrees`.
pub(super) fn angle(degrees: f32) -> u8 {
    (degrees * 256.0 / 360.0).floor() as i32 as u8
}

/// `VecDeltaCodec`: смещение в долях `1/4096` блока, если помещается в 16 бит.
pub(super) fn delta(from: [f64; 3], to: [f64; 3]) -> Option<[i16; 3]> {
    let encode = |v: f64| (v * 4096.0).round() as i64;
    let mut out = [0; 3];
    for axis in 0..3 {
        out[axis] = i16::try_from(encode(to[axis]) - encode(from[axis])).ok()?;
    }
    Some(out)
}

pub(super) fn flags(player: &Player) -> u8 {
    let mut flags = 0;
    if player.vitals.on_fire() {
        flags |= ON_FIRE;
    }
    if player.sneaking {
        flags |= CROUCHING;
    }
    if player.sprinting {
        flags |= SPRINTING;
    }
    if player.gliding {
        flags |= GLIDING;
    }
    flags | player.vitals.aura
}

/// Занята ли рука едой, щитом или луком и какая, и крутится ли игрок.
fn living(player: &Player) -> u8 {
    let spinning = if player.combat.spin.is_some() {
        0x04
    } else {
        0
    };
    spinning | hand(player)
}

fn hand(player: &Player) -> u8 {
    match player.vitals.eating {
        Some(eating) if eating.slot == actions::OFFHAND => 0x03,
        Some(_) => 0x01,
        None => match player.combat.raised_hand() {
            Some(true) => 0x03,
            Some(false) => 0x01,
            None => match (&player.combat.drawing, &player.combat.charging) {
                (Some(draw), _) if draw.slot == actions::OFFHAND => 0x03,
                (None, Some(spear)) if spear.slot == actions::OFFHAND => 0x03,
                (None, None) => 0,
                _ => 0x01,
            },
        },
    }
}

pub(super) fn pose(player: &Player) -> i32 {
    if player.lying() {
        POSE_SLEEPING
    } else if player.gliding {
        POSE_GLIDING
    } else if player.combat.spin.is_some() {
        POSE_SPINNING
    } else if player.crouching() {
        POSE_CROUCHING
    } else {
        POSE_STANDING
    }
}

/// Отличаются ли поля данных от разосланных (`SynchedEntityData.isDirty`).
fn dirty_data(player: &Player) -> bool {
    let sent = &player.sent;
    flags(player) != sent.flags
        || pose(player) != sent.pose
        || player.sleep.bed != sent.bed
        || player.skin_parts != sent.skin_parts
        || player.main_hand != sent.main_hand
        || living(player) != sent.living
        || player.vitals.health != sent.health
        || player.vitals.haze != sent.haze
}

/// Ячейки инвентаря в порядке `EquipmentSlot`.
pub(super) fn gear_slots(player: &Player) -> [usize; 6] {
    // броня в окне инвентаря идет сверху вниз: голова 5, грудь 6, ноги 7, ступни 8
    [actions::HOTBAR + player.held, actions::OFFHAND, 8, 7, 6, 5]
}

pub(super) fn gear(player: &Player) -> Gear {
    gear_slots(player).map(|slot| player.inventory[slot].clone())
}

/// Пакет с ячейками, отмеченными в `wanted`, если такие есть.
fn equipment(id: i32, gear: &Gear, wanted: impl Fn(usize) -> bool) -> Option<Vec<u8>> {
    let slots: Vec<(u8, Option<ItemStack>)> = (0..gear.len())
        .filter(|&s| wanted(s))
        .map(|s| (s as u8, gear[s].as_ref().map(Stack::wire)))
        .collect();
    (!slots.is_empty()).then(|| play::set_equipment(id, &slots))
}

/// Вещи сравниваются каждый тик (`LivingEntity.detectEquipmentUpdates`).
fn gear_changes(player: &mut Player) -> Option<Vec<u8>> {
    let now = gear(player);
    let sent = &mut player.sent;
    let packet = equipment(player.entity_id, &now, |s| now[s] != sent.gear[s]);
    sent.gear = now;
    packet
}

/// Движение, поворот и поля данных с прошлой рассылки; `Sent` приходит в соответствие с ними.
fn changes(player: &mut Player, tick: i64) -> Vec<Vec<u8>> {
    let id = player.entity_id;
    let mut packets = Vec::new();
    let (now_flags, now_pose) = (flags(player), pose(player));
    let (now_living, now_health) = (living(player), player.vitals.health);
    let (yaw, pitch) = (angle(player.rotation.0), angle(player.rotation.1));
    let sent = &mut player.sent;

    let turned = yaw != sent.yaw || pitch != sent.pitch;
    let square: f64 = (0..3)
        .map(|a| (player.position[a] - sent.position[a]).powi(2))
        .sum();
    let moved = square >= TOLERANCE || tick % 60 == 0;
    sent.since_sync += 1;
    let step = delta(sent.position, player.position);
    let sync =
        step.is_none() || sent.since_sync > RESYNC_AFTER || sent.on_ground != player.on_ground;
    if sync {
        sent.since_sync = 0;
        packets.push(play::entity_position_sync(
            id,
            player.position,
            [0.0; 3],
            player.rotation,
            player.on_ground,
        ));
    } else if moved || turned {
        packets.push(play::move_entity(
            id,
            step.filter(|_| moved),
            turned.then_some((yaw, pitch)),
            player.on_ground,
        ));
    }
    if sync || moved {
        sent.position = player.position;
    }
    if yaw != sent.yaw {
        packets.push(play::rotate_head(id, yaw));
    }
    (sent.yaw, sent.pitch, sent.on_ground) = (yaw, pitch, player.on_ground);

    let mut data = Vec::new();
    if now_flags != sent.flags {
        sent.flags = now_flags;
        data.push(EntityData::SharedFlags(now_flags));
    }
    if now_pose != sent.pose {
        sent.pose = now_pose;
        data.push(EntityData::Pose(now_pose));
    }
    if player.sleep.bed != sent.bed {
        sent.bed = player.sleep.bed;
        data.push(EntityData::SleepingPos(sent.bed));
    }
    if player.skin_parts != sent.skin_parts {
        sent.skin_parts = player.skin_parts;
        data.push(EntityData::SkinParts(sent.skin_parts));
    }
    if player.main_hand != sent.main_hand {
        sent.main_hand = player.main_hand;
        data.push(EntityData::MainHand(sent.main_hand));
    }
    if now_living != sent.living {
        sent.living = now_living;
        data.push(EntityData::Living(now_living));
    }
    if now_health != sent.health {
        sent.health = now_health;
        data.push(EntityData::Health(now_health));
    }
    if player.vitals.haze != sent.haze {
        sent.haze = player.vitals.haze.clone();
        data.push(EntityData::EffectParticles(sent.haze.0.clone()));
        data.push(EntityData::EffectAmbient(sent.haze.1));
    }
    if !data.is_empty() {
        packets.push(play::set_entity_data(id, &data));
    }
    packets
}

/// Пакеты, которыми игрок появляется у зрителя: клиент применяет их за один тик.
fn pairing(player: &Player, kind: i32) -> Vec<Vec<u8>> {
    let sent = &player.sent;
    let id = player.entity_id;
    let mut packets = vec![
        play::bundle_delimiter(),
        play::add_entity(&play::AddEntity {
            entity_id: id,
            uuid: player.uuid,
            kind,
            position: sent.position,
            velocity: [0.0; 3],
            pitch: sent.pitch,
            yaw: sent.yaw,
            head_yaw: sent.yaw,
            data: 0,
        }),
    ];
    let mut data = Vec::new();
    if sent.flags != 0 {
        data.push(EntityData::SharedFlags(sent.flags));
    }
    if sent.pose != POSE_STANDING {
        data.push(EntityData::Pose(sent.pose));
    }
    if sent.bed.is_some() {
        data.push(EntityData::SleepingPos(sent.bed));
    }
    if sent.skin_parts != 0 {
        data.push(EntityData::SkinParts(sent.skin_parts));
    }
    if sent.main_hand != RIGHT_HAND {
        data.push(EntityData::MainHand(sent.main_hand));
    }
    if sent.living != 0 {
        data.push(EntityData::Living(sent.living));
    }
    if !sent.haze.0.is_empty() {
        data.push(EntityData::EffectParticles(sent.haze.0.clone()));
        data.push(EntityData::EffectAmbient(sent.haze.1));
    }
    // клиент считает новую сущность едва живой, пока не скажут иное
    data.push(EntityData::Health(sent.health));
    if !data.is_empty() {
        packets.push(play::set_entity_data(id, &data));
    }
    packets.extend(equipment(id, &sent.gear, |s| sent.gear[s].is_some()));
    packets.push(play::bundle_delimiter());
    packets
}

impl Player {
    /// Поза приседания (`Player.getDesiredPose`): клавиша зажата и игрок не летит.
    pub(super) fn crouching(&self) -> bool {
        self.sneaking && !self.flying
    }

    pub(super) fn lying(&self) -> bool {
        self.sleep.bed.is_some()
    }

    /// Ширина и высота по позе (`Player.getDimensions`); в ванили они одинарной точности.
    pub(super) fn size(&self) -> (f64, f64) {
        let (width, height): (f32, f32) = if self.lying() {
            (0.2, 0.2)
        } else if self.gliding {
            (0.6, 0.6)
        } else if self.crouching() {
            (0.6, 1.5)
        } else {
            (0.6, 1.8)
        };
        (f64::from(width), f64::from(height))
    }

    pub(super) fn eye_height(&self) -> f64 {
        if self.lying() {
            0.2
        } else if self.gliding {
            0.4
        } else if self.crouching() {
            1.27
        } else {
            1.62
        }
    }
}

impl Game<'_> {
    /// Кто сейчас должен видеть игрока `id`: у кого есть его чанк и кто достаточно близко.
    fn watchers_of(&self, id: u64) -> BTreeSet<u64> {
        let gone = |p: &&Player| p.won || p.vitals.dead.is_some_and(|t| t >= DYING);
        let Some(target) = self.players.get(&id).filter(|p| !gone(p)) else {
            return BTreeSet::new();
        };
        let chunk = chunk_of(target.position);
        let limit = self.shared.config.view_distance.max(2);
        self.players
            .iter()
            .filter(|&(&viewer, p)| {
                let view = p.view_distance.clamp(2, limit);
                let range = f64::from(RANGE.min(view * 16));
                let dx = p.position[0] - target.position[0];
                let dz = p.position[2] - target.position[2];
                let near = dx * dx + dz * dz <= range * range;
                viewer != id && !p.won && p.tracker.has_sent(chunk) && near
            })
            .map(|(&viewer, _)| viewer)
            .collect()
    }

    /// Раз в тик: кто кого видит и что изменилось.
    pub(super) fn sync_players(&mut self) {
        let kind = self.shared.player_type;
        let ids: Vec<u64> = self.players.keys().copied().collect();
        for id in ids {
            let now = self.watchers_of(id);
            let tick = self.game_time;
            let Some(player) = self.players.get_mut(&id) else {
                continue;
            };
            let before = std::mem::take(&mut player.watchers);
            // раз в два тика, а при изменении полей данных сразу
            let mut packets = if tick % INTERVAL == 0 || dirty_data(player) {
                changes(player, tick)
            } else {
                Vec::new()
            };
            packets.extend(gear_changes(player));
            let entity = player.entity_id;
            let arrived = now.iter().any(|viewer| !before.contains(viewer));
            let appear = if arrived {
                pairing(player, kind)
            } else {
                Vec::new()
            };
            player.watchers = now.clone();
            for viewer in now.union(&before) {
                let Some(other) = self.players.get(viewer) else {
                    continue;
                };
                let sent: &[Vec<u8>] = match (before.contains(viewer), now.contains(viewer)) {
                    (true, true) => &packets,
                    (false, _) => &appear,
                    (true, false) => {
                        other.out.packet(play::remove_entities(&[entity]));
                        continue;
                    }
                };
                for packet in sent {
                    other.out.packet(packet.clone());
                }
            }
        }
    }

    /// Пакет зрителям игрока.
    pub(super) fn send_to_watchers(&self, id: u64, packet: &[u8]) {
        let Some(player) = self.players.get(&id) else {
            return;
        };
        for viewer in &player.watchers {
            if let Some(other) = self.players.get(viewer) {
                other.out.packet(packet.to_vec());
            }
        }
    }

    /// Убирает ушедшего у всех: и как сущность, и как зрителя.
    pub(super) fn forget_player(&mut self, id: u64, gone: &Player) {
        let packet = play::remove_entities(&[gone.entity_id]);
        for viewer in &gone.watchers {
            if let Some(other) = self.players.get(viewer) {
                other.out.packet(packet.clone());
            }
        }
        for other in self.players.values_mut() {
            other.watchers.remove(&id);
        }
        // клиент ушедшего или возродившегося всех забыл: в прежних списках его быть не должно,
        // иначе вещи ему больше не покажутся
        for (_, item) in self.drops.iter_mut() {
            item.watchers.remove(&id);
        }
        for (_, decor) in self.decor.iter_mut() {
            decor.forget(id);
        }
        self.forget_boats(id);
        self.forget_carts(id);
        for (_, orb) in self.orbs.iter_mut() {
            orb.watchers.remove(&id);
        }
        for lit in self.tnt.values_mut() {
            lit.watchers.remove(&id);
        }
        for thrown in &mut self.falling {
            thrown.watchers.remove(&id);
        }
        for (_, mob) in self.mobs.iter_mut() {
            mob.watchers.remove(&id);
        }
    }
}
