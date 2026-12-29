//! Приручение волков и кошек (`TamableAnimal`, `Wolf`, `Cat`): кость и рыба, ошейник, присед
//! по слову хозяина, следование с прыжком к нему, заступничество и охота.

use column_protocol::clientbound::play;
use column_worldgen::nbt::Tag;
use column_worldgen::random::Random;
use column_worldgen::service::ChunkService;

use crate::advancements::Event;
use super::{Blow, COOLDOWN, MELEE, Mob, Wish, cell, facing, squared, turn};
use crate::game::Game;
use crate::game::actions::{HOTBAR, OFFHAND};
use crate::game::fight::{uuid_of, uuid_tag};
use crate::game::survival::SPECTATOR;
use crate::mobs::Kind;
use crate::rules::Rule;

/// Красный ошейник по умолчанию.
pub(super) const RED: u8 = 14;
/// Здоровье прирученного волка.
const WOLF_HEALTH: f32 = 40.0;
/// События сущности: сердечки и дым после попытки приручить.
const TAMED: u8 = 7;
const REFUSED: u8 = 6;
/// Дальше этого от хозяина питомец прыгает к нему.
const TELEPORT: f64 = 12.0;
/// На каком расстоянии от хозяина волки вступаются за него и друг за друга.
const ASSIST: f64 = 16.0;
/// Как далеко замечают добычу.
const HUNT: f64 = 16.0;
/// От кого бегут крипер и скелеты.
const SCARED: f64 = 6.0;
/// `VillagerHostilesSensor`.
const HOSTILES: [(&str, f64); 11] = [
    ("minecraft:drowned", 8.0),
    ("minecraft:evoker", 12.0),
    ("minecraft:husk", 8.0),
    ("minecraft:illusioner", 12.0),
    ("minecraft:pillager", 15.0),
    ("minecraft:ravager", 12.0),
    ("minecraft:vex", 8.0),
    ("minecraft:vindicator", 10.0),
    ("minecraft:zoglin", 10.0),
    ("minecraft:zombie", 8.0),
    ("minecraft:zombie_villager", 8.0),
];

/// Кто чей и что ему велено.
#[derive(Debug, Clone, Copy)]
pub(super) struct Pet {
    pub owner: Option<u128>,
    pub sitting: bool,
    pub collar: u8,
}

impl Default for Pet {
    fn default() -> Self {
        Self {
            owner: None,
            sitting: false,
            collar: RED,
        }
    }
}

impl Pet {
    /// Поле `TamableAnimal`: 1 сидит, 4 приручен.
    pub(super) fn flags(self) -> u8 {
        u8::from(self.sitting) | u8::from(self.owner.is_some()) << 2
    }

    /// Поля записи прирученного вида.
    pub(super) fn write(self, own: &mut Vec<(&'static str, Tag)>) {
        if let Some(owner) = self.owner {
            own.push(("Owner", uuid_tag(owner)));
        }
        own.push(("Sitting", Tag::Byte(i8::from(self.sitting))));
        own.push(("CollarColor", Tag::Byte(self.collar as i8)));
    }

    pub(super) fn read(record: &Tag) -> Self {
        let number = |name: &str| record.get(name).and_then(Tag::as_int);
        Self {
            owner: record.get("Owner").and_then(uuid_of),
            sitting: number("Sitting") == Some(1),
            collar: number("CollarColor").map_or(RED, |c| c.clamp(0, 15) as u8),
        }
    }
}

pub(super) fn wolf(kind: &Kind) -> bool {
    kind.name == "minecraft:wolf"
}

pub(super) fn cat(kind: &Kind) -> bool {
    kind.name == "minecraft:cat"
}

pub(super) fn tameable(kind: &Kind) -> bool {
    wolf(kind) || cat(kind)
}

pub(super) fn max_health(mob: &Mob, kind: &Kind) -> f32 {
    if wolf(kind) && mob.pet.owner.is_some() {
        WOLF_HEALTH
    } else {
        mob.gait.map_or(kind.health, |gait| gait.health)
    }
}

fn skeleton(name: &str) -> bool {
    matches!(
        name,
        "minecraft:skeleton"
            | "minecraft:stray"
            | "minecraft:bogged"
            | "minecraft:parched"
            | "minecraft:wither_skeleton"
    )
}

impl Game<'_> {
    /// Приручен ли он этим игроком.
    pub(super) fn owns(&self, player: u64, mob: &Mob) -> bool {
        let uuid = self.players.get(&player).map(|p| p.uuid);
        uuid.is_some() && mob.pet.owner == uuid
    }

