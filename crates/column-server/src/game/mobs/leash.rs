//! Поводки и бирки: `Leashable`, узел на заборе `LeashFenceKnotEntity`, `NameTagItem`.

use std::collections::{BTreeMap, BTreeSet};

use column_protocol::clientbound::play;
use column_worldgen::nbt::Tag;
use column_worldgen::random::Random;

use super::{Mob, Wish, cell, squared};
use crate::game::actions::{HOTBAR, OFFHAND};
use crate::game::containers::SEEN;
use crate::game::fight::{uuid_of, uuid_tag};
use crate::game::{Game, chunk_of};
use crate::mobs::Kind;
use crate::placement::{self, Pos};
use crate::rules::Rule;

/// Дальше поводок рвется, ближе тянет пружиной, совсем близко существо идет само.
const SNAP: f64 = 12.0;
const SLACK: f64 = 6.0;
/// Ближе этого существо на поводке стоит.
const HEEL: f64 = 2.0;
/// Высота и ширина узла на заборе.
const KNOT_HEIGHT: f64 = 0.5;
const KNOT_WIDTH: f64 = 0.375;
/// Прочность узла проверяется раз в сто тиков.
const KNOT_CHECK: i32 = 100;
/// Столько тиков записанный в файле поводок ждет своего хозяина.
const RESTORE: i32 = 100;
/// `SoundSource.NEUTRAL`.
const NEUTRAL_SOUNDS: i32 = 6;

/// За кого держится поводок.
#[derive(Clone, Copy, PartialEq)]
pub(in crate::game) enum Holder {
    /// Игрок по UUID: в другом измерении его не видно, но поводок цел.
    Player(u128),
    /// Номер и UUID другого существа.
    Mob(i32, u128),
    Knot(Pos),
    /// Прочитано из файла: хозяин с таким UUID еще не найден.
    Saved(u128),
}

#[derive(Clone, Copy)]
pub(in crate::game) struct Leash {
    pub holder: Holder,
    /// Крутящий момент от пружины.
    momentum: f64,
    /// Сколько тиков прошло с загрузки.
    waited: i32,
}

impl Leash {
    pub fn new(holder: Holder) -> Self {
        Self {
            holder,
            momentum: 0.0,
            waited: 0,
        }
    }
}

/// Запись поводка: UUID хозяина или клетка узла.
pub(super) fn write(leash: Leash) -> Tag {
    let uuid = match leash.holder {
        Holder::Knot((x, y, z)) => return Tag::IntArray(vec![x, y, z]),
        Holder::Player(uuid) | Holder::Mob(_, uuid) | Holder::Saved(uuid) => uuid,
    };
    Tag::Compound(vec![("UUID".into(), uuid_tag(uuid))])
}

pub(super) fn read(tag: &Tag) -> Option<Leash> {
    let holder = match tag {
        Tag::IntArray(at) if at.len() == 3 => Holder::Knot((at[0], at[1], at[2])),
        _ => Holder::Saved(tag.get("UUID").and_then(uuid_of)?),
    };
    Some(Leash::new(holder))
}

/// Узел на заборе.
pub(in crate::game) struct Knot {
    id: i32,
    uuid: u128,
    age: i32,
    watchers: BTreeSet<u64>,
}

pub(in crate::game) type Knots = BTreeMap<Pos, Knot>;

fn knot_position((x, y, z): Pos) -> [f64; 3] {
    [f64::from(x) + 0.5, f64::from(y) + 0.375, f64::from(z) + 0.5]
}

/// `Vec3.yRot`.
fn turned([x, y, z]: [f64; 3], radians: f64) -> [f64; 3] {
    let (sin, cos) = radians.sin_cos();
    [x * cos + z * sin, y, z * cos - x * sin]
}

fn length(v: [f64; 3]) -> f64 {
    v.iter().map(|a| a * a).sum::<f64>().sqrt()
}

/// Где сейчас тот, кто держит поводок: ноги, ширина, высота и скорость.
struct Grip {
    position: [f64; 3],
    width: f64,
    height: f64,
    velocity: [f64; 3],
}