    pub(super) fn food_of(&self, kind: &Kind, item: i32) -> bool {
        let tag = if wolf(kind) {
            "minecraft:wolf_food"
        } else {
            "minecraft:cat_food"
        };
        let registries = &self.shared.registries;
        registries
            .tag("item", tag)
            .is_some_and(|items| items.contains(&item))
    }

    /// Щелчок по волку или кошке; `false`, если дальше решает общий уход за животными.
    pub(super) fn pet_interact(&mut self, id: u64, slot: usize, entity: i32) -> bool {
        let shared = self.shared;
        let Some(player) = self.players.get(&id) else {
            return false;
        };
        let (uuid, creative) = (player.uuid, player.creative());
        let item = player.inventory[slot].as_ref().map(|s| s.item);
        let name = item.map_or("", |item| shared.item_table.name(item));
        let Some(mob) = self.mobs.get(&entity) else {
            return false;
        };
        let kind = shared.kinds.get(mob.kind);
        if !tameable(kind) {
            return false;
        }
        let food = item.is_some_and(|item| self.food_of(kind, item));
        let position = mob.position;
        let Some(owner) = mob.pet.owner else {
            let angry = mob.brain.target.is_some();
            let offered = if wolf(kind) {
                name == "minecraft:bone" && !angry
            } else {
                food
            };
            if !offered {
                return false;
            }
            if !creative {
                self.consume(id, slot);
            }
            let tamed = self.random.next_int_bounded(3) == 0;
            let Some(mob) = self.mobs.get_mut(&entity) else {
                return true;
            };
            mob.persistent |= cat(kind);
            if tamed {
                mob.pet.owner = Some(uuid);
                mob.pet.sitting = true;
                mob.persistent = true;
                mob.health = max_health(mob, kind);
                mob.brain.target = None;
                mob.brain.quarry = None;
                mob.brain.path.clear();
            }
            let watchers = mob.watchers.clone();
            let event = if tamed { TAMED } else { REFUSED };
            self.send_to_all(&watchers, &play::entity_event(entity, event));
            if tamed && let Some(seen) = self.seen_mob(entity) {
                self.achieve(id, Event::Tamed(seen.subject()));
            }
            return true;
        };
        let mine = owner == uuid;
        if mine
            && let Some(dye) = name
                .strip_prefix("minecraft:")
                .and_then(|n| n.strip_suffix("_dye"))
            && let Some(color) = super::COLORS.iter().position(|&c| c == dye)
            && color as u8 != mob.pet.collar
        {
            if let Some(mob) = self.mobs.get_mut(&entity) {
                mob.pet.collar = color as u8;
                mob.persistent = true;
            }
            if !creative {
                self.consume(id, slot);
            }
            return true;
        }
        // раненого волка кормит кто угодно, кошку только хозяин
        if food && mob.health < max_health(mob, kind) && (wolf(kind) || mine) {
            let per_point = if wolf(kind) { 2.0 } else { 1.0 };
            let meal = item.and_then(|item| shared.item_table.meal(item));
            let healed = meal
                .and_then(|m| m.food)
                .map_or(per_point, |(nutrition, _)| per_point * nutrition as f32);
            if let Some(mob) = self.mobs.get_mut(&entity) {
                mob.health = (mob.health + healed).min(max_health(mob, kind));
            }
            if !creative {
                self.consume(id, slot);
            }
            self.sound_at(position, "minecraft:entity.generic.eat", 1.0, 1.0, None);
            return true;
        }
        // корм взрослому без пары и детенышу идет в разведение
        let hungry = mob.growth < 0 || mob.growth == 0 && mob.love <= 0;
        if !mine || food && hungry {
            return !mine && !food;
        }
        if let Some(mob) = self.mobs.get_mut(&entity) {
            mob.pet.sitting = !mob.pet.sitting;
            mob.brain.target = None;
            mob.brain.quarry = None;
            mob.brain.path.clear();
        }
        true
    }

    /// Волки хозяина бросаются на того, кого он ударил или кто ударил его (`OwnerHurtTargetGoal`,
    /// `OwnerHurtByTargetGoal`).
    pub(in crate::game) fn call_wolves(&mut self, player: u64, foe: i32) {
        let shared = self.shared;
        let Some(player) = self.players.get(&player) else {
            return;
        };
        let (uuid, center) = (player.uuid, player.position);
        let low = center.map(|v| v - ASSIST);
        let high = center.map(|v| v + ASSIST);
        for id in self.mobs_around(low, high) {
            let Some(mob) = self.mobs.get_mut(&id) else {
                continue;
            };
            if id != foe
                && mob.pet.owner == Some(uuid)
                && !mob.pet.sitting
                && mob.brain.quarry.is_none()
                && wolf(shared.kinds.get(mob.kind))
            {
                mob.brain.quarry = Some(foe);
            }
        }
    }

    /// Дикие волки стаи подхватывают обиду сородича.
    pub(super) fn call_pack(&mut self, center: [f64; 3], player: u64) {
        let shared = self.shared;
        let low = center.map(|v| v - ASSIST);
        let high = center.map(|v| v + ASSIST);
        for id in self.mobs_around(low, high) {
            let Some(mob) = self.mobs.get_mut(&id) else {
                continue;
            };
            if mob.pet.owner.is_none()
                && mob.brain.target.is_none()
                && wolf(shared.kinds.get(mob.kind))
            {
                mob.brain.target = Some(player);
            }
        }
    }

    /// Что волк или кошка делает сам; `None`, если дальше общие повадки.
    pub(super) fn pet_wish(
        &mut self,
        id: i32,
        mob: &mut Mob,
        kind: &Kind,
        service: &ChunkService,
    ) -> Option<Wish> {
        if mob.pet.sitting {
            mob.brain.target = None;
            mob.brain.quarry = None;
            mob.brain.path.clear();
            self.gaze(mob, kind, false);
            return Some(Wish::default());
        }
        if mob.brain.target.is_some() || mob.brain.panic > 0 {
            return None;
        }
        if mob.brain.quarry.is_none() && (mob.age + id) % 10 == 0 {
            mob.brain.quarry = self.find_quarry(id, mob, kind);
        }
        if let Some(quarry) = mob.brain.quarry {
            match self.maul(id, mob, kind, quarry, service) {
                Some(wish) => return Some(wish),
                None => mob.brain.quarry = None,
            }
        }
        if mob.leash.is_some() {
            return None;
        }
        if cat(kind) && mob.pet.owner.is_none() {
            return self.wary(id, mob, kind);
        }
        self.tag_along(mob, kind)
    }