/// Можно ли взять на поводок (`canBeLeashed`).
pub(in crate::game) fn leashable(kind: &Kind) -> bool {
    let name = kind.name.trim_start_matches("minecraft:");
    if matches!(name, "hoglin" | "zoglin") {
        return true;
    }
    !kind.monster
        && !matches!(
            name,
            "turtle"
                | "panda"
                | "villager"
                | "wandering_trader"
                | "bat"
                | "cod"
                | "salmon"
                | "pufferfish"
                | "tropical_fish"
                | "tadpole"
        )
}

impl Game<'_> {
    fn grip(&self, holder: Holder) -> Option<Grip> {
        match holder {
            Holder::Player(uuid) => {
                let player = self.players.get(&self.player_by_uuid(uuid)?)?;
                let (width, height) = player.size();
                Some(Grip {
                    position: player.position,
                    width,
                    height,
                    velocity: player.combat.movement(),
                })
            }
            Holder::Mob(id, _) => {
                let mob = self.mobs.get(&id)?;
                let kind = self.shared.kinds.get(mob.kind);
                let (min, max) = mob.bounds(kind);
                Some(Grip {
                    position: mob.position,
                    width: max[0] - min[0],
                    height: max[1] - min[1],
                    velocity: mob.velocity,
                })
            }
            Holder::Knot(pos) => Some(Grip {
                position: knot_position(pos),
                width: KNOT_WIDTH,
                height: KNOT_HEIGHT,
                velocity: [0.0; 3],
            }),
            Holder::Saved(_) => None,
        }
    }

    /// Расстояние между серединами (`leashDistanceTo`).
    fn leash_length(mob: &Mob, kind: &Kind, grip: &Grip) -> f64 {
        let (min, max) = mob.bounds(kind);
        let own = (min[1] + max[1]) / 2.0;
        let theirs = grip.position[1] + grip.height / 2.0;
        length([
            grip.position[0] - mob.position[0],
            theirs - own,
            grip.position[2] - mob.position[2],
        ])
    }

    /// Находит хозяина записанного в файле поводка; `false`, когда ждать больше нечего.
    fn restore_leash(&mut self, mob: &mut Mob) -> bool {
        let Some(leash) = mob.leash.as_mut() else {
            return true;
        };
        let Holder::Saved(uuid) = leash.holder else {
            return true;
        };
        leash.waited += 1;
        if self.player_by_uuid(uuid).is_some() {
            leash.holder = Holder::Player(uuid);
        } else if let Some((&id, _)) = self.mobs.iter().find(|(_, m)| m.uuid == uuid) {
            leash.holder = Holder::Mob(id, uuid);
        }
        leash.waited <= RESTORE
    }

    /// Снимает поводок; `item` выпадает, если разрешены вещи от сущностей.
    pub(super) fn drop_leash(&mut self, mob: &mut Mob, item: bool) {
        if mob.leash.take().is_none() {
            return;
        }
        mob.brain.heel = None;
        if item && self.shared.rules.on(Rule::EntityDrops) {
            self.drop_lead(mob.position);
        }
    }

    fn drop_lead(&mut self, position: [f64; 3]) {
        if let Ok(lead) = self.shared.registries.id("item", "minecraft:lead") {
            // `spawnAtLocation`: у ног существа, с обычной паузой перед подбором
            let mut side = || self.random.next_double() * 0.2 - 0.1;
            let velocity = [side(), 0.2, side()];
            self.drop_item(position, velocity, crate::items::Stack::new(lead, 1), 10);
        }
    }

    /// Тик поводка: порвать, подтянуть пружиной или велеть идти следом.
    pub(super) fn tick_leash(&mut self, mob: &mut Mob, kind: &Kind) {
        let Some(leash) = mob.leash else {
            return;
        };
        if !self.restore_leash(mob) || !mob.alive() || mob.riding.is_some() {
            return self.drop_leash(mob, true);
        }
        let holder = mob.leash.map_or(leash.holder, |l| l.holder);
        if let Holder::Mob(id, _) = holder
            && !self.mobs.get(&id).is_some_and(Mob::alive)
        {
            return self.drop_leash(mob, true);
        }
        if let Holder::Player(uuid) = holder
            && let Some(player) = self
                .player_by_uuid(uuid)
                .and_then(|id| self.players.get(&id))
            && (!player.vitals.alive() || player.game_mode == crate::game::survival::SPECTATOR)
        {
            return self.drop_leash(mob, true);
        }
        let Some(grip) = self.grip(holder) else {
            // хозяин в другом измерении или еще не нашелся
            mob.brain.heel = None;
            return;
        };
        let distance = Self::leash_length(mob, kind, &grip);
        if distance > SNAP {
            self.sound_from(
                grip.position,
                "minecraft:item.lead.break",
                NEUTRAL_SOUNDS,
                1.0,
                1.0,
                None,
            );
            return self.drop_leash(mob, true);
        }
        let width = {
            let (min, max) = mob.bounds(kind);
            max[0] - min[0]
        };
        let pulled = distance > SLACK - grip.width - width && self.spring(mob, kind, &grip);
        mob.brain.heel = None;
        if !pulled {
            // `closeRangeLeashBehaviour`: подойти на два блока
            let delta: [f64; 3] = std::array::from_fn(|a| grip.position[a] - mob.position[a]);
            let apart = length(delta);
            let step = (apart - HEEL).max(0.0) / apart.max(1.0e-6);
            let goal = std::array::from_fn(|a| mob.position[a] + delta[a] * step);
            mob.brain.heel = Some(goal);
        }
        if let Some(leash) = mob.leash.as_mut() {
            mob.yaw = (f64::from(mob.yaw) - leash.momentum) as f32;
            let friction = if mob.on_ground {
                let friction = self.friction(mob.position);
                f64::from(friction * 0.91)
            } else {
                0.91
            };
            leash.momentum *= friction;
        }
    }

    /// Натянутый поводок тянет как пружина (`checkElasticInteractions`).
    fn spring(&mut self, mob: &mut Mob, kind: &Kind, grip: &Grip) -> bool {
        let (min, max) = mob.bounds(kind);
        let (width, height) = (max[0] - min[0], max[1] - min[1]);
        let yaw = f64::from(mob.yaw).to_radians();
        let lever = turned([0.0, 0.5 * height, 0.5 * width], -yaw);
        let own: [f64; 3] = std::array::from_fn(|a| mob.position[a] + lever[a]);
        let mut pivot = grip.position;
        pivot[1] += 0.5 * grip.height;
        let between: [f64; 3] = std::array::from_fn(|a| pivot[a] - own[a]);
        let distance = length(between);
        if distance < SLACK {
            return false;
        }
        let mut force = between.map(|v| v / distance * (distance - SLACK));
        let torque = lever[2] * force[0] - lever[0] * force[2];
        let along: f64 = (0..3).map(|a| mob.velocity[a] * force[a]).sum();
        if along >= 0.0 {
            force = force.map(|v| v * f64::from(0.3f32));
        }
        if let Some(leash) = mob.leash.as_mut() {
            leash.momentum += 10.0 * torque;
        }
        let relative: [f64; 3] = std::array::from_fn(|a| grip.velocity[a] - mob.velocity[a]);
        let elasticity = [0.8, 0.2, 0.8];
        for axis in 0..3 {
            mob.velocity[axis] += force[axis] * elasticity[axis] + relative[axis] * 0.11;
        }
        // `checkFallDistanceAccumulation`
        if mob.velocity[1] > -0.5 && mob.fall > 1.0 {
            mob.fall = 1.0;
        }
        true
    }

    /// Номер сущности, за которую держится поводок, для клиента; ноль это никто.
    pub(super) fn link_of(&self, mob: &Mob) -> i32 {
        match mob.leash.map(|l| l.holder) {
            Some(Holder::Player(uuid)) => self
                .player_by_uuid(uuid)
                .and_then(|id| self.players.get(&id))
                .map_or(0, |p| p.entity_id),
            Some(Holder::Mob(id, _)) => id,
            Some(Holder::Knot(pos)) => self.knots.get(&pos).map_or(0, |k| k.id),
            Some(Holder::Saved(_)) | None => 0,
        }
    }

    /// Существа на поводке у `holder` не дальше 16 блоков от `center` по каждой оси.
    fn leashed_to(&self, holder: Holder, center: [f64; 3]) -> Vec<i32> {
        let low = center.map(|v| v - 16.0);
        let high = center.map(|v| v + 16.0);
        self.mobs
            .around(low, high)
            .into_iter()
            .filter(|id| {
                self.mobs.get(id).is_some_and(|m| {
                    m.leash.is_some_and(|l| l.holder == holder)
                        && (0..3).all(|a| (m.position[a] - center[a]).abs() <= 16.0)
                })
            })
            .collect()
    }

    /// Переводит поводки названных существ к `holder`, если тот достаточно близко.
    fn hand_over(&mut self, mobs: &[i32], holder: Holder) -> bool {
        let Some(grip) = self.grip(holder) else {
            return false;
        };
        let mut any = false;
        for &id in mobs {
            let Some(mob) = self.mobs.get(&id) else {
                continue;
            };
            let kind = self.shared.kinds.get(mob.kind);
            if matches!(holder, Holder::Mob(other, _) if other == id)
                || !leashable(kind)
                || Self::leash_length(mob, kind, &grip) > SNAP
            {
                continue;
            }
            if let Some(mob) = self.mobs.get_mut(&id) {
                mob.leash = Some(Leash::new(holder));
                mob.persistent = true;
                any = true;
            }
        }
        any
    }

    fn leash_sound(&mut self, position: [f64; 3], name: &str) {
        self.sound_from(position, name, NEUTRAL_SOUNDS, 1.0, 1.0, None);
    }

    /// Ножницы режут поводки существа и тех, кто держится за него (`dropAllLeashConnections`).
    fn cut_leashes(&mut self, holder: Holder, own: Option<i32>, center: [f64; 3]) -> bool {
        let mut cut = self.leashed_to(holder, center);
        cut.extend(own.filter(|id| self.mobs.get(id).is_some_and(|m| m.leash.is_some())));
        let any = !cut.is_empty();
        for id in cut {
            if let Some(mut mob) = self.mobs.remove(&id) {
                self.drop_leash(&mut mob, true);
                self.mobs.insert(id, mob);
            }
        }
        any
    }

    /// Щелчок по существу биркой, поводком или ножницами; `true`, если дело было в них.
    pub(super) fn tether(&mut self, id: u64, slot: usize, entity: i32) -> bool {
        let shared = self.shared;
        let Some(player) = self.players.get(&id) else {
            return false;
        };
        let (uuid, sneaking, creative) = (player.uuid, player.sneaking, player.creative());
        let stack = player.inventory[slot].as_ref();
        let item = stack.map(|s| shared.item_table.name(s.item)).unwrap_or("");
        let label = stack.and_then(|s| shared.item_table.custom_name(s));
        let Some(mob) = self.mobs.get(&entity) else {
            return false;
        };
        let kind = shared.kinds.get(mob.kind);
        let (position, grown) = (mob.position, mob.growth >= 0);
        let target = Holder::Mob(entity, mob.uuid);
        let held = mob.leash.map(|l| l.holder);
        let mine = Holder::Player(uuid);
        if item == "minecraft:name_tag"
            && let Some(label) = label
        {
            if let Some(mob) = self.mobs.get_mut(&entity) {
                mob.name = Some(label);
                mob.persistent = true;
            }
            if !creative {
                self.consume(id, slot);
            }
            return true;
        }
        // крадучись передают поводки: все свои цепляются к этому существу
        if sneaking && leashable(kind) && grown {
            let led = self.leashed_to(mine, position);
            if !led.is_empty() && self.hand_over(&led, target) {
                self.leash_sound(position, "minecraft:item.lead.tied");
                return true;
            }
        }
        if item == "minecraft:shears" && self.cut_leashes(target, Some(entity), position) {
            self.sound_at(position, "minecraft:item.shears.snip", 1.0, 1.0, None);
            self.wear(id, slot, 1);
            return true;
        }
        if held == Some(mine) {
            if let Some(mut mob) = self.mobs.remove(&entity) {
                self.drop_leash(&mut mob, !creative);
                self.mobs.insert(entity, mob);
            }
            self.leash_sound(position, "minecraft:item.lead.untied");
            return true;
        }
        if item == "minecraft:lead" && !matches!(held, Some(Holder::Player(_))) && leashable(kind) {
            let (Some(grip), Some(mob)) = (self.grip(mine), self.mobs.get(&entity)) else {
                return false;
            };
            if Self::leash_length(mob, kind, &grip) > SNAP {
                return false;
            }
            if let Some(mut mob) = self.mobs.remove(&entity) {
                self.drop_leash(&mut mob, true);
                mob.leash = Some(Leash::new(mine));
                mob.persistent = true;
                self.mobs.insert(entity, mob);
            }
            self.leash_sound(position, "minecraft:item.lead.tied");
            if !creative {
                self.consume(id, slot);
            }
            return true;
        }
        false
    }

    /// Привязывает своих существ к забору (`LeadItem.bindPlayerMobs`).
    pub(in crate::game) fn tie_to_fence(&mut self, id: u64, pos: Pos, hand: i32) -> bool {
        let shared = self.shared;
        let data = &shared.world.blocks;
        if !placement::tagged(data, "minecraft:fences", self.block(pos)) {
            return false;
        }
        let Some(player) = self.players.get(&id) else {
            return false;
        };
        let slot = match hand {
            0 => HOTBAR + player.held,
            _ => OFFHAND,
        };
        let lead = player.inventory[slot]
            .as_ref()
            .is_some_and(|s| shared.item_table.name(s.item) == "minecraft:lead");
        let full =
            player.inventory[HOTBAR + player.held].is_some() || player.inventory[OFFHAND].is_some();
        if !lead && (hand != 0 || player.sneaking && full) {
            return false;
        }
        let mine = Holder::Player(player.uuid);
        let center = [pos.0, pos.1, pos.2].map(|v| f64::from(v) + 0.5);
        let led = self.leashed_to(mine, center);
        if led.is_empty() {
            return false;
        }
        let fresh = !self.knots.contains_key(&pos);
        self.knot(pos);
        if !self.hand_over(&led, Holder::Knot(pos)) {
            if fresh {
                self.knots.remove(&pos);
            }
            return false;
        }
        self.leash_sound(knot_position(pos), "minecraft:item.lead.tied");
        true
    }

    /// Узел на этом заборе, при нужде новый.
    fn knot(&mut self, pos: Pos) {
        if !self.knots.contains_key(&pos) {
            let knot = Knot {
                id: self.shared.entity_id(),
                uuid: self.new_uuid(),
                age: 0,
                watchers: BTreeSet::new(),
            };
            self.knots.insert(pos, knot);
        }
    }

    fn knot_at(&self, entity: i32) -> Option<Pos> {
        let found = self.knots.iter().find(|(_, k)| k.id == entity);
        found.map(|(&pos, _)| pos)
    }

    /// Щелчок по узлу: привязать своих или забрать привязанных.
    pub(in crate::game) fn use_knot(&mut self, id: u64, entity: i32, hand: i32) -> bool {
        let Some(pos) = self.knot_at(entity) else {
            return false;
        };
        let Some(player) = self.players.get(&id) else {
            return true;
        };
        let slot = match hand {
            0 => HOTBAR + player.held,
            _ => OFFHAND,
        };
        let (uuid, sneaking, feet) = (player.uuid, player.sneaking, player.position);
        let item = player.inventory[slot]
            .as_ref()
            .map(|s| self.shared.item_table.name(s.item))
            .unwrap_or("");
        let center = knot_position(pos);
        if player.game_mode == crate::game::survival::SPECTATOR || squared(feet, center) > 36.0 {
            return true;
        }
        if item == "minecraft:shears" && self.cut_leashes(Holder::Knot(pos), None, center) {
            self.sound_at(center, "minecraft:item.shears.snip", 1.0, 1.0, None);
            self.wear(id, slot, 1);
            return true;
        }
        let mine = Holder::Player(uuid);
        let led = self.leashed_to(mine, feet);
        let mut done = self.hand_over(&led, Holder::Knot(pos));
        if !done && !sneaking {
            let tied = self.leashed_to(Holder::Knot(pos), center);
            done = self.hand_over(&tied, mine);
        }
        if done {
            self.leash_sound(center, "minecraft:item.lead.tied");
        }
        true
    }

    /// Удар сбивает узел, и поводки падают.
    pub(in crate::game) fn hit_knot(&mut self, id: u64, entity: i32) -> bool {
        let Some(pos) = self.knot_at(entity) else {
            return false;
        };
        let allowed = self.players.get(&id).is_some_and(|p| {
            p.game_mode != crate::game::survival::SPECTATOR
                && squared(p.position, knot_position(pos)) <= 36.0
        });
        if allowed {
            self.break_knot(pos);
        }
        true
    }

    fn break_knot(&mut self, pos: Pos) {
        let center = knot_position(pos);
        self.leash_sound(center, "minecraft:item.lead.untied");
        self.cut_leashes(Holder::Knot(pos), None, center);
        if let Some(knot) = self.knots.remove(&pos) {
            self.send_to_all(&knot.watchers, &play::remove_entities(&[knot.id]));
        }
    }

    /// Узлы без поводков пропадают, узлы без забора отпускают всех, новые видят игроки.
    pub(super) fn tick_knots(&mut self) {
        let mut held = BTreeSet::new();
        for (_, mob) in self.mobs.iter() {
            if let Some(Holder::Knot(pos)) = mob.leash.map(|l| l.holder) {
                held.insert(pos);
            }
        }
        // узел из файла появляется вместе с первым привязанным
        for &pos in &held {
            self.knot(pos);
        }
        let all: Vec<Pos> = self.knots.keys().copied().collect();
        for pos in all {
            if !held.contains(&pos) {
                if let Some(knot) = self.knots.remove(&pos) {
                    self.send_to_all(&knot.watchers, &play::remove_entities(&[knot.id]));
                }
                continue;
            }
            let Some(knot) = self.knots.get_mut(&pos) else {
                continue;
            };
            knot.age += 1;
            let chunk = chunk_of([f64::from(pos.0), 0.0, f64::from(pos.2)]);
            let loaded = self.slots.get(&chunk).is_some_and(|s| s.chunk.is_some());
            if knot.age % KNOT_CHECK == 0 && loaded {
                let data = &self.shared.world.blocks;
                if !placement::tagged(data, "minecraft:fences", self.block(pos)) {
                    self.break_knot(pos);
                    continue;
                }
            }
            self.sync_knot(pos);
        }
    }

    fn sync_knot(&mut self, pos: Pos) {
        let center = knot_position(pos);
        let chunk = chunk_of(center);
        let now: BTreeSet<u64> = self
            .players
            .iter()
            .filter(|(_, p)| {
                let dx = p.position[0] - center[0];
                let dz = p.position[2] - center[2];
                !p.won && p.tracker.has_sent(chunk) && dx * dx + dz * dz <= SEEN * SEEN
            })
            .map(|(&viewer, _)| viewer)
            .collect();
        let Some(knot) = self.knots.get_mut(&pos) else {
            return;
        };
        let Ok(kind) = self
            .shared
            .registries
            .id("entity_type", "minecraft:leash_knot")
        else {
            return;
        };
        for viewer in knot.watchers.difference(&now) {
            if let Some(other) = self.players.get(viewer) {
                other.out.packet(play::remove_entities(&[knot.id]));
            }
        }
        for viewer in now.difference(&knot.watchers) {
            if let Some(other) = self.players.get(viewer) {
                other.out.packet(play::add_entity(&play::AddEntity {
                    entity_id: knot.id,
                    uuid: knot.uuid,
                    kind,
                    position: [pos.0, pos.1, pos.2].map(f64::from),
                    velocity: [0.0; 3],
                    pitch: 0,
                    yaw: 0,
                    head_yaw: 0,
                    data: 0,
                }));
            }
        }
        knot.watchers = now;
    }

    /// Ушедший с сервера отпускает своих: поводки падают (`canInteractWithLevel`).
    pub(in crate::game) fn release_leashes(&mut self, uuid: u128) {
        let holder = Some(Holder::Player(uuid));
        let led = self
            .mobs
            .iter()
            .filter(|(_, m)| m.leash.map(|l| l.holder) == holder);
        let led: Vec<i32> = led.map(|(&id, _)| id).collect();
        for id in led {
            if let Some(mut mob) = self.mobs.remove(&id) {
                self.drop_leash(&mut mob, true);
                self.mobs.insert(id, mob);
            }
        }
    }

    /// Идет следом за тем, кто держит поводок (`closeRangeLeashBehaviour`).
    pub(super) fn heel(&mut self, mob: &mut Mob, kind: &Kind) -> Wish {
        let goal = mob.brain.heel;
        // путь пересчитывается, когда цель ушла в другую клетку
        if goal.map(cell) != mob.brain.trail {
            mob.brain.trail = goal.map(cell);
            mob.brain.path =
                goal.map_or_else(Vec::new, |to| self.find_path(mob.position, to, kind));
        }
        mob.brain.pace = if kind.name == "minecraft:llama" {
            2.0
        } else {
            1.0
        };
        let wish = self.follow_path(mob, kind);
        self.gaze(mob, kind, wish.speed > 0.0);
        wish
    }
}