    /// Добыча: скелеты для волков, для диких еще овцы, кролики и лисы, для диких кошек кролики.
    fn find_quarry(&mut self, id: i32, mob: &Mob, kind: &Kind) -> Option<i32> {
        let shared = self.shared;
        let wild = mob.pet.owner.is_none();
        // к добыче дикие присматриваются не каждый раз
        let peckish = wild && self.random.next_int_bounded(2) == 0;
        if !wolf(kind) && !peckish {
            return None;
        }
        let low = mob.position.map(|v| v - HUNT);
        let high = mob.position.map(|v| v + HUNT);
        let mut found: Vec<(f64, i32)> = self
            .mobs_around(low, high)
            .into_iter()
            .filter(|&other| other != id)
            .filter_map(|other| {
                let prey = self.mobs.get(&other)?;
                let name = shared.kinds.get(prey.kind).name.as_str();
                let wanted = if wolf(kind) {
                    skeleton(name)
                        || peckish
                            && matches!(
                                name,
                                "minecraft:sheep" | "minecraft:rabbit" | "minecraft:fox"
                            )
                } else {
                    name == "minecraft:rabbit"
                };
                let distance = squared(prey.position, mob.position);
                (wanted && prey.alive() && distance <= HUNT * HUNT).then_some((distance, other))
            })
            .collect();
        found.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
        let eyes = mob.eyes(kind);
        found.into_iter().map(|(_, other)| other).find(|other| {
            let prey = &self.mobs.get(other);
            prey.is_some_and(|p| self.sees(eyes, p.eyes(shared.kinds.get(p.kind))))
        })
    }

    /// Железный голем, на которого кинутся зомби и пауки.
    pub(super) fn golem_near(&mut self, mob: &Mob, kind: &Kind) -> Option<i32> {
        let name = kind.name.as_str();
        if !matches!(
            name,
            "minecraft:zombie"
                | "minecraft:husk"
                | "minecraft:drowned"
                | "minecraft:zombie_villager"
                | "minecraft:spider"
                | "minecraft:cave_spider"
        ) {
            return None;
        }
        let reach = kind.follow.max(16.0);
        let low = mob.position.map(|v| v - reach);
        let high = mob.position.map(|v| v + reach);
        let eyes = mob.eyes(kind);
        self.mobs_around(low, high).into_iter().find(|other| {
            let found = self.mobs.get(other).filter(|m| m.alive());
            found.is_some_and(|golem| {
                let look = self.shared.kinds.get(golem.kind);
                look.name == super::golem::IRON && self.sees(eyes, golem.eyes(look))
            })
        })
    }

    /// Погоня за существом и укус; `None`, если гнаться больше не за кем.
    pub(super) fn maul(
        &mut self,
        id: i32,
        mob: &mut Mob,
        kind: &Kind,
        quarry: i32,
        service: &ChunkService,
    ) -> Option<Wish> {
        let shared = self.shared;
        let prey = self.mobs.get(&quarry).filter(|m| m.alive())?;
        let look = shared.kinds.get(prey.kind);
        let at = prey.position;
        let tamed = prey.pet.owner.is_some() && prey.pet.owner == mob.pet.owner;
        let shunned = matches!(look.name.as_str(), "minecraft:creeper" | "minecraft:ghast");
        if tamed || shunned || squared(at, mob.position) > (HUNT * 2.0).powi(2) {
            return None;
        }
        let (width, height) = prey.dimensions(look);
        let eyes = prey.eyes(look);
        let (yaw, pitch) = facing(mob.eyes(kind), eyes);
        mob.head = turn(mob.head, yaw, 30.0);
        mob.pitch = pitch.clamp(-40.0, 40.0);
        let reach = kind.width / 2.0 + MELEE + width / 2.0;
        let [x, y, z] = mob.position;
        let close = (at[0] - x).abs() < reach
            && (at[2] - z).abs() < reach
            && at[1] < y + kind.height
            && at[1] + height > y;
        if close {
            mob.yaw = turn(mob.yaw, yaw, 90.0);
            if mob.brain.cooldown == 0 && self.sees(mob.eyes(kind), eyes) {
                mob.brain.cooldown = COOLDOWN;
                self.send_to_all(&mob.watchers, &play::animate(id, 0));
                self.savage(id, mob, kind, quarry, service);
            }
            return Some(Wish::default());
        }
        mob.brain.repath -= 1;
        if mob.brain.repath <= 0 || mob.brain.path.is_empty() {
            mob.brain.repath = 10 + self.random.next_int_bounded(5);
            mob.brain.path = self.find_path(mob.position, at, kind);
        }
        mob.brain.pace = 1.0;
        Some(self.follow_path(mob, kind))
    }

    fn savage(&mut self, id: i32, mob: &Mob, kind: &Kind, quarry: i32, service: &ChunkService) {
        let owner = mob.pet.owner.and_then(|uuid| self.player_by_uuid(uuid));
        let Some(mut prey) = self.mobs.remove(&quarry) else {
            return;
        };
        if self.infect(kind, &prey) {
            self.send_to_all(&prey.watchers, &play::remove_entities(&[quarry]));
            return;
        }
        // добыча прирученного засчитывается хозяину
        if let Some(owner) = owner {
            prey.hit_by = Some((owner, self.game_time));
        }
        let blow = Blow {
            player: None,
            from: Some(mob.position),
            kind: Some("minecraft:mob_attack"),
        };
        if self.harm_mob(quarry, &mut prey, kind.damage, blow, true, service)
            && tameable(self.shared.kinds.get(prey.kind))
            && !prey.pet.sitting
        {
            prey.brain.quarry = Some(id);
        }
        self.mobs.insert(quarry, prey);
    }

    /// `FollowOwnerGoal`: отстав на десять блоков, догоняет, а совсем отстав, прыгает к хозяину.
    fn tag_along(&mut self, mob: &mut Mob, kind: &Kind) -> Option<Wish> {
        let owner = mob.pet.owner.and_then(|uuid| self.player_by_uuid(uuid))?;
        let player = self.players.get(&owner)?;
        if player.game_mode == SPECTATOR {
            return None;
        }
        let at = player.position;
        let distance = squared(at, mob.position);
        let near: f64 = if wolf(kind) { 2.0 } else { 5.0 };
        if distance >= 100.0 {
            mob.brain.following = true;
        } else if distance <= near * near {
            if mob.brain.following {
                mob.brain.path.clear();
            }
            mob.brain.following = false;
        }
        if !mob.brain.following {
            return None;
        }
        if distance >= TELEPORT * TELEPORT && self.rejoin(mob, kind, at) {
            return Some(Wish::default());
        }
        mob.brain.repath -= 1;
        if mob.brain.repath <= 0 || mob.brain.path.is_empty() {
            mob.brain.repath = 10;
            mob.brain.path = self.find_path(mob.position, at, kind);
        }
        mob.brain.pace = 1.0;
        let wish = self.follow_path(mob, kind);
        self.gaze(mob, kind, wish.speed > 0.0);
        Some(wish)
    }

    /// Прыжок на клетку в двух-трех блоках от хозяина, не на листву и не в воду.
    fn rejoin(&mut self, mob: &mut Mob, kind: &Kind, at: [f64; 3]) -> bool {
        let (x, y, z) = cell(at);
        let height = kind.height.ceil().max(1.0) as i32;
        for _ in 0..10 {
            let dx = self.random.next_int_bounded(7) - 3;
            let dz = self.random.next_int_bounded(7) - 3;
            if dx.abs() < 2 && dz.abs() < 2 {
                continue;
            }
            let dy = self.random.next_int_bounded(3) - 1;
            let spot = (x + dx, y + dy, z + dz);
            let data = &self.shared.world.blocks;
            let below = data.reg.name(self.block((spot.0, spot.1 - 1, spot.2)));
            let inside = data.reg.name(self.block(spot));
            if below.ends_with("_leaves")
                || inside == "minecraft:water"
                || !self.standable(spot, height)
            {
                continue;
            }
            mob.position = [
                f64::from(spot.0) + 0.5,
                f64::from(spot.1),
                f64::from(spot.2) + 0.5,
            ];
            mob.velocity = [0.0; 3];
            mob.fall = 0.0;
            mob.brain.path.clear();
            return true;
        }
        false
    }

    /// Дикая кошка сторонится игроков, а на рыбу в руке идет.
    fn wary(&mut self, id: i32, mob: &mut Mob, kind: &Kind) -> Option<Wish> {
        if (mob.age + id) % 10 == 0 {
            let near = self
                .players
                .values()
                .filter(|p| p.game_mode != SPECTATOR && p.vitals.alive())
                .map(|p| (squared(p.position, mob.position), p))
                .filter(|&(distance, _)| distance <= HUNT * HUNT)
                .min_by(|a, b| a.0.total_cmp(&b.0));
            if let Some((distance, player)) = near {
                let held = [HOTBAR + player.held, OFFHAND].iter().any(|&s| {
                    player.inventory[s]
                        .as_ref()
                        .is_some_and(|s| self.food_of(kind, s.item))
                });
                let at = player.position;
                if held {
                    if distance > 6.0 {
                        mob.brain.path = self.find_path(mob.position, at, kind);
                        mob.brain.pace = 0.6;
                    } else {
                        mob.brain.path.clear();
                    }
                } else if !player.creative()
                    // присевшего замечают не так издалека
                    && distance <= (HUNT * if player.sneaking { 0.8 } else { 1.0 }).powi(2)
                {
                    mob.brain.path = self.wander(mob, kind, Some(at));
                    mob.brain.pace = if distance < 49.0 { 1.33 } else { 0.8 };
                }
            }
        }
        if mob.brain.path.is_empty() {
            return None;
        }
        let wish = self.follow_path(mob, kind);
        self.gaze(mob, kind, wish.speed > 0.0);
        Some(wish)
    }

    /// Крипер бежит от кошки и оцелота, скелет от волка (`AvoidEntityGoal`).
    pub(super) fn shy(&mut self, id: i32, mob: &mut Mob, kind: &Kind) -> Option<Wish> {
        let shared = self.shared;
        // кого боится вид и с какого расстояния
        let feared: &[(&str, f64)] = match kind.name.as_str() {
            "minecraft:creeper" => &[("minecraft:cat", SCARED), ("minecraft:ocelot", SCARED)],
            name if skeleton(name) => &[("minecraft:wolf", SCARED)],
            "minecraft:villager" => &HOSTILES,
            _ => return None,
        };
        let reach = feared.iter().map(|f| f.1).fold(0.0, f64::max);
        if (mob.age + id) % 10 == 0 {
            let low = mob.position.map(|v| v - reach);
            let high = mob.position.map(|v| v + reach);
            let from = self.mobs_around(low, high).into_iter().find_map(|other| {
                let other = self.mobs.get(&other)?;
                let name = shared.kinds.get(other.kind).name.as_str();
                let range = feared.iter().find(|f| f.0 == name)?.1;
                let close = squared(other.position, mob.position) <= range * range;
                close.then_some(other.position)
            });
            if let Some(from) = from {
                mob.brain.fleeing = 40;
                mob.brain.path = self.wander(mob, kind, Some(from));
                mob.brain.pace = 1.2;
            }
        }
        if mob.brain.fleeing == 0 {
            return None;
        }
        mob.brain.fleeing -= 1;
        mob.brain.swell = (mob.brain.swell - 1).max(0);
        mob.brain.draw = None;
        Some(self.follow_path(mob, kind))
    }

    /// Хозяину сообщают о смерти питомца.
    pub(super) fn mourn(&mut self, mob: &Mob, kind: &Kind, killer: Option<u64>) {
        let Some(owner) = mob.pet.owner.and_then(|uuid| self.player_by_uuid(uuid)) else {
            return;
        };
        if !self.shared.rules.on(Rule::ShowDeathMessages) {
            return;
        }
        let mut args = vec![mob.title(kind)];
        let key = match killer.and_then(|p| self.players.get(&p)) {
            Some(killer) => {
                args.push(column_protocol::text::Text::literal(killer.name.clone()));
                "death.attack.player"
            }
            None => "death.attack.generic",
        };
        let message = column_protocol::text::Text::translate(key, args);
        if let Some(player) = self.players.get(&owner) {
            player.out.packet(play::system_chat(&message, false));
        }
    }
}
